// The bot chat's message list: grouping into runs, and keeping a message the
// user sent in one row from the moment it's sent until the server's copy
// replaces it, whichever of the reply and the live event arrives first.
import type { AgentAttachment } from '../api/generated/agents';
import type { BotMessage } from '../api/generated/bots';

const LOCAL_PREFIX = 'local:';

export function clientMessageId(message: BotMessage): string | null {
  const id = message.metadata?.clientMessageId;
  return typeof id === 'string' && id ? id : null;
}

// One key for a row's whole life: its client ID once it has one.
export function rowKey(message: BotMessage): string {
  return clientMessageId(message) ?? message.id;
}

export function isLocal(message: BotMessage): boolean {
  return message.id.startsWith(LOCAL_PREFIX);
}

// The row shown the moment the user sends, before the server has it.
export function localMessage(botId: string, clientId: string, text: string, files: AgentAttachment[], createdAt = new Date().toISOString()): BotMessage {
  const attachments = files.map((file) => ({ path: file.path, name: file.name ?? null, mime: file.mime ?? null }));
  return {
    id: `${LOCAL_PREFIX}${clientId}`,
    botId,
    role: 'user',
    channel: 'patterm',
    text: text.trim(),
    metadata: { clientMessageId: clientId, ...(attachments.length ? { attachments } : {}) },
    createdAt
  };
}

// Puts a message from the server in its place: over the same ID, over the
// local row with its client ID, or at the end.
export function upsertMessage(messages: readonly BotMessage[], incoming: BotMessage): BotMessage[] {
  const clientId = clientMessageId(incoming);
  const index = messages.findIndex((item) => item.id === incoming.id || (clientId !== null && clientMessageId(item) === clientId));
  if (index < 0) return [...messages, incoming];
  const next = messages.slice();
  next[index] = incoming;
  return next;
}

// The server's copy of the message sent with `clientId`, from the send's own
// reply. A peer host that doesn't keep client IDs returns a copy without
// one, so this matches on the ID the client sent rather than the copy's; if
// the live event already added that copy, the local row just goes.
export function confirmLocal(messages: readonly BotMessage[], clientId: string, stored: BotMessage): BotMessage[] {
  const local = messages.findIndex((item) => isLocal(item) && clientMessageId(item) === clientId);
  if (local < 0 || clientMessageId(stored) === clientId) return upsertMessage(messages, stored);
  if (messages.some((item) => item.id === stored.id)) return messages.filter((_, index) => index !== local);
  const next = messages.slice();
  next[local] = { ...stored, metadata: { ...stored.metadata, clientMessageId: clientId } };
  return next;
}

// A fresh page from the server, keeping the rows still on their way to it.
export function withLocalRows(page: readonly BotMessage[], current: readonly BotMessage[]): BotMessage[] {
  const stored = new Set(page.map(clientMessageId).filter((id): id is string => id !== null));
  return [...page, ...current.filter((message) => isLocal(message) && !stored.has(clientMessageId(message) ?? ''))];
}

export interface ChatRow {
  key: string;
  message: BotMessage;
  // A day label and time between runs, at each new day or after a quiet
  // quarter hour.
  dayLabel: string;
  stamp: boolean;
  // Same sender as the row above, within five minutes, with no stamp
  // between: the bubbles join.
  joinsAbove: boolean;
  // The last bubble of its run.
  endsRun: boolean;
}

const RUN_GAP = 5 * 60_000;
const STAMP_GAP = 15 * 60_000;

export function chatRows(messages: readonly BotMessage[], dayKey: (iso: string) => string, dayLabel: (iso: string) => string): ChatRow[] {
  const rows: ChatRow[] = [];
  let previousDay = '';
  messages.forEach((message, index) => {
    const day = dayKey(message.createdAt);
    const newDay = Boolean(day) && day !== previousDay;
    previousDay = day || previousDay;
    const previous = messages[index - 1];
    const gap = previous ? Date.parse(message.createdAt) - Date.parse(previous.createdAt) : Infinity;
    const stamp = newDay || gap > STAMP_GAP;
    const joinsAbove = !stamp && Boolean(previous) && previous!.role === message.role && message.role !== 'event' && gap < RUN_GAP;
    rows.push({ key: rowKey(message), message, dayLabel: newDay ? dayLabel(message.createdAt) : '', stamp, joinsAbove, endsRun: true });
    if (joinsAbove) rows[rows.length - 2]!.endsRun = false;
  });
  return rows;
}
