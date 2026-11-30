import assert from 'node:assert/strict';
import fs from 'node:fs';
import { test } from 'node:test';
import ts from 'typescript';
import { computed, nextTick, ref, shallowRef, watch as vueWatch, isRef } from 'vue';
import { groupTranscriptMessages } from '../dist/tests/resources/js/lib/integratedConversation.js';
import { CONVERSATION_HOST, hostOfProcessId } from '../dist/tests/resources/js/lib/agentMentions.js';
import { archiveTranscript, isReasoningMessage, toolCallKey } from '../dist/tests/resources/js/lib/historyTranscript.js';

const page = fs.readFileSync(new URL('../resources/js/Components/ConversationHistoryView.vue', import.meta.url), 'utf8');
const source = page.match(/<script setup lang="ts">([\s\S]*?)<\/script>/)?.[1];
assert.ok(source);
const parsed = ts.createSourceFile('history.ts', source, ts.ScriptTarget.Latest, true);
const executable = parsed.statements.filter((statement) => !ts.isImportDeclaration(statement))
  .map((statement) => statement.getFullText(parsed)).join('\n');
const { outputText } = ts.transpileModule(executable, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS }
});
const setup = new Function(
  'computed', 'nextTick', 'provide', 'ref', 'shallowRef', 'watch', 'onBeforeUnmount', 'defineProps', 'defineEmits',
  'useVirtualizer', 'window', 'archiveTranscript', 'isReasoningMessage', 'toolCallKey', 'toast', 'CONVERSATION_HOST', 'hostOfProcessId', 'topicCall', 'topicChanged', 'useTopicRefresh', 'topicGeneration', 'trimQueries',
  `${outputText}\nreturn { conversations, messages, selectedId, messageTranscriptRef, selectConversation, loadOlderMessages, positioningInitialMessages, transcriptMessages, focusedMessageId, scrollToMessage, showReasoning, canResume, resumeTitle, resumeSelected, loadNextConversations, refreshConversations };`
);

function mount(watchPagination = false, props = {}, realWatch = false) {
  const pending = [];
  // The history topic's generation, bumped by announcements.
  const generation = { value: 0 };
  const emitted = [];
  const toasts = [];
  const provided = new Map();
  const history = setup(
    computed, nextTick, (key, value) => provided.set(key, value), ref, shallowRef,
    (source, callback, options) => {
      if (realWatch) vueWatch(source, callback, options);
      else if (watchPagination && (isRef(source) || Array.isArray(source))) vueWatch(source, callback);
    },
    () => {}, () => props, () => (...event) => emitted.push(event),
    () => ref({ getVirtualItems: () => [], getTotalSize: () => 1000, scrollToIndex: () => {}, scrollToOffset: () => {} }),
    { patterm: { call: (name, args) => new Promise((resolve) => pending.push({ name, args, resolve })) } },
    archiveTranscript, isReasoningMessage, toolCallKey, { error: (title, options) => toasts.push([title, options?.description]) },
    CONVERSATION_HOST, hostOfProcessId,
    // Cached reads go straight to the server here.
    (_topic, name, args) => new Promise((resolve) => pending.push({ name, args, resolve })), () => {}, () => {}, () => generation.value, () => {}
  );
  const scrolling = { bottom: 0, message: null };
  history.messageTranscriptRef.value = {
    scrollToBottom: () => { scrolling.bottom++; },
    scrollToMessage: (id) => { scrolling.message = id; }
  };
  history.conversations.value = ['a', 'b'].map((id) => ({ id, messageCount: 200 }));
  return { history, pending, scrolling, emitted, toasts, generation, provided };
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
  const { history } = mount();
  history.messages.value = [tool('shell'), tool('read-a', 'read', { toolInputSummary: '{"path":"a.ts"}', toolStatus: 'completed' }),
    tool('read-b', 'grep', { toolInputSummary: '{"pattern":"foo"}', toolStatus: 'completed' }),
    tool('failed', 'read', { toolStatus: 'failed' }), tool('patch', 'apply_patch')];
  const rows = groupTranscriptMessages(history.transcriptMessages.value);
  assert.deepEqual(rows.map((row) => [row.kind, row.id]), [
    ['tools', 'tools:shell']
  ]);
  assert.deepEqual(rows[0].messages.map((message) => message.id), ['shell', 'read-a', 'read-b', 'failed', 'patch']);
  assert.equal(history.transcriptMessages.value[3].tool.status, 'failed');
});

test('call results combine once and a result deep link opens its call', async () => {
  const { history, scrolling } = mount();
  history.messages.value = [tool('call', 'bash', { metadata: { callId: 'native' } }),
    tool('result', null, { kind: 'tool_result', toolInputSummary: null, toolOutputSummary: 'clean', metadata: { callId: 'native' } }),
    tool('orphan', null, { kind: 'tool_result', toolInputSummary: null, toolOutputSummary: 'previous page' })];
  assert.deepEqual(history.transcriptMessages.value.map((message) => message.id), ['call', 'orphan']);
  assert.equal(history.transcriptMessages.value[0].tool.output, 'clean');
  await history.scrollToMessage('result');
  assert.equal(history.focusedMessageId.value, 'call');
  assert.equal(scrolling.message, 'call');
});

test('archive metadata and native patch files survive the shared adapter', () => {
  const { history } = mount();
  history.messages.value = [
    record('approval', { role: 'user', text: '{"risk_level":"low","user_authorization":"once","outcome":"approved"}', redactionCount: 1,
      metadata: { fileReferences: ['/project/src/a.ts'] } }),
    tool('patch', 'apply_patch', { toolInputSummary: JSON.stringify({ patchText: '*** Begin Patch\n*** Update File: a.ts\n@@\n-old\n+new\n*** Add File: b.ts\n+hello\n*** End Patch' }) }),
    tool('git-patch', 'apply_patch', { toolInputSummary: 'diff --git a/c.ts b/c.ts\n--- a/c.ts\n+++ b/c.ts\n@@ -1 +1 @@\n-old\n+new' }),
    record('redacted', { text: '', redactionCount: 2 })
  ];
  const [approval, patch] = history.transcriptMessages.value;
  assert.equal(approval.approval.outcome, 'approved');
  assert.equal(approval.redactionCount, 1);
  assert.deepEqual(approval.fileReferences, ['/project/src/a.ts']);
  assert.deepEqual(patch.tool.files.map((file) => [file.name, file.additions, file.deletions]), [['a.ts', 1, 1], ['b.ts', 1, 0]]);
  assert.match(patch.tool.files[0].patch, /@@\n-old\n\+new/);
  assert.match(history.transcriptMessages.value[2].tool.patch, /diff --git a\/c.ts b\/c.ts/);
  assert.equal(history.transcriptMessages.value[3].redactionCount, 2);
});

test('reasoning, hidden or shown, stays inside a tool group', () => {
  const { history } = mount();
  history.messages.value = [tool('a', 'read'), record('reasoning', { metadata: { type: 'reasoning' } }), tool('b', 'grep')];
  assert.deepEqual(groupTranscriptMessages(history.transcriptMessages.value).map((row) => row.kind), ['tools']);
  history.showReasoning.value = true;
  const rows = groupTranscriptMessages(history.transcriptMessages.value);
  assert.deepEqual(rows.map((row) => row.kind), ['tools']);
  assert.deepEqual(rows[0].messages.map((message) => message.kind), ['tool', 'reasoning', 'tool'], 'the shown thought folds into the group in order');
});

test('selection, paging, and stale replies remain scoped to the selected conversation', async () => {
  const { history, pending, scrolling } = mount();
  const first = history.selectConversation('a');
  assert.equal(pending[0].args.offset, 100);
  const second = history.selectConversation('b');
  pending[1].resolve({ offset: 100, messages: [record('b')] });
  await second;
  pending[0].resolve({ offset: 100, messages: [record('a')] });
  await first;
  assert.equal(history.selectedId.value, 'b');
  assert.deepEqual(history.messages.value.map((message) => message.id), ['b']);
  assert.equal(scrolling.bottom, 1);

  const older = history.loadOlderMessages();
  assert.equal(pending[2].args.offset, 0);
  pending[2].resolve({ offset: 0, messages: [record('old-b', { seq: 0 })] });
  await older;
  assert.deepEqual(history.messages.value.map((message) => message.id), ['old-b', 'b']);
});

test('a page read before an import never undoes a newer refreshed row', async () => {
  const { history, pending, generation } = mount();
  const row = (messageCount, importedAt) => ({ id: 'c', provider: 'claude', messageCount, updatedAt: '2026-10-01T00:00:00.000Z', importedAt });
  const page = history.loadNextConversations();
  const pageCalls = pending.splice(0);
  generation.value += 1;
  const refresh = history.refreshConversations();
  const refreshCalls = pending.splice(0);
  assert.equal(pageCalls.length, 4);
  assert.equal(refreshCalls.length, 4);
  // The refresh, read after the import, lands first; the older page lands last
  // with the same provider timestamp.
  refreshCalls.forEach((call, index) => call.resolve({ conversations: index === 0 ? [row(2, '2026-10-02T00:00:00.000Z')] : [] }));
  await refresh;
  pageCalls.forEach((call, index) => call.resolve({ conversations: index === 0 ? [row(1, '2026-10-01T12:00:00.000Z')] : [] }));
  await page;
  assert.equal(history.conversations.value.find((conversation) => conversation.id === 'c').messageCount, 2);
});

test('mounting loads the first page of every provider', async () => {
  const { pending } = mount(false, { projectId: 'p' }, true);
  await nextTick();
  assert.deepEqual(pending.map((call) => [call.name, call.args.provider, call.args.offset]), [
    ['history_list', 'claude', 0], ['history_list', 'codex', 0], ['history_list', 'opencode', 0], ['history_list', 'agy', 0]
  ]);
});

test('an earlier refresh landing last never undoes a later one, uncached or not', async () => {
  const { history, pending } = mount();
  const row = (messageCount) => ({ id: 'r', provider: 'claude', messageCount, updatedAt: '2026-10-01T00:00:00.000Z', importedAt: '2026-10-01T00:00:00.000Z' });
  const earlier = history.refreshConversations();
  const earlierCalls = pending.splice(0);
  const later = history.refreshConversations();
  const laterCalls = pending.splice(0);
  laterCalls.forEach((call, index) => call.resolve({ conversations: index === 0 ? [row(2)] : [] }));
  await later;
  earlierCalls.forEach((call, index) => call.resolve({ conversations: index === 0 ? [row(1)] : [] }));
  await earlier;
  assert.equal(history.conversations.value.find((conversation) => conversation.id === 'r').messageCount, 2);
});

test('a hidden-reasoning-only page loads an older visible page', async () => {
  const { history, pending } = mount(true);
  const selection = history.selectConversation('a');
  pending.shift().resolve({ offset: 100, messages: [record('hidden', { metadata: { type: 'reasoning' } })] });
  await selection;
  await nextTick();
  assert.equal(pending.length, 1);
  pending.shift().resolve({ offset: 0, messages: [record('prompt', { role: 'user', text: 'Original prompt' })] });
  await nextTick();
  assert.equal(history.transcriptMessages.value[0].text, 'Original prompt');
});

test('Resume starts the selected conversation and opens its agent', async () => {
  const { history, pending, emitted, toasts } = mount(false, { projectId: 'project_a' });
  history.conversations.value = [
    { id: 'a', provider: 'claude', providerConversationId: 'native-a', projectId: 'project_a', messageCount: 2 },
    { id: 'b', provider: 'codex', providerConversationId: null, projectId: 'project_a', messageCount: 2 },
    { id: 'c', provider: 'codex', providerConversationId: 'native-c', projectId: 'project_other', messageCount: 2 }
  ];
  history.selectedId.value = 'b';
  assert.equal(history.canResume.value, false);
  assert.match(history.resumeTitle.value, /no native ID/);
  history.selectedId.value = 'c';
  assert.equal(history.canResume.value, false, 'a conversation from another project is not resumed here');
  history.selectedId.value = 'a';
  assert.equal(history.canResume.value, true);
  const resumed = history.resumeSelected();
  const call = pending.at(-1);
  assert.equal(call.name, 'history_resume');
  assert.deepEqual(call.args, { conversation_id: 'a', project_id: 'project_a' }, 'the agent opens in the saved or default interface');
  call.resolve({ session_id: 'session_new' });
  await resumed;
  assert.deepEqual(emitted, [['launched', 'session_new']]);
  assert.deepEqual(toasts, []);
});

test('ConversationHistoryView provides CONVERSATION_HOST for paired-host transcripts', () => {
  const { history, provided } = mount();
  const host = provided.get(CONVERSATION_HOST);
  assert.ok(isRef(host));
  assert.equal(host.value, null);
  history.selectedId.value = 'conv-local';
  assert.equal(host.value, null);
  history.selectedId.value = 'workstation:conv-remote';
  assert.equal(host.value, 'workstation');
});
