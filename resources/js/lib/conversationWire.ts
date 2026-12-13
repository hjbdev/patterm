import type { AgentConversation, AgentSubscribed } from '../api/generated/agents';

interface Base {
  token: string;
  conversation: AgentConversation;
}

const LIMIT = 4 * 1024 * 1024;

async function unpack(data: string): Promise<AgentConversation> {
  const packed = Uint8Array.from(atob(data), (c) => c.charCodeAt(0));
  const reader = new Blob([packed]).stream().pipeThrough(new DecompressionStream('gzip')).getReader();
  const decoder = new TextDecoder('utf-8', { fatal: true });
  let text = '';
  let size = 0;
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > LIMIT) {
      await reader.cancel();
      throw new Error('Conversation exceeds the socket window');
    }
    text += decoder.decode(value, { stream: true });
  }
  return JSON.parse(text + decoder.decode()) as AgentConversation;
}

async function restore(id: string, reply: AgentSubscribed, prior?: Base): Promise<AgentConversation | undefined> {
  const sync = reply.sync;
  if (!sync) return reply.conversation;
  if (sync.bytes > LIMIT || (sync.base && sync.base !== prior?.token)) return;
  const conversation = sync.gzip ? await unpack(sync.gzip) : reply.conversation;
  if (!conversation) {
    if (prior && sync.base === prior.token && sync.token === prior.token && !sync.reuse.length && !sync.prefixes?.length) return prior.conversation;
    return;
  }
  if (conversation.processId !== id) return;
  if (sync.reuse.length || sync.prefixes?.length) {
    if (!prior || sync.base !== prior.token || conversation.epoch !== prior.conversation.epoch) return;
    const source = prior.conversation.snapshot.messages;
    const rows = conversation.snapshot.messages;
    let last = -1;
    for (const [at, from] of sync.prefixes ?? []) {
      if (!Number.isSafeInteger(at) || !Number.isSafeInteger(from) || at <= last) return;
      const row = rows[at];
      const base = source[from];
      if (!row || !base || row.id !== base.id || typeof row.text !== 'string' || typeof base.text !== 'string') return;
      row.text = base.text + row.text;
      last = at;
    }
    let end = 0;
    for (const [at, from, length] of sync.reuse) {
      if (![at, from, length].every(Number.isSafeInteger) || at < end || at > rows.length ||
          from < 0 || length < 1 || from + length > source.length || rows.length + length > 1024) return;
      rows.splice(at, 0, ...source.slice(from, from + length));
      end = at + length;
    }
  }
  return conversation;
}

// Keep the wire copy separate from the pane's mutable rows and stream deltas.
// Invalid or evicted bases yield no snapshot, invoking the pane's HTTP fallback.
export class ConversationWire {
  private bases = new Map<string, Base>();
  private reads = new Map<string, Promise<AgentSubscribed>>();

  clear(): void {
    this.bases.clear();
    this.reads.clear();
  }

  leave(id: string): void {
    this.reads.delete(id);
  }

  pending(id: string): Promise<AgentSubscribed> | undefined {
    return this.reads.get(id);
  }

  subscribe(id: string, send: (token: string) => Promise<AgentSubscribed>): Promise<AgentSubscribed> {
    const pending = this.reads.get(id);
    if (pending) return pending;
    const prior = this.bases.get(id);
    const read = send(prior?.token ?? '').then(async (reply) => {
      if (!reply.sync) return reply;
      const conversation = await restore(id, reply, prior).catch(() => undefined);
      if (this.reads.get(id) !== read || !conversation) return { controlling: reply.controlling };
      this.bases.delete(id);
      // Bound the extra copy independently from the display cache.
      if (reply.sync.bytes <= 1024 * 1024) {
        this.bases.set(id, { token: reply.sync.token, conversation: structuredClone(conversation) });
        if (this.bases.size > 4) this.bases.delete(this.bases.keys().next().value!);
      }
      return { controlling: reply.controlling, conversation };
    }).finally(() => {
      if (this.reads.get(id) === read) this.reads.delete(id);
    });
    this.reads.set(id, read);
    return read;
  }
}
