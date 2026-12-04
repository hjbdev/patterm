import assert from 'node:assert/strict';
import fs from 'node:fs';
import { test } from 'node:test';
import ts from 'typescript';
import { computed, nextTick, ref, watch } from 'vue';

// Runs the picker's real <script setup> with a controllable transport and
// timers, so paging, search, and stale replies are covered without a DOM.
const page = fs.readFileSync(new URL('../resources/js/Components/ResumeConversationDialog.vue', import.meta.url), 'utf8');
const source = page.match(/<script setup lang="ts">([\s\S]*?)<\/script>/)[1];
const parsed = ts.createSourceFile('dialog.ts', source, ts.ScriptTarget.Latest, true);
const executable = parsed.statements.filter((statement) => !ts.isImportDeclaration(statement)).map((statement) => statement.getFullText(parsed)).join('\n');
const { outputText } = ts.transpileModule(executable, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } });
const flush = async () => { await new Promise((resolve) => setImmediate(resolve)); await nextTick(); };

function mount({ initialQuery = '', onLaunched, currentEnded = false, typedApi = true } = {}) {
  const calls = [];
  const timers = [];
  const open = ref(false);
  const props = { projectId: 'project_a', processId: 'process_self', provider: 'claude', providerLabel: 'Claude', initialQuery, onLaunched, currentEnded };
  const bindings = {
    computed, nextTick, ref, watch, useId: () => 'list', onBeforeUnmount: () => {},
    defineProps: () => props,
    defineModel: () => open,
    setTimeout: (callback) => { timers.push(callback); return timers.length; },
    clearTimeout: () => {},
    relativeTime: () => 'now',
    window: { patterm: {
      call: (tool, args) => new Promise((resolve) => calls.push({ tool, args, resolve })),
      integratedCall: (tool, args) => new Promise((resolve) => calls.push({ tool, args, resolve, channel: 'integrated' }))
    } },
    document: { getElementById: () => null },
    typedApi: () => typedApi
  };
  // Cached reads go straight to the server here.
  bindings.topicCall = (_topic, tool, args) => bindings.window.patterm.call(tool, args);
  bindings.topicRead = (_topic, _key, read) => read();
  // This host's history arrives over the typed API, recorded as the tool it replaces.
  bindings.historyApi = {
    list: (projectId, input) => bindings.window.patterm.call('history_list', { project_id: projectId, ...input }),
    search: (projectId, input) => bindings.window.patterm.call('history_search', { project_id: projectId, ...input }),
    resume: (input) => new Promise((resolve) => calls.push({ tool: 'history_resume', args: input, resolve, channel: 'typed' }))
  };
  // The current conversation's native identity and its restart are the
  // desktop conversation helpers; record them as the tools they call.
  bindings.readConversation = (processId, options = {}) => bindings.window.patterm.call('integrated_get', {
    process_id: processId,
    ...(options.transcriptOnly ? { transcript_only: true } : {})
  });
  bindings.agentWrite = (operation, args) => operation === 'restart'
    ? bindings.window.patterm.integratedCall('integrated_restart', args)
    : Promise.reject(new Error(`unsupported agent write: ${operation}`));
  bindings.useWorkbench = () => ({ lifecycleRevision: ref(0) });
  const setup = new Function(...Object.keys(bindings), `${outputText}\nreturn { query, results, visible, hasMore, loading, reload, loadMore, onScroll, searching, resume };`);
  const dialog = setup(...Object.values(bindings));
  const runTimers = async () => { await flush(); while (timers.length) timers.shift()(); await flush(); };
  return { dialog, calls, open, runTimers, props };
}

const conversation = (id, extra = {}) => ({ id, provider: 'claude', processId: null, messageCount: 2, title: id, ...extra });

test('without a query the picker pages through recent conversations', async () => {
  const { dialog, calls, open } = mount();
  open.value = true;
  await flush();
  const first = calls.at(-1);
  assert.equal(first.tool, 'history_list');
  assert.deepEqual(first.args, { project_id: 'project_a', provider: 'claude', resumable: true, limit: 50, offset: 0 });
  first.resolve({ conversations: [...Array.from({ length: 49 }, (_, index) => conversation(`c${index}`)), conversation('own', { processId: 'process_self' })] });
  await flush();
  assert.equal(dialog.visible.value.length, 49, 'the current session is not offered');
  assert.equal(dialog.hasMore.value, true);
  dialog.onScroll({ target: { scrollTop: 900, clientHeight: 350, scrollHeight: 1300 } });
  await flush();
  const second = calls.at(-1);
  assert.equal(second.args.offset, 50, 'the next page continues after every loaded row');
  second.resolve({ conversations: [conversation('c48'), conversation('late')] });
  await flush();
  assert.equal(dialog.results.value.length, 51, 'a row already loaded is not repeated');
  assert.equal(dialog.hasMore.value, false);
});

test('a query searches the whole history and a stale reply cannot win', async () => {
  const { dialog, calls, open, runTimers } = mount({ initialQuery: 'webgpu' });
  open.value = true;
  await runTimers();
  const firstSearch = calls.at(-1);
  assert.equal(firstSearch.tool, 'history_search');
  assert.deepEqual(firstSearch.args, { query: 'webgpu', project_id: 'project_a', provider: 'claude', resumable: true, limit: 30 });
  dialog.query.value = 'webgpu renderer';
  await runTimers();
  const secondSearch = calls.at(-1);
  secondSearch.resolve({ conversations: [conversation('renderer', { match: { messageId: 'm1', preview: 'the \u0002webgpu\u0003 renderer' } })] });
  await flush();
  firstSearch.resolve({ conversations: [conversation('stale')] });
  await flush();
  assert.deepEqual(dialog.results.value.map((row) => row.id), ['renderer'], 'the older search reply is dropped');
  const listCalls = calls.filter((call) => call.tool === 'history_list').length;
  dialog.onScroll({ target: { scrollTop: 900, clientHeight: 350, scrollHeight: 1300 } });
  await flush();
  assert.equal(calls.filter((call) => call.tool === 'history_list').length, listCalls, 'search results do not page the recent list');
});

test('a resume that replaces the tab still opens the new session', async () => {
  // The backend closes the replaced tab before it answers, which unmounts the
  // dialog; the launch callback must not depend on it staying mounted.
  const launched = [];
  const { dialog, calls, open } = mount({ onLaunched: (sessionId) => launched.push(sessionId) });
  open.value = true;
  await flush();
  calls.at(-1).resolve({ conversations: [conversation('older')] });
  await flush();
  const resuming = dialog.resume(dialog.visible.value[0]);
  const request = calls.at(-1);
  assert.equal(request.tool, 'history_resume');
  assert.equal(request.channel, 'typed', 'the Rust page uses the typed route');
  assert.equal(request.args.replace_process_id, 'process_self');
  request.resolve({ session_id: 'session_new' });
  await resuming;
  assert.equal(open.value, false);
  assert.deepEqual(launched, ['session_new']);
});


for (const linkedProcess of ['process_self', 'later_closed_process', null]) {
  test(`dead-parent recovery uses native identity with history linked to ${linkedProcess}`, async () => {
    const launched = [];
    const { dialog, calls, open } = mount({ currentEnded: true, onLaunched: id => launched.push(id) });
    open.value = true;
    await flush();
    calls.at(-1).resolve({ conversations: [conversation('own', { processId: linkedProcess, providerConversationId: 'native_current' })] });
    await flush();
    assert.equal(dialog.visible.value.length, 1, 'the dead current conversation is offered for recovery');
    const resuming = dialog.resume(dialog.visible.value[0]);
    const identity = calls.at(-1);
    assert.equal(identity.tool, 'integrated_get');
    assert.deepEqual(identity.args, { process_id: 'process_self', transcript_only: true });
    identity.resolve({ provider: 'claude', resume_id: 'native_current' });
    await flush();
    const request = calls.at(-1);
    assert.equal(request.channel, 'integrated', 'recovery uses the browser ownership guard');
    assert.equal(request.tool, 'integrated_restart', 'recovery transfers the existing family regardless of mutable history linkage');
    assert.deepEqual(request.args, { process_id: 'process_self', project_id: 'project_a' });
    request.resolve({ session_id: 'recovered_parent' });
    await resuming;
    assert.deepEqual(launched, ['recovered_parent']);
    assert.equal(open.value, false);
  });
}

test('a different saved conversation uses ordinary history resume from a dead parent', async () => {
  // A TypeScript-served page has no typed API marker, so resume keeps the
  // RPC tool call.
  const { dialog, calls } = mount({ currentEnded: true, typedApi: false });
  const resuming = dialog.resume(conversation('other', { providerConversationId: 'native_other' }));
  calls.at(-1).resolve({ provider: 'claude', resume_id: 'native_current' });
  await flush();
  const request = calls.at(-1);
  assert.equal(request.tool, 'history_resume');
  assert.equal(request.channel, undefined, 'a TypeScript page keeps the RPC transport');
  request.resolve({ session_id: 'other_root' });
  await resuming;
});


test('switching agents during the identity read cannot restart the new agent', async () => {
  const { dialog, calls, props } = mount({ currentEnded: true });
  const resuming = dialog.resume(conversation('own', { providerConversationId: 'native_current' }));
  props.processId = 'different_agent';
  props.projectId = 'different_project';
  calls.at(-1).resolve({ provider: 'claude', resume_id: 'native_current' });
  await flush();
  const request = calls.at(-1);
  assert.deepEqual(request.args, { process_id: 'process_self', project_id: 'project_a' });
  request.resolve({ session_id: 'recovered_parent' });
  await resuming;
});
