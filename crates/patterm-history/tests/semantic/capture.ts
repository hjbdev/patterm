// Captures the semantic search goldens from the TypeScript services.
//
// Splits a set of edge-case texts into passages, builds a synthetic history
// with the TypeScript migrations, embeds it with the installed model and
// records the passages, the passage and query vectors, the embedding
// worker's passage hits and the hybrid search results. Every conversation
// here is made up: the repository is public. From the
// repository root, with the model installed in the server's data directory
// or at PATTERM_EMBEDDING_MODEL:
//
//   pnpm exec tsc -p crates/patterm-history/tests/semantic/tsconfig.json
//   node dist/history-semantic/crates/patterm-history/tests/semantic/capture.js crates/patterm-history/tests/semantic
//   rm -r dist/history-semantic

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { HistoryDatabaseService } from '../../../../app/Services/HistoryDatabaseService';
import { HistorySearchIndexService } from '../../../../app/Services/AgentHistory/HistorySearchIndexService';
import { AgentHistoryReadService, type ConversationSessionState } from '../../../../app/Services/AgentHistory/AgentHistoryReadService';
import { EMBEDDING_MODEL_KEY, embeddingModelPath } from '../../../../app/Services/SemanticSearch/EmbeddingModel';
import { EmbeddingWorkerRuntime } from '../../../../app/Services/SemanticSearch/EmbeddingWorker';
import type { EmbeddingWorkerEvent, SemanticPassageHit } from '../../../../app/Services/SemanticSearch/EmbeddingWorkerProtocol';
import { HistoryEmbeddingIndexer } from '../../../../app/Services/SemanticSearch/HistoryEmbeddingIndexer';
import { messagePassages } from '../../../../app/Services/SemanticSearch/HistoryPassages';
import { HybridHistorySearchService, MIN_SIMILARITY } from '../../../../app/Services/SemanticSearch/HybridHistorySearchService';
import { LlamaEmbedder } from '../../../../app/Services/SemanticSearch/LlamaEmbedder';

const THREADS = 4;

const sentence = (topic: string, index: number) => `Note ${index} on ${topic}: the change was checked, measured and written up before review.`;
const passageTexts = [
  '',
  '   \n\t ',
  'ok thanks',
  'exactly twelve',
  '  padded with unicode　spaces﻿and lines  ',
  'zero​width\u0085next line are not whitespace to a JavaScript regex',
  Array.from({ length: 40 }, (_, i) => sentence('sentence boundaries', i)).join(' '),
  Array.from({ length: 400 }, (_, i) => `word${i}`).join(' '),
  'x'.repeat(1_300),
  `${'y'.repeat(1_199)}😀${'z'.repeat(300)}`,
  `${'a '.repeat(520)}end. Next sentence after a no-break space. ${'b '.repeat(400)}`,
  `${'c'.repeat(1_190)} tail`,
  `${'d '.repeat(600)}${'e'.repeat(5)}`,
  `Emoji 🚀 and accents résumé, naïve, Überprüfung; CJK 漢字 and ${'f '.repeat(700)}`
];

interface Conversation {
  id: string; provider: string; provider_conversation_id: string | null; project_id: string | null;
  session_id: string | null; process_id: string | null; worktree_id: string | null; source_file_id: string | null;
  title: string | null; cwd: string | null; provider_version: string | null; started_at: string | null;
  updated_at: string | null; ended_at: string | null; status: string; link_confidence: number | null;
  link_reason: string | null; metadata: string; created_at: string; imported_at: string;
}
interface Message {
  id: string; provider_message_id: string | null; parent_provider_message_id: string | null; turn_id: string | null;
  seq: number; role: string; kind: string; text: string; tool_name: string | null; tool_status: string | null;
  tool_input_summary: string | null; tool_output_summary: string | null; redaction_count: number;
  token_count: number | null; provider_created_at: string | null; metadata: string; created_at: string;
}

let clock = Date.UTC(2026, 9, 1, 8, 0, 0);
function at(): string {
  clock += 61_000;
  return new Date(clock).toISOString();
}

function conversation(id: string, title: string, fields: Partial<Conversation> = {}): Conversation {
  const started = at();
  return {
    id, provider: 'claude', provider_conversation_id: `native-${id}`, project_id: 'proj-alpha', session_id: null,
    process_id: null, worktree_id: null, source_file_id: `file-${id}`, title, cwd: `/work/${id}`, provider_version: '1.0.0',
    started_at: started, updated_at: at(), ended_at: null, status: 'completed', link_confidence: 1, link_reason: 'resume id',
    metadata: '{}', created_at: started, imported_at: '2026-11-02T00:00:00.000Z', ...fields
  };
}

function messages(conversationId: string, items: Array<string | Partial<Message>>): Message[] {
  return items.map((item, seq) => {
    const fields = typeof item === 'string' ? { text: item } : item;
    return {
      id: `${conversationId}-m${seq}`, provider_message_id: `${conversationId}-native-${seq}`, parent_provider_message_id: null,
      turn_id: `turn-${Math.floor(seq / 2)}`, seq, role: seq % 2 === 0 ? 'user' : 'assistant', kind: 'message', text: '',
      tool_name: null, tool_status: null, tool_input_summary: null, tool_output_summary: null, redaction_count: 0,
      token_count: null, provider_created_at: at(), metadata: '{}', created_at: '2026-11-01T00:00:00.000Z', ...fields
    };
  });
}

const lockingReply = 'Readers fail with busy errors while the importer writes. Switching the history database to write-ahead logging lets readers carry on without blocking the writer.';
const longPlan = Array.from({ length: 30 }, (_, i) =>
  `Step ${i + 1} of the migration plan moves one more table across, keeps a backup first and checks the row counts afterwards.`).join(' ');

function dataset(): Array<{ conversation: Conversation; messages: Message[] }> {
  return [
    { conversation: conversation('s01', 'Terminal resize glitch'), messages: messages('s01', [
      'When I drag the window edge the terminal loses its bottom row and the cursor jumps up a line.',
      'The grid shrinks before the PTY learns the new size, so the last line is dropped. Resize the PTY first, then redraw the terminal.',
      { role: 'assistant', kind: 'tool_call', tool_name: 'Bash', tool_status: 'completed', tool_input_summary: 'cargo test resize', tool_output_summary: 'test terminal::resize ... ok' },
      { role: 'tool', kind: 'tool_result', text: 'test terminal::resize ... ok', tool_name: 'Bash', tool_status: 'completed' }
    ]) },
    { conversation: conversation('s02', 'Database locking', { provider: 'codex' }), messages: messages('s02', [
      'The history search keeps reporting that the database is locked during imports.',
      lockingReply
    ]) },
    { conversation: conversation('s03', 'Holiday planning', { provider: 'opencode' }), messages: messages('s03', [
      'Book train tickets to Edinburgh for the second week of March and find a quiet hotel near the castle.',
      '   ',
      'ok thanks'
    ]) },
    { conversation: conversation('s04', 'Payment webhook', { project_id: 'proj-beta' }), messages: messages('s04', [
      'Stripe sends the same webhook twice and customers get charged two times.',
      'Make the handler idempotent: store the event id before charging, and skip any event id already stored.'
    ]) },
    { conversation: conversation('s05', 'Migration plan'), messages: messages('s05', [
      `Here is the whole plan. ${longPlan}`,
      'Sounds good, start with the conversations table.'
    ]) },
    { conversation: conversation('s06', 'The following is the Codex agent history whose request action you are assessing', {
      provider: 'codex', metadata: JSON.stringify({ parentThreadId: 'native-s02' })
    }), messages: messages('s06', ['Assess whether switching the database journal mode to write-ahead logging is safe to approve.']) },
    { conversation: conversation('s07', 'Backing transcript', { provider: 'opencode', link_reason: 'opencode backing transcript' }), messages: messages('s07', [
      'When the terminal window is resized the bottom line of output disappears.'
    ]) },
    { conversation: conversation('s08', 'Child agent on the terminal', { session_id: 'sess-child' }), messages: messages('s08', [
      'Investigate why the terminal drops a row after the window is resized.'
    ]) },
    { conversation: conversation('s09', 'Repeated locking advice', { provider: 'codex' }), messages: messages('s09', [
      'Same problem as last week with locked reads.',
      lockingReply
    ]) },
    { conversation: conversation('s10', 'Websocket summary'), messages: messages('s10', [
      { role: 'system', kind: 'summary', text: 'Summary: the flaky websocket reconnect was fixed by resubscribing before replaying buffered frames.' },
      'Thanks, the dashboard stays live after the laptop sleeps now.'
    ]) },
    { conversation: conversation('s11', 'Checkpoint continued', { title: '<conversation-checkpoint> continued' }), messages: messages('s11', [
      'Continuing: the websocket must resubscribe on reconnect before the client replays any frames.'
    ]) },
    { conversation: conversation('s12', 'Sourdough', { provider: 'agy', project_id: 'proj-beta' }), messages: messages('s12', [
      'Feed the starter twice a day and bake when it doubles within six hours.'
    ]) }
  ];
}

const queries = [
  'terminal drops a line when resizing the window',
  'sqlite busy errors during import',
  'a train trip to Scotland',
  'duplicate payment events charge customers twice',
  'websocket reconnection fix',
  'how do I bake bread',
  'terminal',
  'database',
  'migration plan backup',
  Array.from({ length: 300 }, (_, i) => `token${i}`).join(' ')
];

const children: ConversationSessionState[] = [{ id: 'sess-child', role: 'child', exitedAt: null }];

function base64(bytes: Uint8Array): string {
  return Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString('base64');
}

async function main(): Promise<void> {
  const here = process.argv[2]!;
  const modelPath = process.env.PATTERM_EMBEDDING_MODEL ?? embeddingModelPath(path.join(os.homedir(), '.local/share/patterm-server'));
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'history-semantic-'));
  const db = new HistoryDatabaseService(scratch);
  db.initialize();
  const index = new HistorySearchIndexService(db);
  const corpus = dataset();
  for (const { conversation: c, messages: list } of corpus) {
    db.connection.prepare(`
      insert into conversations (id, provider, provider_conversation_id, project_id, session_id, process_id, worktree_id, source_file_id, title, cwd, provider_version, started_at, updated_at, ended_at, status, link_confidence, link_reason, metadata, created_at, imported_at)
      values (@id, @provider, @provider_conversation_id, @project_id, @session_id, @process_id, @worktree_id, @source_file_id, @title, @cwd, @provider_version, @started_at, @updated_at, @ended_at, @status, @link_confidence, @link_reason, @metadata, @created_at, @imported_at)
    `).run(c as never);
    const insert = db.connection.prepare(`
      insert into conversation_messages (id, conversation_id, provider_message_id, parent_provider_message_id, turn_id, seq, role, kind, text, tool_name, tool_status, tool_input_summary, tool_output_summary, redaction_count, token_count, provider_created_at, metadata, created_at)
      values (@id, @conversation_id, @provider_message_id, @parent_provider_message_id, @turn_id, @seq, @role, @kind, @text, @tool_name, @tool_status, @tool_input_summary, @tool_output_summary, @redaction_count, @token_count, @provider_created_at, @metadata, @created_at)
    `);
    for (const m of list) insert.run({ ...m, conversation_id: c.id } as never);
    if (c.link_reason !== 'opencode backing transcript') index.indexConversation(c.id);
  }
  // Settled, so the indexer reads the history at once.
  db.connection.exec(`update history_embedding_queue set marked_at = '1970-01-01T00:00:00.000Z'`);

  const embedder = new LlamaEmbedder(modelPath, THREADS);
  await embedder.load();
  const indexer = new HistoryEmbeddingIndexer(db.connection, embedder, EMBEDDING_MODEL_KEY);
  for (;;) {
    const step = await indexer.step();
    if (step === 'idle') break;
    if (step !== 'indexed') throw new Error(`indexing stopped: ${step}`);
  }
  const published = db.connection.prepare(`
    select conversation_id, message_id, seq, chunk, content_hash from history_embedding_passages order by conversation_id, message_id, chunk
  `).all();
  const state = db.connection.prepare(`select conversation_id, passage_count from history_embedding_state order by conversation_id`).all();
  const vectors = Object.fromEntries((db.connection.prepare(`select content_hash, vector from history_embedding_vectors order by content_hash`).all() as Array<{ content_hash: string; vector: Uint8Array }>)
    .map((row) => [row.content_hash, base64(row.vector)]));
  const queryVectors: Array<{ text: string; vector: string | null }> = [];
  for (const text of queries) {
    const vector = await embedder.embedQuery(text);
    queryVectors.push({ text, vector: vector ? base64(new Uint8Array(vector.buffer, vector.byteOffset, vector.byteLength)) : null });
  }

  // Searches go through the embedding worker's Int8 matrix, as in the app.
  const waiting = new Map<number, (hits: SemanticPassageHit[]) => void>();
  const runtime = new EmbeddingWorkerRuntime((event: EmbeddingWorkerEvent) => {
    if (event.type === 'search_result') {
      if (event.error || !event.hits) throw new Error(event.error ?? 'no hits');
      waiting.get(event.id)!(event.hits);
    }
  }, () => undefined, () => embedder);
  runtime.handle({ type: 'start', appDataPath: scratch, modelPath, modelKey: EMBEDDING_MODEL_KEY, threads: THREADS });
  let nextId = 1;
  const searchPassages = (input: { text: string; projectId: string | null; provider?: string | null; hiddenSessions?: readonly string[]; limit: number; minScore: number }) =>
    new Promise<SemanticPassageHit[]>((resolve) => {
      const id = nextId++;
      waiting.set(id, resolve);
      runtime.handle({ type: 'search', id, text: input.text, projectId: input.projectId, provider: input.provider ?? null,
        hiddenSessions: [...(input.hiddenSessions ?? [])], limit: input.limit, minScore: input.minScore });
    });
  const read = new AgentHistoryReadService(db);
  const hybrid = new HybridHistorySearchService(read, { connection: db.connection }, {
    active: true, embedQuery: async (text) => await embedder.embedQuery(text), searchPassages
  });

  const cases: Array<Record<string, unknown>> = [];
  for (const query of queries) {
    for (const scope of [{ project_id: 'proj-alpha' }, { project_id: 'proj-beta' }, { project_id: 'proj-alpha', provider: 'codex' }]) {
      const input = { query, ...scope };
      cases.push({ name: `passages ${JSON.stringify(input)}`, method: 'passages', input,
        expected: await searchPassages({ text: query, projectId: scope.project_id, provider: scope.provider ?? null, limit: 400, minScore: MIN_SIMILARITY }) });
      cases.push({ name: `messages ${JSON.stringify(input)}`, method: 'messages', input: { ...input, limit: 10 },
        expected: await hybrid.search({ ...input, provider: scope.provider as never, limit: 10 }) });
    }
    const variants: Array<{ input: Record<string, unknown>; sessions?: ConversationSessionState[] }> = [
      { input: { query, project_id: 'proj-alpha', limit: 10 } },
      { input: { query, project_id: 'proj-alpha', resumable: true, limit: 10 }, sessions: children },
      { input: { query, project_id: 'proj-alpha', include_duplicates: false, include_approval_reviews: false, limit: 10 } },
      { input: { query, project_id: 'proj-alpha', provider: 'codex', limit: 3 } }
    ];
    for (const { input, sessions } of variants) {
      cases.push({ name: `conversations ${JSON.stringify(input)}`, method: 'conversations', input, sessions,
        expected: await hybrid.searchConversations(input as never, sessions ?? []) });
    }
  }
  await runtime.stop();

  // A passage cut inside a surrogate pair keeps half of it; JSON readers
  // reject that, and it hashes as U+FFFD anyway.
  const passages = passageTexts.map((text) => ({
    text,
    passages: messagePassages({ id: 'm', seq: 0, text }).map(({ chunk, text: passage, contentHash }) => ({ chunk, text: passage.replace(/\p{Cs}/gu, '\uFFFD'), contentHash }))
  }));
  const goldens = { modelKey: EMBEDDING_MODEL_KEY, passages, corpus, published, state, vectors, queries: queryVectors, cases };
  fs.writeFileSync(path.join(here, 'semantic.json'), `${JSON.stringify(goldens, null, 1)}\n`);
  db.dispose();
  fs.rmSync(scratch, { recursive: true, force: true });
  console.log(`captured ${cases.length} cases, ${published.length} passages`);
}

void main();
