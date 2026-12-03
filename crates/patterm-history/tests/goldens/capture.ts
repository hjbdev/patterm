// Captures the history search goldens from the TypeScript services.
//
// Builds a synthetic history.db with the TypeScript migrations and search
// index, saves it as the importer fixture, records what the read and search
// services return, applies a set of edits through the TypeScript services and
// records again. Every conversation here is made up: the repository is
// public. From the repository root:
//
//   pnpm exec tsc -p crates/patterm-history/tests/goldens/tsconfig.json
//   node dist/history-goldens/crates/patterm-history/tests/goldens/capture.js crates/patterm-history/tests/goldens
//   rm -r dist/history-goldens

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { HistoryDatabaseService } from '../../../../app/Services/HistoryDatabaseService';
import { HistorySearchIndexService } from '../../../../app/Services/AgentHistory/HistorySearchIndexService';
import { AgentHistoryReadService, type ConversationSessionState } from '../../../../app/Services/AgentHistory/AgentHistoryReadService';
import { AgentHistoryDeleteService } from '../../../../app/Services/AgentHistory/AgentHistoryDeleteService';
import { recordQuietReply } from '../../../../app/Services/ClaudeQuietReplies';
import * as ftsMatches from '../../../../app/Services/AgentHistory/HistoryFtsMatches';

// Conversation search returns no scores, but equal scores leave the order to
// each engine's rowids. Every ranked match is recorded so each conversation
// hit can carry the score of the match that chose it.
const seen: Array<{ kind: string; owner_id: string; score: number }> = [];
const ranked = ftsMatches.rankedHistoryMatches;
(ftsMatches as { rankedHistoryMatches: typeof ranked }).rankedHistoryMatches = function* (...args: Parameters<typeof ranked>) {
  for (const match of ranked(...args)) {
    seen.push(match);
    yield match;
  }
};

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


// A deterministic generator, so the corpus is the same on every run.
let seed = 20261203;
function next(): number {
  seed = (seed * 1103515245 + 12345) % 2147483648;
  return seed;
}
function pick<T>(items: readonly T[]): T {
  return items[next() % items.length]!;
}

const vocabulary = [
  'function', 'file', 'test', 'error', 'project', 'user', 'import', 'server', 'tool', 'conversation', 'tokio',
  'zstd', 'mbx', 'use_railway', 'patterm_mcp', 'package.json', 'src/main.rs', 'Cargo.toml', 'app/Services',
  'history.db', 'PLAN.md', 'AGENTS.md', 'pnpm-lock.yaml', 'npm', 'fs', 'configuring', 'configured', 'authentication',
  'authenticate', 'checkpoint', 'checkpoints', 'migration', 'migrating', 'decompress', 'decompression', 'websocket',
  'WebSockets', 'github', 'actions', 'failures', 'renderer', 'terminal', 'cursor', 'snapshot', 'worktree', 'branch',
  'review', 'agent', 'harness', 'database', 'index', 'search', 'query', 'ranking', 'snippet', 'title', 'prefix'
];
const filler = ['amber', 'basil', 'cedar', 'delta', 'ember', 'fjord', 'grove', 'harbor', 'island', 'juniper', 'kelp', 'lagoon'];

function sentence(index: number): string {
  // A different length for every message keeps bm25 scores apart.
  const words: string[] = [];
  const count = 6 + (index % 23) + Math.floor(index / 23);
  for (let i = 0; i < count; i++) words.push(i % 3 === 0 ? pick(filler) : pick(vocabulary));
  return words.join(' ');
}

const projects = ['proj-alpha', 'proj-beta', 'proj-gamma'];
const providers = ['claude', 'codex', 'opencode', 'agy'];
let clock = Date.UTC(2026, 9, 1, 8, 0, 0);
function at(): string {
  clock += 61_000 + (next() % 5000);
  return new Date(clock).toISOString();
}

let messageIndex = 0;
function message(conversation: string, seq: number, fields: Partial<Message> = {}): Message {
  messageIndex += 1;
  const role = fields.role ?? (seq % 2 === 0 ? 'user' : 'assistant');
  return {
    id: `${conversation}-m${seq}`, provider_message_id: `${conversation}-native-${seq}`, parent_provider_message_id: null,
    turn_id: `turn-${Math.floor(seq / 2)}`, seq, role, kind: 'message', text: sentence(messageIndex), tool_name: null,
    tool_status: null, tool_input_summary: null, tool_output_summary: null, redaction_count: 0,
    token_count: 10 + seq, provider_created_at: at(),
    metadata: JSON.stringify({ source: 'synthetic', index: messageIndex, note: messageIndex % 4 === 0 ? 'a longer metadata value that is worth compressing with the dictionary' : 'short' }),
    created_at: '2026-11-01T00:00:00.000Z', ...fields
  };
}

function conversation(id: string, fields: Partial<Conversation> = {}): Conversation {
  const started = at();
  return {
    id, provider: 'claude', provider_conversation_id: `native-${id}`, project_id: 'proj-alpha', session_id: null,
    process_id: null, worktree_id: null, source_file_id: `file-${id}`, title: `Conversation ${id} about ${pick(vocabulary)}`,
    cwd: `/work/${id}`, provider_version: '1.0.0', started_at: started, updated_at: at(), ended_at: null, status: 'completed',
    link_confidence: 1, link_reason: 'resume id', metadata: JSON.stringify({ model: 'synthetic-model', turns: 2 }),
    created_at: started, imported_at: '2026-11-02T00:00:00.000Z', ...fields
  };
}

const longOutput = [
  'Compiling patterm v0.1.0', 'error: linking with `cc` failed: exit code: 1', '\tnote: undefined reference to `history_text`',
  'warning: unused variable', 'error: could not compile `patterm` due to 2 previous errors; failed to compile',
  'bash: zstdcat: command not found', 'syntax error near unexpected token `fi`', 'Résumé of the build 🚀 finished',
  'permission denied (os error 13) while opening /var/lib/data/history.db', 'connection refused on 127.0.0.1:48021'
].join('\n');

function dataset(): Array<{ conversation: Conversation; messages: Message[] }> {
  const sets: Array<{ conversation: Conversation; messages: Message[] }> = [];
  const add = (c: Conversation, extra: Array<Partial<Message>> = [], plain = 4) => {
    const messages: Message[] = [];
    for (let seq = 0; seq < plain; seq++) messages.push(message(c.id, seq));
    for (const fields of extra) messages.push(message(c.id, messages.length, fields));
    sets.push({ conversation: c, messages });
  };
  add(conversation('c01', { title: 'Fix the alacritty_terminal resize bug' }), [
    { text: 'The alacritty_terminal grid loses a row on resize; see src/main.rs and run cargo check before the PR.' },
    { role: 'assistant', kind: 'tool_call', text: '', tool_name: 'Bash', tool_status: 'completed', tool_input_summary: 'cargo check --workspace', tool_output_summary: longOutput },
    { role: 'tool', kind: 'tool_result', text: 'Permission denied while reading the pull request template.', tool_name: 'Bash', tool_status: 'error' }
  ]);
  add(conversation('c02', { provider: 'codex', title: 'node:sqlite locking in history.db' }), [
    { text: 'SQLite WAL mode stops the database is locked errors from node:sqlite readers on history.db.' },
    { text: 'The read only connection keeps its working directory and never checkpoints.' }
  ]);
  add(conversation('c03', { provider: 'opencode', project_id: 'proj-beta', title: 'Dependency audit' }), [
    { text: 'npm complains: command not found for pnpm; update package.json and pnpm-lock.yaml.' },
    { role: 'assistant', kind: 'tool_call', text: '', tool_name: 'Bash', tool_status: 'error', tool_input_summary: 'pnpm install', tool_output_summary: 'sh: pnpm: command not found\nexit code 127' }
  ]);
  add(conversation('c04', { provider: 'agy', project_id: 'proj-beta', title: 'Überprüfung der Sélection' }), [
    { text: 'Die Überprüfung der sélection hat PostgreSQL getroffen: connection refused auf Port 5432.' },
    { text: 'ÜBERPRÜFUNG erneut gestartet, SÉLECTION vollständig.' }
  ]);
  add(conversation('c05', { title: 'Planning notes' }), [
    { text: 'The rust rewrite keeps PLAN.md and AGENTS.md as the source of truth while migrating.' },
    { text: 'Migrated the history tables; test failures remain in github actions.' }
  ]);
  add(conversation('c06', { provider: 'codex', title: 'The following is the Codex agent history whose request action you are assessing', metadata: JSON.stringify({ parentThreadId: 'native-c02' }) }), [
    { text: 'Assessing the request: run the zstd checkpoint migration review.' }
  ]);
  add(conversation('c07', { provider: 'opencode', link_reason: 'opencode backing transcript', title: 'Backing transcript about checkpoints' }), [
    { text: 'Duplicate of the checkpoint decompression discussion.' }
  ]);
  add(conversation('c08', { title: '<conversation-checkpoint> continued from compaction' }), [
    { text: 'Checkpoint continuation about the websocket renderer.' }
  ]);
  add(conversation('c09', { session_id: 'sess-child', title: 'Child agent reviewing websockets' }), [{ text: 'Child review of authentication handling.' }]);
  add(conversation('c10', { session_id: 'sess-routine', title: 'Routine digest' }), [{ text: 'Routine digest on authenticate flows.' }]);
  add(conversation('c11', { session_id: 'sess-closed', title: 'Closed session about configuring tokio', updated_at: '2026-10-01T09:00:00.000Z' }), [
    { text: 'Configuring tokio runtime workers for the server.' }
  ]);
  add(conversation('c12', { provider_conversation_id: 'sess-quiet', title: 'Routine with quiet replies', session_id: 'sess-quiet-app' }), [
    { role: 'assistant', text: 'NO_REPLY', metadata: JSON.stringify({ source: 'claude-jsonl', nativeMessageId: 'msg_quiet' }) },
    { role: 'assistant', text: 'NO_REPLY', metadata: JSON.stringify({ source: 'claude-jsonl', nativeMessageId: 'msg_spoken' }) }
  ]);
  add(conversation('c13', { provider: 'opencode', title: 'Subagent exploring the decompress view', metadata: JSON.stringify({ parentId: 'native-c07' }) }), [
    { text: 'Subagent notes on decompression of the view.' }
  ]);
  add(conversation('c14', { title: 'Empty conversation about websockets' }), [], 0);
  add(conversation('c15', { project_id: null, title: 'Unlinked conversation about mbx' }), [{ text: 'mbx caches compiler output across worktrees.' }]);
  add(conversation('c16', { provider: 'codex', project_id: 'proj-gamma', title: 'Build failures' }), [
    { role: 'tool', kind: 'tool_result', text: longOutput, tool_name: 'exec', tool_status: 'error' },
    { text: 'The undefined reference comes from a missing history_text registration; failed to compile twice.' }
  ]);
  add(conversation('c17', {
    provider: 'agy', title: null,
    metadata: '{"b":"zephyrkey","2":"second","1":["first",{"nested":true,"n":1e21,"f":0.000001,"g":1e-7}],"a":null,"z":-0,"big":12345678901234567890}'
  }), [{ text: 'Metadata flattening check.' }]);
  add(conversation('c18', { title: 'Websocket reconnects' }), [{ text: 'Websocket reconnects need a resubscribe before frames.' }]);
  add(conversation('c19', { title: 'Obsidianword investigation' }), [{ text: 'The obsidianword marker only lives here.' }]);
  add(conversation('c20', { provider: 'codex', title: 'Append target' }), [{ text: 'Before the append.' }]);
  add(conversation('c21', { provider: 'agy', title: 'Replace target' }), [{ text: 'Original replaceable text about quartzword.' }]);
  add(conversation('c22', { project_id: 'proj-beta', title: 'Mover before' }), [{ text: 'A conversation that moves projects, about moverword.' }]);
  // Bulk conversations give the common words realistic document frequencies.
  for (let i = 23; i <= 44; i++) {
    const id = `c${i}`;
    add(conversation(id, { provider: providers[i % 4]!, project_id: projects[i % 3]!, title: i % 5 === 0 ? null : `Session ${i} on ${pick(vocabulary)} and ${pick(vocabulary)}` }), [], 3 + (i % 5));
  }
  return sets;
}

const edits = [
  { op: 'session_title', provider: 'claude', provider_conversation_id: 'native-c18', title: 'Realtime socket plan' },
  { op: 'delete', conversation_id: 'c19' },
  {
    op: 'append', conversation_id: 'c20', messages: [
      { ...message('c20', 5, { text: 'An appendedterm message after the import.' }), seq: 5 },
      { ...message('c20', 6, { text: 'Another appendedterm reply about websockets.' }), seq: 6 }
    ]
  },
  {
    op: 'replace', conversation_id: 'c21', messages: [
      message('c21', 0, { text: 'Replacement text mentioning garnetword.' }),
      message('c21', 1, { text: 'A second replacement line about websocket reconnects.' })
    ]
  },
  { op: 'upsert', conversation: conversation('c22', { project_id: 'proj-alpha', title: 'Mover after relocation', updated_at: '2026-12-01T10:00:00.000Z' }) }
];

const sessions: ConversationSessionState[] = [
  { id: 'sess-child', role: 'child', exitedAt: null },
  { id: 'sess-routine', role: 'routine', exitedAt: null },
  { id: 'sess-closed', role: 'agent', exitedAt: '2026-12-02T12:00:00.000Z' },
  { id: 'sess-quiet-app', role: 'agent', exitedAt: null }
];

const searchQueries = [
  'function', 'file', 'test', 'error', 'project', 'user', 'import', 'server', 'tool', 'conversation', 'tokio',
  'alacritty_terminal', 'sqlite', 'node:sqlite', 'zstd', 'use_railway', 'mbx', 'patterm_mcp', 'package.json',
  'src/main.rs', 'Cargo.toml', 'app/Services', 'history.db', 'PLAN.md', 'AGENTS.md', 'pnpm-lock.yaml',
  'permission denied', 'No such file or directory', 'failed to compile', 'connection refused', 'exit code',
  'syntax error', 'undefined reference', 'database is locked', '"cargo check"', '"pull request"', '"read only"',
  '"working directory"', 'rust rewrite', 'test failures', 'github actions', 'configur', 'authen', 'checkp', 'migrat',
  'decomp', 'websock', 'fs', 'npm', 'SQLite WAL', 'PostgreSQL', 'Überprüfung', 'sélection', 'command not found',
  'zephyrkey', 'second', '1e+21', 'NO_REPLY', 'obsidianword', 'appendedterm', 'quartzword', 'garnetword', 'moverword',
  'Realtime socket', 'mover after', 'resume id', '--', 'résumé 🚀'
];

function cases(): Array<{ name: string; method: string; input: Record<string, unknown>; sessions?: ConversationSessionState[] }> {
  const all: Array<{ name: string; method: string; input: Record<string, unknown>; sessions?: ConversationSessionState[] }> = [];
  searchQueries.forEach((query, i) => {
    all.push({ name: `messages ${i} ${query}`, method: 'search_messages', input: { query, project_id: projects[i % 3], ...(i % 7 === 0 ? { provider: 'codex' } : {}), limit: 20 } });
    all.push({ name: `artifacts ${i} ${query}`, method: 'search_artifacts', input: { query, ...(i % 4 === 0 ? { project_id: projects[i % 3] } : {}), ...(i % 5 === 0 ? { kinds: [i % 2 ? 'conversation' : 'conversation_message'] } : {}), limit: 20 } });
    all.push({ name: `conversations ${i} ${query}`, method: 'search_conversations', input: { query, project_id: projects[i % 3], ...(i % 6 === 0 ? { provider: providers[i % 4] } : {}), limit: 10 } });
  });
  for (const query of ['websock', 'checkp', 'authen', 'configur', 'decomp', 'NO_REPLY', 'error']) {
    all.push({ name: `conversations resumable ${query}`, method: 'search_conversations', input: { query, project_id: 'proj-alpha', resumable: true }, sessions });
    all.push({ name: `conversations no helpers ${query}`, method: 'search_conversations', input: { query, project_id: 'proj-alpha', include_duplicates: false, include_approval_reviews: false } });
    all.push({ name: `conversations gamma helpers ${query}`, method: 'search_conversations', input: { query, project_id: 'proj-gamma', include_approval_reviews: false } });
  }
  all.push({ name: 'artifacts all projects error', method: 'search_artifacts', input: { query: 'error', limit: 50 } });
  all.push({ name: 'artifacts unknown kind', method: 'search_artifacts', input: { query: 'error', kinds: ['timeline'] } });
  all.push({ name: 'artifacts both kinds', method: 'search_artifacts', input: { query: 'websocket', kinds: ['conversation', 'conversation_message', 'timeline'] } });
  for (const project of [...projects, undefined]) {
    all.push({ name: `list ${project ?? 'all'}`, method: 'list', input: { ...(project ? { project_id: project } : {}), limit: 100 } });
  }
  all.push({ name: 'list paged', method: 'list', input: { project_id: 'proj-alpha', limit: 5, offset: 3 } });
  all.push({ name: 'list codex', method: 'list', input: { provider: 'codex' } });
  all.push({ name: 'list session', method: 'list', input: { session_id: 'sess-closed' } });
  all.push({ name: 'list resumable', method: 'list', input: { project_id: 'proj-alpha', resumable: true, limit: 100 }, sessions });
  for (const id of ['c01', 'c12', 'c16', 'c17', 'c18', 'c19', 'c20', 'c21', 'c22', 'c30', 'missing']) {
    all.push({ name: `get ${id}`, method: 'get', input: { conversation_id: id } });
  }
  all.push({ name: 'get paged', method: 'get', input: { conversation_id: 'c01', limit: 2, offset: 3 } });
  all.push({ name: 'get anchor', method: 'get', input: { conversation_id: 'c01', anchor_message_id: 'c01-m5', limit: 4 } });
  all.push({ name: 'get anchor quiet', method: 'get', input: { conversation_id: 'c12', anchor_message_id: 'c12-m5', limit: 2 } });
  return all;
}

function run(read: AgentHistoryReadService, method: string, input: Record<string, unknown>, sessions: ConversationSessionState[] = []): unknown {
  switch (method) {
    case 'list': return read.list(input as never, sessions);
    case 'get': return read.get(input as never);
    case 'search_messages': return read.search(input as never);
    case 'search_conversations': {
      seen.length = 0;
      const found = read.searchConversations(input as never, sessions);
      return {
        conversations: found.conversations.map((hit) => {
          const owner = hit.match.messageId ?? hit.id;
          const kind = hit.match.messageId ? 'conversation_message' : 'conversation';
          return { ...hit, score: seen.find((match) => match.kind === kind && match.owner_id === owner)!.score };
        })
      };
    }
    case 'search_artifacts': return read.searchArtifacts(input as never);
    default: throw new Error(`unknown method ${method}`);
  }
}

// Equal neighbouring scores would leave the order to each engine's rowids.
function warnTies(name: string, result: unknown): void {
  const rows = Array.isArray(result) ? result : (result as { results?: unknown[] }).results ?? (result as { conversations?: unknown[] }).conversations;
  if (!rows) return;
  const scores = rows.map((row) => (row as { score?: number }).score);
  if (scores[0] === undefined) return;
  for (let i = 1; i < scores.length; i++) if (scores[i] === scores[i - 1]) console.warn(`tie in ${name} at ${i}`);
}

function insertConversation(db: HistoryDatabaseService, c: Conversation): void {
  db.connection.prepare(`
    insert into conversations (id, provider, provider_conversation_id, project_id, session_id, process_id, worktree_id, source_file_id, title, cwd, provider_version, started_at, updated_at, ended_at, status, link_confidence, link_reason, metadata, created_at, imported_at)
    values (@id, @provider, @provider_conversation_id, @project_id, @session_id, @process_id, @worktree_id, @source_file_id, @title, @cwd, @provider_version, @started_at, @updated_at, @ended_at, @status, @link_confidence, @link_reason, @metadata, @created_at, @imported_at)
    on conflict(id) do update set project_id = excluded.project_id, session_id = excluded.session_id, process_id = excluded.process_id,
      worktree_id = excluded.worktree_id, source_file_id = excluded.source_file_id, title = excluded.title, cwd = excluded.cwd, provider_version = excluded.provider_version,
      started_at = excluded.started_at, updated_at = excluded.updated_at, ended_at = excluded.ended_at, status = excluded.status, link_confidence = excluded.link_confidence,
      link_reason = excluded.link_reason, metadata = excluded.metadata, imported_at = excluded.imported_at
  `).run(c as never);
}

function insertMessages(db: HistoryDatabaseService, conversationId: string, messages: Message[]): void {
  const insert = db.connection.prepare(`
    insert into conversation_messages (id, conversation_id, provider_message_id, parent_provider_message_id, turn_id, seq, role, kind, text, tool_name, tool_status, tool_input_summary, tool_output_summary, redaction_count, token_count, provider_created_at, metadata, created_at)
    values (@id, @conversation_id, @provider_message_id, @parent_provider_message_id, @turn_id, @seq, @role, @kind, @text, @tool_name, @tool_status, @tool_input_summary, @tool_output_summary, @redaction_count, @token_count, @provider_created_at, @metadata, @created_at)
  `);
  for (const m of messages) insert.run({ ...m, conversation_id: conversationId } as never);
}

// Rows for every other carried table, so the importer copies each of them.
function insertSideTables(db: HistoryDatabaseService): void {
  const c = db.connection;
  c.exec(`
    insert into conversation_import_batches (id, trigger, provider, source_id, project_id, started_at, finished_at, status, files_seen, files_imported, conversations_imported, messages_imported)
      values ('batch-1', 'manual', 'claude', 'source-1', 'proj-alpha', '2026-11-01T00:00:00.000Z', '2026-11-01T00:01:00.000Z', 'completed', 3, 3, 3, 40),
             ('batch-2', 'watch', null, null, null, '2026-11-02T00:00:00.000Z', null, 'running', 0, 0, 0, 0);
    insert into conversation_import_files (id, source_id, batch_id, provider, path, source_kind, size_bytes, mtime_ms, content_hash, parser_version, status, warning, error, last_imported_at, metadata)
      values ('file-c01', 'source-1', 'batch-1', 'claude', '/transcripts/c01.jsonl', 'jsonl', 2048, 1764547200000, 'hash-1', 'claude-v3', 'imported', null, null, '2026-11-01T00:01:00.000Z', '{"physicalDigest":"abc"}'),
             ('file-bad', 'source-1', 'batch-1', 'claude', '/transcripts/bad.jsonl', 'jsonl', null, null, null, 'claude-v3', 'error', null, 'unexpected end of JSON', null, '{}');
    insert into conversation_import_watermarks (id, source_id, provider, source_path, parser_version, watermark_kind, value_ms, metadata, last_batch_id, created_at, updated_at)
      values ('wm-1', 'source-1', 'claude', '/transcripts', 'claude-v3', 'mtime', 1764547200000, '{}', 'batch-1', '2026-11-01T00:00:00.000Z', '2026-11-01T00:01:00.000Z');
    insert into conversation_deletions (id, provider, provider_conversation_id, source_file_id, deleted_at, reason)
      values ('del-1', 'claude', 'native-gone', 'file-gone', '2026-10-30T00:00:00.000Z', 'user_deleted_local_copy');
    insert into conversation_media (conversation_id, message_seq, kind, mime, sha256, size_bytes, name, occurred_at, source_path, locator)
      values ('c01', 4, 'image', 'image/png', 'sha-1', 1234, 'screen.png', '2026-10-01T08:10:00.000Z', '/transcripts/c01.jsonl', 'line:12'),
             ('c01', 4, 'image', 'image/png', 'sha-1', 1234, 'screen-again.png', null, '/transcripts/c01.jsonl', 'line:13'),
             ('c01', 5, 'image', 'image/jpeg', 'sha-2', 99, null, null, '/transcripts/c01.jsonl', 'line:14'),
             ('c01', null, 'image', 'image/jpeg', 'sha-3', 1, null, null, '/transcripts/c01.jsonl', 'line:15');
    insert into conversation_skill_uses (conversation_id, provider, skill, invoked_by, occurred_at, subagent)
      values ('c01', 'claude', 'review-loop', 'user', '2026-10-01T08:20:00.000Z', 0);
    insert into conversation_usage (conversation_id, provider, model, occurred_at, input_tokens, cache_read_tokens, output_tokens, cost_usd, subagent, claude_session_id)
      values ('c01', 'claude', 'synthetic-model', '2026-10-01T08:21:00.000Z', 120, 30, 45, 0.0123, 0, null),
             ('c02', 'codex', null, null, 1, 0, 0, null, 1, 'native-c01');
    insert into provider_rate_limits (provider, limit_key, label, used_percent, window_minutes, resets_at, observed_at)
      values ('claude', 'five_hour', '5h', 42.5, 300, '2026-11-01T05:00:00.000Z', '2026-11-01T00:00:00.000Z');
    insert into provider_rate_limit_readings (provider, label, used_percent, observed_at)
      values ('claude', '5h', 40, '2026-11-01T00:00:00.000Z'), ('claude', '5h', 42.5, '2026-11-01T00:10:00.000Z');
    insert into summary_prose_sources (conversation_id, revision, message_count, total_bytes, content_hash)
      values ('c05', 1, 2, 120, 'prose-hash');
    insert into summary_prose (conversation_id, position, message_id, label, text_bytes, message_hash, prefix_hash)
      values ('c05', 0, 'c05-m4', 'User', 80, 'mh-1', 'ph-1');
    insert into history_embedding_vectors (model_key, content_hash, vector)
      values ('bee42637390f8f4c', 'passage-1', x'000102030405060708'), ('bee42637390f8f4c', 'unreferenced', x'ff');
    insert into history_embedding_passages (conversation_id, message_id, seq, chunk, model_key, content_hash)
      values ('c05', 'c05-m4', 4, 0, 'bee42637390f8f4c', 'passage-1');
    insert into history_embedding_state (conversation_id, model_key, passage_count, indexed_at)
      values ('c05', 'bee42637390f8f4c', 1, '2026-11-01T00:00:00.000Z');
    delete from history_embedding_queue;
    insert into history_embedding_queue (conversation_id, generation, marked_at, attempts, retry_after, last_error)
      values ('c02', 3, '2026-11-01T00:00:00.000Z', 1, '2026-11-01T01:00:00.000Z', 'model not installed'), ('orphan', 1, '2026-11-01T00:00:00.000Z', 0, null, null);
  `);
}

async function main(): Promise<void> {
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'history-goldens-'));
  const quiet = path.join(scratch, 'quiet');
  recordQuietReply(quiet, 'sess-quiet', 'msg_quiet');
  const db = new HistoryDatabaseService(scratch);
  db.initialize();
  const search = new HistorySearchIndexService(db);
  for (const { conversation, messages } of dataset()) {
    insertConversation(db, conversation);
    insertMessages(db, conversation.id, messages);
    // The importer indexes nothing of an OpenCode backing transcript.
    if (conversation.link_reason !== 'opencode backing transcript') search.indexConversation(conversation.id);
  }
  db.connection.exec(`update conversations set session_title = 'Rust rewrite planning' where id = 'c05'`);
  db.connection.exec(`update conversations set session_title = '' where id = 'c23'`);
  search.indexConversation('c05');
  search.indexConversation('c23');
  insertSideTables(db);

  const here = process.argv[2]!;
  const fixture = path.join(here, 'fixture.db');
  fs.rmSync(fixture, { force: true });
  db.connection.exec(`vacuum into '${fixture.replaceAll("'", "''")}'`);
  const tables = ['conversation_import_batches', 'conversation_import_files', 'conversation_import_watermarks', 'conversation_deletions',
    'provider_rate_limits', 'provider_rate_limit_readings', 'conversations', 'conversation_messages', 'conversation_media',
    'conversation_skill_uses', 'conversation_usage', 'summary_prose_sources', 'summary_prose', 'history_embedding_passages',
    'history_embedding_state', 'history_embedding_queue', 'history_embedding_vectors'];
  const counts = Object.fromEntries(tables.map((table) => [table, (db.connection.prepare(`select count(*) as n from ${table}`).get() as { n: number }).n]));

  const read = new AgentHistoryReadService(db, quiet);
  const recorded: Array<Record<string, unknown>> = [];
  const capture = (phase: string) => {
    for (const item of cases()) {
      const expected = run(read, item.method, item.input, item.sessions);
      warnTies(`${phase} ${item.name}`, expected);
      recorded.push({ phase, ...item, expected });
    }
  };
  capture('imported');

  for (const edit of edits) {
    if (edit.op === 'session_title') {
      const row = db.connection.prepare(`update conversations set session_title = ? where provider = ? and provider_conversation_id = ? returning id`)
        .get(edit.title, edit.provider, edit.provider_conversation_id) as { id: string };
      search.indexConversation(row.id);
    } else if (edit.op === 'delete') {
      new AgentHistoryDeleteService(db, search).deleteConversation(edit.conversation_id!);
    } else if (edit.op === 'append') {
      const before = (db.connection.prepare(`select count(*) as n from conversation_messages where conversation_id = ?`).get(edit.conversation_id) as { n: number }).n;
      insertMessages(db, edit.conversation_id!, edit.messages!);
      await search.indexConversationAppend(edit.conversation_id!, before, before + edit.messages!.length);
    } else if (edit.op === 'replace') {
      db.connection.prepare(`delete from conversation_messages where conversation_id = ?`).run(edit.conversation_id);
      insertMessages(db, edit.conversation_id!, edit.messages!);
      search.indexConversation(edit.conversation_id!);
    } else if (edit.op === 'upsert') {
      insertConversation(db, edit.conversation!);
      search.indexConversation(edit.conversation!.id);
    }
  }
  capture('edited');

  const goldens = { quiet: [['sess-quiet', 'msg_quiet']], counts, edits, cases: recorded };
  fs.writeFileSync(path.join(here, 'goldens.json'), `${JSON.stringify(goldens, null, 1)}\n`);
  db.dispose();
  fs.rmSync(scratch, { recursive: true, force: true });
  console.log(`captured ${recorded.length} cases`);
}

void main();
