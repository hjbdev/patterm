import assert from 'node:assert/strict';
import { test } from 'node:test';
import { groupTranscriptMessages } from '../dist/tests/resources/js/lib/integratedConversation.js';
import { archiveTranscript, toolCallKey } from '../dist/tests/resources/js/lib/historyTranscript.js';

// The history pane shows an imported conversation through the same adapter
// and grouping as a live chat.
function transcript(messages, showReasoning = false) {
  return archiveTranscript(messages, { projectPath: null, showReasoning, cache: new Map() });
}

function record(id, extra = {}) {
  return { id, seq: 1, role: 'assistant', kind: 'message', text: id, metadata: {},
    toolName: null, toolInputSummary: null, toolOutputSummary: null, toolStatus: null, redactionCount: 0, ...extra };
}

function tool(id, name = 'bash', extra = {}) {
  return record(id, { role: 'tool', kind: 'tool_call', text: '', toolName: name,
    toolInputSummary: '{"command":"git status"}', ...extra });
}

test('history and live chat use the same tool grouping; failed tools stay in the group', () => {
  const messages = transcript([tool('shell'), tool('read-a', 'read', { toolInputSummary: '{"path":"a.ts"}', toolStatus: 'completed' }),
    tool('read-b', 'grep', { toolInputSummary: '{"pattern":"foo"}', toolStatus: 'completed' }),
    tool('failed', 'read', { toolStatus: 'failed' }), tool('patch', 'apply_patch')]);
  const rows = groupTranscriptMessages(messages);
  assert.deepEqual(rows.map((row) => [row.kind, row.id]), [['tools', 'tools:shell']]);
  assert.deepEqual(rows[0].messages.map((message) => message.id), ['shell', 'read-a', 'read-b', 'failed', 'patch']);
  assert.equal(messages[3].tool.status, 'failed');
});

test('call results combine once with their call', () => {
  const call = tool('call', 'bash', { metadata: { callId: 'native' } });
  const result = tool('result', null, { kind: 'tool_result', toolInputSummary: null, toolOutputSummary: 'clean', metadata: { callId: 'native' } });
  const messages = transcript([call, result, tool('orphan', null, { kind: 'tool_result', toolInputSummary: null, toolOutputSummary: 'previous page' })]);
  assert.deepEqual(messages.map((message) => message.id), ['call', 'orphan']);
  assert.equal(messages[0].tool.output, 'clean');
  assert.equal(toolCallKey(result), toolCallKey(call));
});

test('archive metadata and native patch files survive the shared adapter', () => {
  const messages = transcript([
    record('approval', { role: 'user', text: '{"risk_level":"low","user_authorization":"once","outcome":"approved"}', redactionCount: 1,
      metadata: { fileReferences: ['/project/src/a.ts'] } }),
    tool('patch', 'apply_patch', { toolInputSummary: JSON.stringify({ patchText: '*** Begin Patch\n*** Update File: a.ts\n@@\n-old\n+new\n*** Add File: b.ts\n+hello\n*** End Patch' }) }),
    tool('git-patch', 'apply_patch', { toolInputSummary: 'diff --git a/c.ts b/c.ts\n--- a/c.ts\n+++ b/c.ts\n@@ -1 +1 @@\n-old\n+new' }),
    record('redacted', { text: '', redactionCount: 2 })
  ]);
  const [approval, patch] = messages;
  assert.equal(approval.approval.outcome, 'approved');
  assert.equal(approval.redactionCount, 1);
  assert.deepEqual(approval.fileReferences, ['/project/src/a.ts']);
  assert.deepEqual(patch.tool.files.map((file) => [file.name, file.additions, file.deletions]), [['a.ts', 1, 1], ['b.ts', 1, 0]]);
  assert.match(patch.tool.files[0].patch, /@@\n-old\n\+new/);
  assert.match(messages[2].tool.patch, /diff --git a\/c.ts b\/c.ts/);
  assert.equal(messages[3].redactionCount, 2);
});

test('reasoning, hidden or shown, stays inside a tool group', () => {
  const messages = [tool('a', 'read'), record('reasoning', { metadata: { type: 'reasoning' } }), tool('b', 'grep')];
  assert.deepEqual(groupTranscriptMessages(transcript(messages)).map((row) => row.kind), ['tools']);
  const rows = groupTranscriptMessages(transcript(messages, true));
  assert.deepEqual(rows.map((row) => row.kind), ['tools']);
  assert.deepEqual(rows[0].messages.map((message) => message.kind), ['tool', 'reasoning', 'tool'], 'the shown thought folds into the group in order');
});
