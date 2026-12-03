// Captures the history source goldens from the TypeScript importer.
//
// Writes synthetic transcripts in each harness's native format to
// `fixtures/`, then records what each TypeScript adapter parses from them,
// and what `importWithParser` leaves in history.db over three imports: a
// manual one, an unchanged startup one, and a watcher one after a transcript
// grows. Every transcript here is made up: the repository is public. From
// the repository root:
//
//   pnpm exec tsc -p crates/patterm-history/tests/sources/tsconfig.json
//   node dist/history-goldens/crates/patterm-history/tests/sources/capture.js crates/patterm-history/tests/sources
//   rm -r dist/history-goldens
//
// Outputs keep their real IDs, paths and times; the Rust test normalises
// both sides the same way.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import type { SqliteConnection } from '../../../../app/Database/SqliteConnection';
import { DatabaseService } from '../../../../app/Services/DatabaseService';
import { HistoryDatabaseService } from '../../../../app/Services/HistoryDatabaseService';
import { HistorySearchIndexService } from '../../../../app/Services/AgentHistory/HistorySearchIndexService';
import { AgentHistoryImportService } from '../../../../app/Services/AgentHistory/AgentHistoryImportService';
import { AgentHistoryReadService } from '../../../../app/Services/AgentHistory/AgentHistoryReadService';
import { ConversationMediaService } from '../../../../app/Services/AgentHistory/ConversationMediaService';
import { ProviderHistoryDiscoveryService } from '../../../../app/Services/AgentHistory/ProviderHistoryDiscoveryService';
import { SecretRedactor } from '../../../../app/Services/AgentHistory/SecretRedactor';
import { ConversationTitleSync } from '../../../../app/Services/AgentHistory/ConversationTitleSync';

const here = path.resolve(process.argv[2] ?? '.');
const fixtures = path.join(here, 'fixtures');

// Every file gets this mtime, in whole seconds, so fingerprints match.
const MTIME_S = 4_102_444_800;
// Dates are in 2099 so the 35-day quota history always keeps them.
const at = (minute: number) => new Date(Date.UTC(2099, 0, 2, 10, minute, 0)).toISOString();
const PNG = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';
const SECRET = 'hunter2-synthetic-secret';
const CLAUDE_MAIN = '11111111-1111-4111-8111-111111111111';
const CLAUDE_RESUMED = '22222222-2222-4222-8222-222222222222';
const CLAUDE_WORKTREE = '33333333-3333-4333-8333-333333333333';
const CLAUDE_BACKING = '44444444-4444-4444-8444-444444444444';
const CODEX_MAIN = '019a0000-0000-7000-8000-000000000001';
const CODEX_GUARDIAN = '019a0000-0000-7000-8000-000000000002';

function jsonl(file: string, rows: unknown[], trailing = '\n'): void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, rows.map((row) => JSON.stringify(row)).join('\n') + trailing);
}

function claude(): void {
  const dir = path.join(fixtures, 'claude', 'projects', '-work-app');
  const base = { sessionId: CLAUDE_MAIN, cwd: '/work/app', version: '2.1.0', gitBranch: 'main', userType: 'external' };
  const usage = (input: number, output: number) => ({ input_tokens: input, cache_read_input_tokens: 100, cache_creation_input_tokens: 50, cache_creation: { ephemeral_1h_input_tokens: 20, ephemeral_5m_input_tokens: 30 }, output_tokens: output });
  const user = { ...base, type: 'user', uuid: 'u1', parentUuid: null, promptId: 'p1', timestamp: at(0), message: { role: 'user', content: 'Fix the flaky login test\nIt fails on CI about once a day.' } };
  jsonl(path.join(dir, `${CLAUDE_MAIN}.jsonl`), [
    { type: 'permission-mode', permissionMode: 'default', sessionId: CLAUDE_MAIN },
    user,
    { ...base, type: 'assistant', uuid: 'a1', parentUuid: 'u1', promptId: 'p1', requestId: 'req_1', timestamp: at(1), message: { id: 'msg_1', role: 'assistant', model: 'claude-opus-5-5', content: [
      { type: 'thinking', thinking: 'The test probably races the server start.', signature: 'sig' },
      { type: 'text', text: 'Reading the test first.' },
      { type: 'tool_use', id: 'toolu_1', name: 'Read', input: { file_path: '/work/app/tests/login.test.ts' } }
    ], usage: usage(10, 30) } },
    { ...base, type: 'user', uuid: 'u2', parentUuid: 'a1', promptId: 'p1', timestamp: at(2), message: { role: 'user', content: [
      { type: 'tool_result', tool_use_id: 'toolu_1', content: `const apiKey = "sk-synthetic0123456789abcdefghij";\nconst pass = "${SECRET}";\nawait startServer();` }
    ] }, toolUseResult: { type: 'text' } },
    { ...base, type: 'assistant', uuid: 'a2', parentUuid: 'u2', promptId: 'p1', timestamp: at(3), message: { id: 'msg_2', role: 'assistant', model: 'claude-opus-5-5', content: [
      { type: 'tool_use', id: 'toolu_2', name: 'Read', input: { file_path: '/work/app/docs/failure.png' } }
    ], usage: usage(12, 8) } },
    { ...base, type: 'user', uuid: 'u3', parentUuid: 'a2', promptId: 'p1', timestamp: at(4), message: { role: 'user', content: [
      { type: 'tool_result', tool_use_id: 'toolu_2', content: [{ type: 'image', source: { type: 'base64', media_type: 'image/png', data: PNG } }] }
    ] } },
    { ...base, type: 'user', uuid: 'u4', parentUuid: 'u3', isMeta: true, sourceToolUseID: 'toolu_3', timestamp: at(5), message: { role: 'user', content: [{ type: 'text', text: 'Base directory for this skill: /home/dev/.claude/skills/review\n\nReview the change.' }] } },
    { ...base, type: 'user', uuid: 'u5', parentUuid: 'u4', promptId: 'p2', timestamp: at(6), message: { role: 'user', content: [
      { type: 'text', text: 'Here is the screenshot from CI' },
      { type: 'image', source: { type: 'base64', media_type: 'image/png', data: PNG } }
    ] } },
    { ...base, type: 'user', uuid: 'u6', parentUuid: 'u5', timestamp: at(7), message: { role: 'user', content: '<command-name>/model</command-name>\n<command-message>model</command-message>\n<command-args>opus</command-args>' } },
    { ...base, type: 'user', uuid: 'u7', parentUuid: 'u6', timestamp: at(7), message: { role: 'user', content: '<local-command-stdout>Set model to opus</local-command-stdout>' } },
    { ...base, type: 'attachment', uuid: 'q1', parentUuid: 'u7', timestamp: at(8), attachment: { type: 'queued_command', commandMode: 'prompt', prompt: 'Also check the retry logic', source_uuid: 'u8' } },
    { ...base, type: 'user', uuid: 'u8', parentUuid: 'q1', timestamp: at(8), message: { role: 'user', content: 'Also check the retry logic' } },
    { ...base, type: 'assistant', uuid: 'a3', parentUuid: 'u8', timestamp: at(9), message: { id: 'msg_3', role: 'assistant', model: 'claude-opus-5-5', content: [{ type: 'text', text: 'The test now waits for the server before logging in.' }], usage: usage(20, 40) } },
    // A move into a worktree re-appends the chain under the same uuids.
    user,
    { ...base, type: 'system', uuid: 's1', subtype: 'compact_boundary', timestamp: at(10), content: 'Conversation compacted' },
    { ...base, type: 'user', uuid: 'u9', isCompactSummary: true, timestamp: at(10), message: { role: 'user', content: 'Summary of the earlier conversation.' } }
  ]);
  jsonl(path.join(dir, CLAUDE_MAIN, 'subagents', 'agent-a1.jsonl'), [
    { ...base, isSidechain: true, agentId: 'a1', type: 'assistant', uuid: 'sa1', timestamp: at(3), message: { id: 'msg_sub_1', role: 'assistant', model: 'claude-haiku-5-5', content: [{ type: 'text', text: 'Searched the tests.' }], usage: { input_tokens: 5, output_tokens: 7 } } }
  ]);
  const resumed = { sessionId: CLAUDE_RESUMED, cwd: '/work/app', version: '2.1.0' };
  jsonl(path.join(dir, `${CLAUDE_RESUMED}.jsonl`), [
    { ...resumed, type: 'user', uuid: 'r1', timestamp: at(20), message: { role: 'user', content: 'Plan the database migration' } },
    { ...resumed, type: 'assistant', uuid: 'r2', parentUuid: 'r1', timestamp: at(21), message: { id: 'msg_r2', role: 'assistant', model: 'claude-opus-5-5', content: [{ type: 'text', text: 'Three steps: copy, verify, switch.' }], usage: { input_tokens: 3, output_tokens: 9 } } }
  ]);
  const worktree = { sessionId: CLAUDE_WORKTREE, cwd: '/work/app/.worktrees/feature', version: '2.1.0' };
  jsonl(path.join(fixtures, 'claude', 'projects', '-work-app--worktrees-feature', `${CLAUDE_WORKTREE}.jsonl`), [
    { ...worktree, type: 'user', uuid: 'w1', timestamp: at(30), message: { role: 'user', content: 'Rename the feature flag' } },
    { ...worktree, type: 'assistant', uuid: 'w2', parentUuid: 'w1', timestamp: at(31), message: { id: 'msg_w2', role: 'assistant', model: 'claude-opus-5-5', content: [{ type: 'text', text: 'Renamed it in four files.' }] } }
  ], '');
  const backing = { sessionId: CLAUDE_BACKING, cwd: '/work/app', version: '2.1.0' };
  jsonl(path.join(dir, `${CLAUDE_BACKING}.jsonl`), [
    { ...backing, type: 'user', uuid: 'b1', timestamp: at(40), message: { role: 'user', content: 'Summarise the open pull requests' } },
    { ...backing, type: 'assistant', uuid: 'b2', parentUuid: 'b1', timestamp: at(41), message: { id: 'msg_b2', role: 'assistant', model: 'claude-opus-5-5', content: [{ type: 'text', text: 'There are two.' }], usage: { input_tokens: 4, output_tokens: 6 } } }
  ]);
  fs.writeFileSync(path.join(fixtures, 'claude', 'history.jsonl'), '{"display":"not a transcript"}\n');
}

function codex(): void {
  const dir = path.join(fixtures, 'codex', 'sessions', '2099', '01', '02');
  const row = (minute: number, type: string, payload: Record<string, unknown>) => ({ timestamp: at(minute), type, payload });
  const tokens = (minute: number, input: number, cached: number, output: number, reasoning: number, primary: number, secondary: number) => row(minute, 'event_msg', {
    type: 'token_count',
    info: { total_token_usage: { input_tokens: input, cached_input_tokens: cached, output_tokens: output, reasoning_output_tokens: reasoning, total_tokens: input + output }, last_token_usage: { input_tokens: 1, output_tokens: 1 } },
    rate_limits: { limit_id: 'codex', primary: { used_percent: primary, window_minutes: 300, resets_at: 4_102_462_800 }, secondary: { used_percent: secondary, window_minutes: 10_080, resets_at: 4_103_049_600 } }
  });
  jsonl(path.join(dir, `rollout-2099-01-02T10-00-00-${CODEX_MAIN}.jsonl`), [
    row(0, 'session_meta', { id: CODEX_MAIN, timestamp: at(0), cwd: '/work/api', originator: 'codex_cli_rs', cli_version: '0.169.0', instructions: null }),
    row(0, 'response_item', { type: 'message', role: 'developer', content: [{ type: 'input_text', text: '<permissions instructions>' }] }),
    row(0, 'turn_context', { turn_id: 'turn-1', cwd: '/work/api', model: 'gpt-5.5-codex', approval_policy: 'on-request' }),
    row(1, 'event_msg', { type: 'user_message', message: 'Add pagination to the list endpoint' }),
    row(1, 'response_item', { type: 'message', role: 'user', content: [{ type: 'input_text', text: 'Add pagination to the list endpoint' }, { type: 'input_image', image_url: `data:image/png;base64,${PNG}` }] }),
    row(2, 'response_item', { type: 'reasoning', summary: [{ type: 'summary_text', text: 'Find the handler' }], encrypted_content: 'x' }),
    row(2, 'response_item', { type: 'function_call', name: 'shell', arguments: '{"command":["rg","list_items"],"workdir":"/work/api"}', call_id: 'call_1' }),
    row(3, 'response_item', { type: 'function_call_output', call_id: 'call_1', output: '{"output":"src/routes.rs:12: fn list_items()\\n","metadata":{"exit_code":0}}' }),
    tokens(3, 1200, 1000, 80, 20, 10.5, 2),
    row(4, 'response_item', { type: 'custom_tool_call', name: 'apply_patch', input: '*** Begin Patch\n*** Update File: src/routes.rs\n+    page: u32,\n*** End Patch', call_id: 'call_2', status: 'completed' }),
    row(4, 'response_item', { type: 'custom_tool_call_output', call_id: 'call_2', output: 'Success. Updated src/routes.rs' }),
    row(5, 'event_msg', { type: 'agent_message', message: 'Added a page parameter.' }),
    row(5, 'response_item', { type: 'message', role: 'assistant', content: [{ type: 'output_text', text: 'Added a page parameter.' }] }),
    tokens(5, 2500, 2000, 200, 50, 12, 2),
    tokens(6, 2500, 2000, 200, 50, 12, 3)
  ]);
  jsonl(path.join(dir, `rollout-2099-01-02T10-30-00-${CODEX_GUARDIAN}.jsonl`), [
    row(30, 'session_meta', { id: CODEX_GUARDIAN, parent_thread_id: CODEX_MAIN, timestamp: at(30), cwd: '/work/api', cli_version: '0.169.0' }),
    row(30, 'session_meta', { id: CODEX_MAIN, timestamp: at(0), cwd: '/work/api', cli_version: '0.169.0' }),
    row(30, 'turn_context', { turn_id: 'turn-g', model: 'gpt-5.5-codex' }),
    row(31, 'response_item', { type: 'message', role: 'user', content: [{ type: 'input_text', text: 'The following is the Codex agent history whose request action you are assessing.' }] }),
    row(32, 'response_item', { type: 'message', role: 'assistant', content: [{ type: 'output_text', text: 'Low risk.' }] })
  ]);
}

function agy(): void {
  const id = 'aaaaaaaa-0000-4000-8000-000000000001';
  jsonl(path.join(fixtures, 'agy', 'brain', id, '.system_generated', 'logs', 'transcript.jsonl'), [
    { step_index: 0, type: 'USER_INPUT', source: 'USER_EXPLICIT', created_at: at(50), content: '<USER_REQUEST>\nList the slow queries\nfrom last week\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is now.\n</ADDITIONAL_METADATA>' },
    { step_index: 1, type: 'PLANNER_RESPONSE', source: 'MODEL', created_at: at(51), status: 'DONE', model: 'gemini-3-pro', thinking: 'Check the slow log.', content: 'Reading the slow query log.', input_tokens: 40, output_tokens: 12, cache_read_tokens: 4, tool_calls: [{ name: 'view_file', args: { AbsolutePath: '"/var/log/slow.log"', StartLine: '1' } }] },
    { step_index: 1, type: 'PLANNER_RESPONSE', source: 'MODEL', created_at: at(51), content: 'repeated step' },
    { step_index: 2, type: 'GENERIC', source: 'MODEL', created_at: at(52), status: 'DONE', content: 'Created At: 2099-01-02\nCompleted At: 2099-01-02\nselect * from orders; 4.2s' },
    { step_index: 3, type: 'ERROR_MESSAGE', source: 'SYSTEM', created_at: at(53), content: 'Rate limited, retrying' },
    { step_index: 4, type: 'USER_INPUT', source: 'USER_EXPLICIT', created_at: at(54), content: 'no wrapper here' }
  ]);
}

function opencode(): void {
  const file = path.join(fixtures, 'opencode', 'opencode.db');
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.rmSync(file, { force: true });
  const db = new DatabaseSync(file);
  db.exec(`
    create table session (id text primary key, project_id text, parent_id text, slug text, directory text, title text, version text,
      agent text, model text, metadata text, time_created integer, time_updated integer, time_archived integer);
    create table message (id text primary key, session_id text, time_created integer, time_updated integer, data text);
    create table part (id text primary key, message_id text, session_id text, time_created integer, time_updated integer, data text);
    create table session_v2 (id text primary key, project_id text, parent_id text, directory text, title text, version text,
      agent text, model text, metadata text, time_created integer, time_updated integer, time_archived integer);
    create table session_message (id text primary key, session_id text, type text, seq integer, time_created integer, time_updated integer, data text);
  `);
  const ms = (minute: number) => Date.UTC(2099, 0, 2, 11, minute, 0);
  const session = db.prepare(`insert into session (id, directory, title, version, agent, model, metadata, parent_id, time_created, time_updated, time_archived) values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`);
  session.run('ses_legacy', '/work/web', 'Tidy the CSS', '1.2.0', 'build', null, '{"share":false}', null, ms(0), ms(5), null);
  session.run('ses_child', '/work/web', 'Explore styles', '1.2.0', 'explore', null, null, 'ses_legacy', ms(1), ms(2), null);
  session.run('ses_archived', '/work/web', 'Old', '1.2.0', null, null, null, null, ms(0), ms(1), ms(3));
  const message = db.prepare(`insert into message values (?, ?, ?, ?, ?)`);
  const part = db.prepare(`insert into part values (?, ?, ?, ?, ?, ?)`);
  message.run('msg_u1', 'ses_legacy', ms(0), ms(0), JSON.stringify({ role: 'user', time: { created: ms(0) } }));
  part.run('prt_u1', 'msg_u1', 'ses_legacy', ms(0), ms(0), JSON.stringify({ type: 'text', text: 'Remove unused selectors' }));
  part.run('prt_u2', 'msg_u1', 'ses_legacy', ms(0), ms(0), JSON.stringify({ type: 'file', mime: 'image/png', filename: 'page.png', url: `data:image/png;base64,${PNG}` }));
  message.run('msg_a1', 'ses_legacy', ms(1), ms(4), JSON.stringify({ role: 'assistant', parentID: 'msg_u1', modelID: 'claude-sonnet-5-5', providerID: 'anthropic', cost: 0.0123, tokens: { input: 100, output: 40, reasoning: 10, cache: { read: 300, write: 20 } }, time: { created: ms(1), completed: ms(4) } }));
  part.run('prt_a1', 'msg_a1', 'ses_legacy', ms(1), ms(1), JSON.stringify({ type: 'reasoning', text: 'Look for dead selectors.', time: { start: ms(1), end: ms(1) } }));
  part.run('prt_a2', 'msg_a1', 'ses_legacy', ms(2), ms(2), JSON.stringify({ type: 'tool', tool: 'read', callID: 'call_r1', state: { status: 'completed', input: { filePath: '/work/web/src/site.css' }, output: '<path>/work/web/src/site.css</path>\n<type>file</type>\n<content>\n.unused { color: red }\n</content>', metadata: { preview: '.unused { color: red }' } } }));
  part.run('prt_a3', 'msg_a1', 'ses_legacy', ms(3), ms(3), JSON.stringify({ type: 'text', text: 'Removed three selectors.', time: { start: ms(3), end: ms(4) } }));
  part.run('prt_a4', 'msg_a1', 'ses_legacy', ms(4), ms(4), JSON.stringify({ type: 'step-finish', tokens: { total: 450 } }));
  message.run('msg_c1', 'ses_child', ms(1), ms(2), JSON.stringify({ role: 'user', time: { created: ms(1) } }));
  part.run('prt_c1', 'msg_c1', 'ses_child', ms(1), ms(1), JSON.stringify({ type: 'text', text: 'Find the stylesheets' }));
  message.run('msg_x1', 'ses_archived', ms(0), ms(0), JSON.stringify({ role: 'user' }));
  part.run('prt_x1', 'msg_x1', 'ses_archived', ms(0), ms(0), JSON.stringify({ type: 'text', text: 'archived' }));

  db.prepare(`insert into session_v2 (id, directory, title, version, agent, model, metadata, parent_id, time_created, time_updated, time_archived) values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`)
    .run('ses_v2', '/work/app', 'Review open pull requests', '2.0.0', '{"name":"build"}', '{"id":"claude-opus"}', null, null, ms(10), ms(14), null);
  const sm = db.prepare(`insert into session_message values (?, ?, ?, ?, ?, ?, ?)`);
  sm.run('sm1', 'ses_v2', 'user', 1, ms(10), ms(10), JSON.stringify({ text: 'Summarise the open pull requests', files: [{ name: 'notes.md', mime: 'text/markdown' }, { mime: 'image/png', name: 'board.png', data: PNG }] }));
  sm.run('sm2', 'ses_v2', 'assistant', 2, ms(11), ms(12), JSON.stringify({
    model: { providerID: 'claude-agent', id: 'claude-opus' }, cost: 0.02, tokens: { input: 50, output: 30, reasoning: 0, cache: { read: 10, write: 5 } }, time: { created: ms(11), completed: ms(12) },
    content: [
      { type: 'text', text: 'Checking the list.', native: { sessionID: CLAUDE_BACKING }, time: { completed: ms(11) } },
      { type: 'tool', name: 'bash', state: { status: 'completed', input: { command: 'gh pr list' }, content: [{ type: 'text', text: '#12 Fix login' }, { type: 'text', text: '#13 Pagination' }] } },
      { type: 'text', text: 'There are two.', time: { completed: ms(12) } }
    ]
  }));
  sm.run('sm3', 'ses_v2', 'shell', 3, ms(13), ms(13), JSON.stringify({ command: 'git status', status: 'completed', output: 'clean' }));
  sm.run('sm4', 'ses_v2', 'compaction', 4, ms(14), ms(14), JSON.stringify({ summary: 'Reviewed two pull requests.' }));
  sm.run('sm5', 'ses_v2', 'synthetic', 5, ms(14), ms(14), JSON.stringify({ text: 'hidden' }));
  sm.run('sm6', 'ses_v2', 'assistant', 6, ms(14), ms(14), JSON.stringify({ model: { providerID: 'anthropic', id: 'claude-opus' }, content: [{ type: 'text', text: 'Still writing' }] }));
  db.close();
}

function mtimes(root: string, seconds = MTIME_S): void {
  for (const entry of fs.readdirSync(root, { withFileTypes: true, recursive: true })) {
    if (entry.isFile()) fs.utimesSync(path.join(entry.parentPath, entry.name), seconds, seconds);
  }
}

// Fills NOT NULL columns without defaults, so rows need only what matters.
function insert(db: SqliteConnection, table: string, row: Record<string, unknown>): void {
  const columns = db.prepare(`pragma table_info(${table})`).all() as Array<{ name: string; type: string; notnull: number; dflt_value: unknown; pk: number }>;
  const values: Record<string, unknown> = {};
  for (const column of columns) {
    if (column.name in row) values[column.name] = row[column.name];
    else if (column.notnull && column.dflt_value === null) values[column.name] = /INT|REAL/i.test(column.type) ? 0 : '';
  }
  const names = Object.keys(values);
  db.prepare(`insert into ${table} (${names.join(', ')}) values (${names.map(() => '?').join(', ')})`).run(...names.map((name) => values[name] as string | number | null));
}

function dump(db: SqliteConnection): Record<string, unknown[]> {
  const tables = ['conversations', 'conversation_messages', 'conversation_import_files', 'conversation_import_batches', 'conversation_import_watermarks',
    'conversation_usage', 'conversation_skill_uses', 'conversation_media', 'provider_rate_limits', 'provider_rate_limit_readings',
    'conversation_deletions', 'summary_prose', 'summary_prose_sources'];
  return Object.fromEntries(tables.map((table) => [table, db.prepare(`select * from ${table}`).all()]));
}

async function main(): Promise<void> {
  fs.rmSync(fixtures, { recursive: true, force: true });
  claude();
  codex();
  agy();
  opencode();
  mtimes(fixtures);

  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-history-sources-'));
  const root = path.join(work, 'sources');
  fs.cpSync(fixtures, root, { recursive: true });
  mtimes(root);
  SecretRedactor.useKnownValues([SECRET]);

  const discovery = new ProviderHistoryDiscoveryService();
  const roots = { claude: path.join(root, 'claude', 'projects'), codex: path.join(root, 'codex', 'sessions'), opencode: path.join(root, 'opencode', 'opencode.db'), agy: path.join(root, 'agy', 'brain') };
  const parsed = Object.fromEntries(Object.entries(roots).map(([provider, source]) => {
    const adapter = discovery.adapter(provider as keyof typeof roots);
    const files = adapter.discoverFiles(source).sort();
    return [provider, files.map((file) => ({ file, fingerprint: (adapter.fingerprintFile?.(file) ?? null), quick: adapter.quickFingerprintFile?.(file) ?? null, ...adapter.parseFile(file) }))];
  }));

  const appData = path.join(work, 'app');
  const app = new DatabaseService(appData);
  app.initialize();
  const link = {
    projects: [{ id: 'proj-app', path: '/work/app' }, { id: 'proj-web', path: '/work/web' }],
    worktrees: [{ id: 'wt-feature', project_id: 'proj-app', worktree_path: '/work/app/.worktrees/feature', repo_path: '/work/app', created_at: '2099-01-01T00:00:00.000Z' }],
    sessions: [
      { id: 'sess-resumed', project_id: 'proj-app', process_id: 'process_9', worktree_id: null, harness: 'claude', resume_id: CLAUDE_RESUMED, cwd: '/work/app', started_at: '2099-01-02T10:19:00.000Z', exited_at: null },
      { id: 'sess-api', project_id: 'proj-app', process_id: null, worktree_id: null, harness: 'codex', resume_id: null, cwd: '/work/api', started_at: '2099-01-02T09:00:00.000Z', exited_at: '2099-01-02T12:00:00.000Z' }
    ]
  };
  const sources = Object.entries(roots).map(([provider, source], index) => ({ id: `src-${index}`, provider, kind: provider === 'opencode' ? 'opencode_db' : 'default', path: source }));
  for (const project of link.projects) insert(app.connection, 'projects', { id: project.id, name: project.id, path: project.path, created_at: '2099-01-01T00:00:00.000Z', updated_at: '2099-01-01T00:00:00.000Z' });
  for (const worktree of link.worktrees) insert(app.connection, 'worktrees', { ...worktree, name: worktree.id, branch: 'feature', updated_at: worktree.created_at });
  for (const session of link.sessions) insert(app.connection, 'sessions', { ...session, kind: 'agent', status: 'running', role: 'root' });
  for (const source of sources) insert(app.connection, 'conversation_import_sources', { id: source.id, provider: source.provider, source_kind: source.kind, path: source.path, enabled: 1, watch_enabled: 1, created_at: '2099-01-01T00:00:00.000Z', updated_at: '2099-01-01T00:00:00.000Z' });
  const titles = [{ harness: 'claude', resume_id: CLAUDE_RESUMED, interface_mode: 'integrated', display_name: 'Migration plan', auto_title: null, last_title: null }];
  app.connection.prepare(`update sessions set interface_mode = ?, display_name = ? where id = 'sess-resumed'`).run('integrated', 'Migration plan');

  const history = new HistoryDatabaseService(appData);
  history.initialize();
  const search = new HistorySearchIndexService(history);
  const imports = new AgentHistoryImportService(history, discovery, null, search, app);
  const parseFile = async (input: { candidate: { provider: keyof typeof roots }; filePath: string; options?: Parameters<typeof discovery.adapters[number]['parseFile']>[1] }) => {
    const adapter = discovery.adapter(input.candidate.provider);
    return adapter.parseFileStream?.(input.filePath, input.options) ?? adapter.parseFile(input.filePath, input.options);
  };
  const runs: unknown[] = [];
  const run = async (request: Record<string, unknown>) => {
    const progress: unknown[] = [];
    const result = await imports.importWithParser(request as never, parseFile as never, (step) => progress.push(step));
    runs.push({ request, result, progressSteps: progress.length, tables: dump(history.connection) });
  };
  await run({ trigger: 'manual' });
  // As the worker's sync_titles job: sync, then reindex stale titles.
  const retitled = new ConversationTitleSync(history, app).sync();
  for (const id of search.staleTitles()) await search.indexConversationAsync(id);
  await run({ trigger: 'startup' });
  const grown = path.join(roots.claude, '-work-app', `${CLAUDE_MAIN}.jsonl`);
  const line = `${JSON.stringify({ sessionId: CLAUDE_MAIN, cwd: '/work/app', type: 'user', uuid: 'u10', parentUuid: 'a3', timestamp: at(11), message: { role: 'user', content: 'Thanks, ship it' } })}\n`;
  fs.appendFileSync(grown, line);
  fs.utimesSync(grown, MTIME_S + 60, MTIME_S + 60);
  await run({ trigger: 'watcher', provider: 'claude', path: roots.claude });

  const read = new AgentHistoryReadService(history);
  const id = (provider: string, native: string) => (history.connection.prepare(`select id from conversations where provider = ? and provider_conversation_id = ?`).get(provider, native) as { id: string }).id;
  const main = id('claude', CLAUDE_MAIN);
  const guardian = id('codex', CODEX_GUARDIAN);
  const parentLinks = [{ provider: 'claude', resumeId: CLAUDE_RESUMED, parentProvider: 'claude', parentResumeId: CLAUDE_MAIN }];
  const media = new ConversationMediaService(history);
  const mediaList = media.list({ project_id: 'proj-app' });
  const reads = {
    families: read.families({ project_id: 'proj-app' }, parentLinks),
    familiesWeb: read.families({ project_id: 'proj-web', provider: 'opencode' }),
    familyRoots: Object.fromEntries(read.familyRoots('proj-app', [guardian, id('claude', CLAUDE_RESUMED), main], parentLinks)),
    tail: read.tail(main, 3),
    tailBefore: read.tail(main, 2, 3),
    archive: read.archive('claude', CLAUDE_MAIN, 'proj-app', at(5), 1, 3),
    conversationsByIds: read.conversationsByIds([main, guardian]).sort((a, b) => a.id.localeCompare(b.id)),
    messageTexts: Object.fromEntries([...read.messageTexts((history.connection.prepare(`select id from conversation_messages where conversation_id = ? order by seq limit 3`).all(main) as Array<{ id: string }>).map((row) => row.id))].sort()),
    newProse: read.newProse({ importedSince: '2000-01-01T00:00:00.000Z', firstSince: '2000-01-01T00:00:00.000Z', marks: new Map([[main, 2]]), excludeSessions: new Set(['sess-api']), limit: 4 }),
    conversationForSession: read.conversationIdForSession({ sessionId: 'sess-resumed', provider: 'claude', resumeId: CLAUDE_RESUMED, projectId: 'proj-app' }),
    importStatus: read.importStatus(20, []),
    media: mediaList,
    mediaSession: media.list({ project_id: 'proj-app', session_id: 'sess-resumed', kind: 'pasted' }, { provider: 'claude', resumeId: CLAUDE_MAIN }),
    mediaData: mediaList.items.map((item) => media.read({ project_id: 'proj-app', sha256: item.sha256 })),
    // An OpenCode backing transcript is kept out of search.
    searchArtifacts: read.searchArtifacts({ query: 'Summarise the open pull requests', project_id: 'proj-app', limit: 20 }),
    searchMessages: read.search({ query: 'Summarise the open pull requests', project_id: 'proj-app', limit: 20 })
  };

  const output = { root, mtime: MTIME_S, secret: SECRET, sources, link, titles, retitled: retitled.length, grow: { file: grown, line, mtime: MTIME_S + 60 }, parentLinks, parsed, runs, reads };
  fs.writeFileSync(path.join(here, 'sources.json'), `${JSON.stringify(output, null, 1)}\n`);
  history.dispose();
  app.dispose();
  fs.rmSync(work, { recursive: true, force: true });
}

void main();
