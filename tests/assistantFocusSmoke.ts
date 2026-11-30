import assert from 'node:assert/strict';

import { findProcess } from '../resources/js/lib/agentMentions';
import { bareToolName, isBackgroundMessage, toolProcessCall } from '../resources/js/lib/assistantFocus';
import { buildTranscriptTool, type TranscriptMessage } from '../resources/js/lib/integratedConversation';
import { buildPattermToolView, parseMemoryText } from '../resources/js/lib/pattermToolDisplay';
import type { ProcessRecord, ProjectWorkbench, SessionRecord } from '../resources/js/types';

function session(id: string, processId: string, title: string, exitedAt: string | null = null): SessionRecord {
  return {
    id, parentId: null, processId, worktreeId: null, harness: 'codex',
    sessionRole: 'orchestrator', resumeStatus: 'unknown', activity: 'idle', lastTitle: title, displayName: null,
    model: null, reasoning: null, startedAt: '2026-10-03T10:00:00Z', exitedAt
  };
}

function process(id: string, name: string, status = 'running'): ProcessRecord {
  return {
    id, parentProcessId: null, kind: 'process', name, command: name, cwd: null, argv: [], status, activity: 'idle',
    ptyProcessId: `pty-${id}`, worktreeId: null, autoRestart: false, exitedAt: null, exitCode: null
  };
}

const projects: ProjectWorkbench[] = [
  {
    project: { id: 'project_a', name: 'Alpha', path: '/a' },
    projectSessions: [session('session_login', 'process_1', 'Fix login'), session('session_old', 'process_9', 'Old work', '2026-10-03T09:00:00Z')],
    processes: [process('process_3', 'pnpm dev')], worktrees: [], timers: []
  },
  {
    project: { id: 'project_b', name: 'Beta', path: '/b' },
    projectSessions: [session('session_docs', 'process_2', 'Write docs')],
    processes: [], worktrees: [], timers: []
  }
];

let next = 0;
// A Codex MCP call as the transcript projection shows it.
function call(tool: string, args: Record<string, unknown> | string, output = '', status: 'running' | 'completed' | 'failed' = 'completed'): TranscriptMessage {
  return {
    id: `row_${next += 1}`, role: 'assistant', kind: 'tool', text: output, title: 'MCP',
    tool: { name: 'mcpToolCall', family: 'mcp', status, title: 'MCP', input: { server: 'patterm', tool, arguments: args }, output }
  };
}

// Patterm's notes from someone else are told apart from the user's own messages.
for (const text of ['[Patterm notifications]\n- [failure] Alpha (process process_1)', '[agent message from process_1 (Alpha / Fix login), not the user]\nDone', '[report from process_2: completed]', '[Patterm timer t: condition met]', '[message from process_1]\nhi', '[system] timer fired', '[Failure reported by process_1 (x)]']) {
  assert.ok(isBackgroundMessage(text), text);
}
assert.equal(isBackgroundMessage('[draft] please look at the login agent'), false);

// Tool names arrive bare, prefixed, or namespaced.
assert.equal(bareToolName('get_process_output'), 'get_process_output');
assert.equal(bareToolName('mcp__patterm__send_message'), 'send_message');
assert.equal(bareToolName('worktree_list'), 'worktree_list');
assert.equal(bareToolName('patterm_f37653dcf531_send_message'), 'send_message');

// Tool rows name the process they act on or read, for links.
const toolOf = (row: TranscriptMessage) => row.tool!;
assert.deepEqual(toolProcessCall(toolOf(call('get_process_output', { process_id: 'process_2' }))), { tool: 'get_process_output', processId: 'process_2' });
assert.deepEqual(toolProcessCall(toolOf(call('send_message', '{"target_process_id":"process_1"}'))), { tool: 'send_message', processId: 'process_1' });
assert.deepEqual(toolProcessCall(toolOf(call('spawn_agent', {}, '{"process_id": "process_7"}'))), { tool: 'spawn_agent', processId: 'process_7' });
// Claude passes the arguments as the input itself.
assert.deepEqual(toolProcessCall(buildTranscriptTool('mcp__patterm__send_message', { input: { name: 'x', target_process_id: 'process_4' }, state: 'completed' }, 'x')), { tool: 'send_message', processId: 'process_4' });
assert.deepEqual(toolProcessCall(buildTranscriptTool('mcp__patterm__get_process_output', { input: { process_id: 'process_3' }, state: 'completed' }, 'x')), { tool: 'get_process_output', processId: 'process_3' });
assert.equal(toolProcessCall(toolOf(call('get_process_output', { process_id: 'process_1' }, '', 'failed'))), null);
assert.equal(toolProcessCall(toolOf(call('list_processes', { project_id: 'project_a' }))), null);
assert.equal(toolProcessCall(toolOf(call('send_message', { target_process_id: 'assistant' }))), null);
// Antigravity direct and gateway calls resolve the same process links.
assert.deepEqual(
  toolProcessCall(buildTranscriptTool('mcp_patterm_send_message', { input: { target_process_id: 'process_5', message: 'hi', toolSummary: 'Ping' }, state: { status: 'completed' } }, 'ok')),
  { tool: 'send_message', processId: 'process_5' }
);
assert.deepEqual(
  toolProcessCall(buildTranscriptTool('mcp_patterm_call', { input: { tool: 'get_conversation_output', arguments: { process_id: 'process_6' }, toolSummary: 'Read' }, state: { status: 'completed' } }, '{}')),
  { tool: 'get_conversation_output', processId: 'process_6' }
);

// First-party Patterm MCP tools format cleanly across memory, messaging, and context.
{
  const writeTool = buildTranscriptTool(
    'mcp_patterm_call',
    {
      input: {
        tool: 'assistant_memory_write',
        arguments: {
          mode: 'supersede',
          lines: [{ text: 'Prefer concise tool displays', importance: 'high', project_id: 'project_a' }],
          replaces: ['memory_old_1'],
          evidence: 'conv_123'
        },
        toolSummary: 'Save preference'
      },
      state: { status: 'completed' }
    },
    'Created At: 2026-11-28T13:00:00+01:00\nCompleted At: 2026-11-28T13:00:01+01:00\n{"revision":42,"ids":["memory_new_1"],"retired":["memory_old_1"],"pressure":null}'
  );
  const writeView = buildPattermToolView(writeTool);
  assert.equal(writeView?.title, 'Supersede memory');
  assert.equal(writeView?.target, 'Prefer concise tool displays');
  assert.deepEqual(writeView?.meta.map((m) => m.text), ['high', 'replaces 1']);
  assert.equal(writeView?.sections[0]?.kind, 'memory-notes');
  if (writeView?.sections[0]?.kind === 'memory-notes') {
    assert.equal(writeView.sections[0].notes[0]?.text, 'Prefer concise tool displays');
    assert.equal(writeView.sections[0].notes[0]?.projectId, 'project_a');
    assert.equal(writeView.sections[0].notes[0]?.importance, 'high');
    assert.match(writeView.sections[0].footer ?? '', /Replaces memory_old_1.*Evidence: conv_123/);
  }
  assert.equal(writeView?.copyText, 'Prefer concise tool displays');

  const searchOutput = JSON.stringify({
    revision: 42,
    text: '[Targeted memory search. Active facts only.]\n- memory_abc [high; project_a; 2026-11-28; by assistant] "Line one\\nwith \\"quotes\\"" [active]\n- memory_def [low; workspace; 2026-11-27; by agent Reviewer] "Workspace fact" [replaced]\n[3 older or larger notes not loaded; use assistant_memory_search.]',
    omitted: 3
  });
  const searchTool = buildTranscriptTool('mcp__patterm__assistant_memory_search', { input: { query: 'tool displays', history: true }, state: { status: 'completed' } }, searchOutput);
  const searchView = buildPattermToolView(searchTool);
  assert.equal(searchView?.title, 'Memory search');
  assert.equal(searchView?.target, 'tool displays');
  assert.deepEqual(searchView?.meta.map((m) => m.text), ['2 matches', 'with history']);
  const parsed = parseMemoryText(JSON.parse(searchOutput).text);
  assert.equal(parsed.notes.length, 2);
  assert.equal(parsed.notes[0]?.text, 'Line one\nwith "quotes"');
  assert.equal(parsed.notes[1]?.projectId, null);
  assert.equal(parsed.notes[1]?.status, 'replaced');
  assert.equal(parsed.omitted, 3);

  const readDelta = JSON.stringify({
    enabled: true,
    revision: 44,
    requiresRefresh: false,
    pressure: { overTargetApproxTokens: 120, candidates: [] },
    text: '[Memory changes 42 → 44. Retire every replaced/forgotten ID below.]\n- memory_new [medium; workspace; 2026-11-28; by assistant] "Fresh note"\n- memory_old: replaced by memory_new'
  });
  const readTool = buildTranscriptTool('mcpToolCall', { input: { server: 'patterm', tool: 'assistant_memory_read', arguments: { since_revision: 42 } }, state: 'completed' }, readDelta);
  const readView = buildPattermToolView(readTool);
  assert.equal(readView?.title, 'Memory read');
  assert.equal(readView?.target, 'Changes 42 → 44');
  assert.deepEqual(readView?.meta.map((m) => m.text), ['2 changes']);
  assert.equal(readView?.sections.some((section) => section.kind === 'notice' && section.tone === 'warning'), true);

  const sendView = buildPattermToolView(buildTranscriptTool('mcp__patterm__send_message', { input: { target_process_id: 'process_2', message: 'Check the diff\nThanks' }, state: { status: 'completed' } }, JSON.stringify({ ok: true, delivery: 'queued', detail: 'Held until turn ends' })));
  assert.equal(sendView?.title, 'Send message');
  assert.equal(sendView?.target, 'Check the diff');
  assert.deepEqual(sendView?.meta.map((m) => m.text), ['queued']);

  // get_process_output reads `content`, timer_list accepts bare arrays,
  // spawn_process shell-quotes argv, and truncated memory searches recover complete notes.
  const procOut = buildPattermToolView(buildTranscriptTool('mcp__patterm__get_process_output', { input: { process_id: 'process_1' }, state: 'completed' }, JSON.stringify({ content: '  warnings:\n    - port busy\n', mode: 'grid', content_bytes: 28, truncated: false })));
  assert.deepEqual(procOut?.sections, [{ kind: 'prose', text: '  warnings:\n    - port busy', mono: true }]);
  assert.equal(procOut?.copyText, '  warnings:\n    - port busy\n');

  const timersView = buildPattermToolView(buildTranscriptTool('mcp__patterm__timer_list', { input: {}, state: 'completed' }, JSON.stringify([{ timer_id: 'timer_1', kind: 'delay', status: 'pending', body: 'Check build' }])));
  assert.deepEqual(timersView?.meta.map((m) => m.text), ['1 timer']);
  assert.equal(timersView?.sections[0]?.kind, 'list');
  if (timersView?.sections[0]?.kind === 'list') {
    assert.equal(timersView.sections[0].items.length, 1);
    assert.equal(timersView.sections[0].items[0]?.title, 'Check build');
  }

  const spawnProc = buildPattermToolView(buildTranscriptTool('mcp__patterm__spawn_process', { input: { argv: ['bash', '-lc', 'echo ready'] }, state: 'completed' }, JSON.stringify({ process_id: 'process_1', kind: 'command' })));
  assert.equal(spawnProc?.command, "bash -lc 'echo ready'");
  const spawnShell = buildPattermToolView(buildTranscriptTool('mcp__patterm__spawn_process', { input: { argv: ['echo ready | cat'], shell: true }, state: 'completed' }, JSON.stringify({ process_id: 'process_1', kind: 'command' })));
  assert.equal(spawnShell?.command, 'echo ready | cat');

  const truncatedSearch = buildPattermToolView(buildTranscriptTool(
    'mcp_patterm_assistant_memory_search',
    { input: { query: 'test' }, state: 'completed' },
    '{"revision":42,"text":"[Targeted memory search. Active facts only.]\\n- memory_abc [high; project_a; 2026-11-28; by assistant] \\"Surviving note\\" [active]\\n- memory_cut [low; workspace; 2026-11-28; by assistant] \\"Truncated mid-line'
  ));
  assert.equal(truncatedSearch?.sections[0]?.kind, 'memory-notes');
  if (truncatedSearch?.sections[0]?.kind === 'memory-notes') {
    assert.equal(truncatedSearch.sections[0].notes.length, 1);
    assert.equal(truncatedSearch.sections[0].notes[0]?.text, 'Surviving note');
    assert.match(truncatedSearch.sections[0].footer ?? '', /truncated/i);
  }

  const truncatedFigure = buildPattermToolView(buildTranscriptTool(
    'mcp_patterm_call',
    { input: { tool: 'html_render', arguments: '{"title":"Card","html":"<p>cut' }, state: 'completed' },
    JSON.stringify({ ok: true, ref: '[patterm_figure:fig_1]' })
  ));
  assert.ok(truncatedFigure?.rawInput, 'truncated gateway figure keeps rawInput for fallback display');

  const thirdParty = buildTranscriptTool('mcp__github__search_code', { input: { query: 'test' }, state: { status: 'completed' } }, '{}');
  assert.equal(buildPattermToolView(thirdParty), null, 'third-party MCP tools keep generic rendering');
}

// Process IDs resolve in any project, the preferred one first.
assert.equal(findProcess(projects, 'process_2')?.projectId, 'project_b');
assert.equal(findProcess(projects, 'process_2', 'project_a')?.session?.id, 'session_docs');
assert.equal(findProcess(projects, 'process_3')?.process?.name, 'pnpm dev');
assert.equal(findProcess(projects, 'process_404'), null);

console.log('assistant focus smoke passed');
