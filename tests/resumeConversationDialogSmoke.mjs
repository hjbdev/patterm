import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { test } from 'node:test';
import { build } from 'esbuild';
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

// The real API client, to check which transport each migrated read or write
// picks. A TypeScript server has no typed route, so these URLs answer 404.
const apiOutput = path.resolve('dist/tests/history-api-transport-fixture.cjs');
await build({ entryPoints: ['resources/js/api/client.ts'], outfile: apiOutput, bundle: true, platform: 'node', format: 'cjs', logLevel: 'error' });
const api = createRequire(import.meta.url)(apiOutput);
const projectOutput = path.resolve('dist/tests/history-project-fixture.cjs');
await build({
  stdin: { contents: "export { historyRead, historyReadProjectId, historyReplaceProcessId } from './resources/js/lib/historyProject';", resolveDir: process.cwd() },
  outfile: projectOutput, bundle: true, platform: 'node', format: 'cjs', logLevel: 'error'
});
const { historyRead, historyReadProjectId, historyReplaceProcessId } = createRequire(import.meta.url)(projectOutput);
const mediaOutput = path.resolve('dist/tests/history-media-fixture.cjs');
await build({
  stdin: { contents: "export { mediaGallery } from './resources/js/lib/media';", resolveDir: process.cwd() },
  outfile: mediaOutput, bundle: true, platform: 'node', format: 'cjs', logLevel: 'error'
});
const { mediaGallery } = createRequire(import.meta.url)(mediaOutput);
const paletteOutput = path.resolve('dist/tests/history-palette-fixture.cjs');
await build({
  entryPoints: ['resources/js/lib/paletteSources.ts'],
  outfile: paletteOutput, bundle: true, platform: 'node', format: 'cjs', loader: { '.svg': 'text' }, logLevel: 'error'
});
const { conversationRows } = createRequire(import.meta.url)(paletteOutput);
test.after(() => { for (const output of [apiOutput, projectOutput, mediaOutput, paletteOutput]) fs.unlinkSync(output); });

function mount({ initialQuery = '', onLaunched, currentEnded = false, typedApi = true, projectId = 'project_a', processId = 'process_self' } = {}) {
  const calls = [];
  const timers = [];
  const open = ref(false);
  const props = { projectId, processId, provider: 'claude', providerLabel: 'Claude', initialQuery, onLaunched, currentEnded };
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
  // The real client picks one transport by backend marker. A TypeScript page
  // has no typed route, so its typed URLs are a 404 and the tool call runs.
  const history = (tool, args) => typedApi
    ? new Promise((resolve) => calls.push({ tool, args, resolve, channel: 'typed' }))
    : bindings.window.patterm.call(tool, args);
  bindings.historyApi = {
    list: (projectId, input) => history('history_list', { project_id: projectId, ...input }),
    search: (projectId, input) => history('history_search', { project_id: projectId, ...input }),
    resume: (input) => history('history_resume', input)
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
  bindings.useWorkbench = () => ({
    lifecycleRevision: ref(0),
    projects: ref([{ project: { id: 'project_a', name: 'Project', path: '/project', remotes: [
      { host: 'workstation', projectId: 'workstation:project_remote' },
      { host: 'server', projectId: 'server:project_remote' }
    ] } }])
  });
  const setup = new Function(...Object.keys(bindings), `${outputText}\nreturn { query, results, visible, hasMore, loading, reload, loadMore, onScroll, searching, resume };`);
  const dialog = setup(...Object.values(bindings));
  const runTimers = async () => { await flush(); while (timers.length) timers.shift()(); await flush(); };
  return { dialog, calls, open, runTimers, props };
}

const conversation = (id, extra = {}) => ({ id, provider: 'claude', processId: null, messageCount: 2, title: id, ...extra });

test('the API client keeps one transport per backend and never replays', async () => {
  const original = { window: globalThis.window, fetch: globalThis.fetch };
  const calls = [];
  const urls = [];
  try {
    globalThis.window = { patterm: {
      typedApi: false,
      call: async (tool, args) => { calls.push({ tool, args }); return { session_id: 's', accepted: true }; }
    } };
    globalThis.fetch = async (url) => {
      // The TypeScript server has no typed route: every one of these is a 404.
      urls.push(String(url));
      return { ok: false, status: 404, json: async () => ({ message: 'Not found' }) };
    };
    const sha = 'a'.repeat(64);
    await api.historyApi.list('project_a', { limit: 1 });
    await api.historyApi.families('project_a');
    await api.historyApi.search('project_a', { query: 'x' });
    await api.historyApi.conversation('conversation_1');
    await api.historyApi.media('project_a');
    await api.historyApi.mediaData('project_a', sha);
    await api.historyApi.resume({ conversation_id: 'conversation_1', project_id: 'project_a' });
    await api.usageApi.summary(7);
    await api.usageApi.plans();
    await api.usageApi.updatePlans({ currency: 'USD' });
    await api.telemetryApi.settings();
    await api.telemetryApi.update({ enabled: true });
    await api.telemetryApi.record({});
    await api.telemetryApi.feedback({ sentiment: 'like', note: 'x' });
    assert.deepEqual(urls, [], 'a TypeScript page must not touch typed URLs');
    assert.deepEqual(calls.map((call) => call.tool), [
      'history_list', 'history_families', 'history_search', 'history_get', 'media_list', 'media_get', 'history_resume',
      'usage_summary', 'settings_usage_plans_get', 'settings_usage_plans_update',
      'settings_telemetry_get', 'settings_telemetry_update', 'telemetry_record', 'telemetry_feedback'
    ], 'the legacy tools keep working');

    calls.length = 0;
    urls.length = 0;
    globalThis.window.patterm.typedApi = true;
    globalThis.fetch = async (url) => {
      urls.push(String(url));
      return { ok: true, status: 200, json: async () => ({}) };
    };
    await api.historyApi.list('project_a', { limit: 1 });
    await api.historyApi.families('project_a');
    await api.historyApi.search('project_a', { query: 'x' });
    await api.historyApi.conversation('conversation_1');
    await api.historyApi.media('project_a');
    await api.historyApi.mediaData('project_a', sha);
    await api.historyApi.resume({ conversation_id: 'conversation_1', project_id: 'project_a' });
    await api.usageApi.summary(7);
    await api.usageApi.plans();
    await api.usageApi.updatePlans({ currency: 'USD' });
    await api.telemetryApi.settings();
    await api.telemetryApi.update({ enabled: true });
    await api.telemetryApi.record({});
    await api.telemetryApi.feedback({ sentiment: 'like', note: 'x' });
    assert.deepEqual(calls, [], 'a Rust page must not use the RPC tool path');
    assert.equal(urls.length, 14);
    assert.ok(urls.some((url) => url.startsWith('/api/projects/project_a/history?')));
    assert.ok(urls.some((url) => url.startsWith('/api/projects/project_a/history/families')));
    assert.ok(urls.some((url) => url.startsWith('/api/projects/project_a/history/search?')));
    assert.ok(urls.some((url) => url.startsWith('/api/history/conversations/conversation_1')));
    assert.ok(urls.some((url) => url.startsWith('/api/projects/project_a/media')));
    assert.ok(urls.includes('/api/history/resume'));
    assert.ok(urls.some((url) => url.startsWith('/api/usage?')));
    assert.ok(urls.includes('/api/settings/usage-plans'));
    assert.ok(urls.includes('/api/settings/telemetry'));
    assert.ok(urls.includes('/api/telemetry/record'));
    assert.ok(urls.includes('/api/telemetry/feedback'));
  } finally {
    globalThis.window = original.window;
    globalThis.fetch = original.fetch;
  }
});

test('a history page names a linked peer only from an explicit host', () => {
  const projects = [{ project: { id: 'project_local', remotes: [
    { host: 'workstation', projectId: 'workstation:project_remote' },
    { host: 'server', projectId: 'server:project_other' }
  ] } }];
  assert.equal(historyReadProjectId(projects, 'workstation:project_direct', 'server'), 'workstation:project_direct');
  assert.equal(historyReadProjectId(projects, 'project_local', null), 'project_local');
  assert.equal(historyReadProjectId(projects, 'project_local', 'workstation'), 'workstation:project_remote');
  assert.equal(historyReadProjectId(projects, 'project_local', 'server'), 'server:project_other');
  assert.equal(historyReadProjectId(projects, 'project_local', 'other'), null);
});

test('a palette names only an explicit peer for a history read', () => {
  const projects = [{ project: { id: 'project_local', remotes: [
    { host: 'workstation', projectId: 'workstation:project_remote' },
    { host: 'server', projectId: 'server:project_other' }
  ] } }];
  assert.deepEqual(historyRead(projects, 'project_local', null, null), { projectId: 'project_local', readProjectId: 'project_local', host: null }, 'a local page with links stays local');
  assert.deepEqual(historyRead(projects, 'project_local', 'workstation', null), { projectId: 'project_local', readProjectId: 'workstation:project_remote', host: 'workstation' }, 'the page host selects its linked project');
  assert.deepEqual(historyRead(projects, 'project_local', null, 'server:process_1'), { projectId: 'project_local', readProjectId: 'server:project_other', host: 'server' }, 'the routed tab names its host');
  assert.deepEqual(historyRead(projects, 'workstation:project_direct', 'server', 'server:process_1'), { projectId: 'workstation:project_direct', readProjectId: 'workstation:project_direct', host: 'workstation' }, 'a directly qualified project keeps its own host');
  assert.deepEqual(historyRead(projects, 'project_local', 'missing', null), { projectId: 'project_local', readProjectId: null, host: 'missing' }, 'an unlinked explicit host reads nothing rather than guessing');
});

test('a palette resume never replaces a tab on another host', () => {
  assert.equal(historyReplaceProcessId('project_local', 'process_1'), 'process_1', 'a local tab is replaceable');
  assert.equal(historyReplaceProcessId('workstation:project_remote', 'workstation:process_1'), 'workstation:process_1', 'the same host keeps its replacement');
  assert.equal(historyReplaceProcessId('workstation:project_remote', 'process_1'), null, 'a local tab never replaces a remote read');
  assert.equal(historyReplaceProcessId('project_local', 'workstation:process_1'), null, 'a remote tab never replaces a local read');
  assert.equal(historyReplaceProcessId('workstation:project_remote', 'server:process_1'), null, 'another host is never replaced');
});

test('palette conversation rows carry the read project and its host', () => {
  const now = Date.parse('2026-12-04T12:00:00Z');
  const conversation = (id, projectId) => ({ id, provider: 'claude', projectId, providerConversationId: 'native', title: 'Conversation', messageCount: 2, updatedAt: '2026-12-04T11:55:00Z', importedAt: '2026-12-04T11:00:00Z' });
  const [remote] = conversationRows([conversation('workstation:conversation_1', 'project_local')], now, { projectId: 'project_local', readProjectId: 'workstation:project_remote' });
  assert.deepEqual(remote.params, { project_id: 'workstation:project_remote', navigation_project_id: 'project_local', read_context_key: 'project_local\0workstation:project_remote' }, 'resume names the host project and its navigation context');
  assert.deepEqual(remote.actions[0].params, remote.params, 'the action carries it too');
  assert.deepEqual(remote.actions[1].result.target, { project_id: 'project_local', tab: 'history', terminal_process_id: null, conversation_id: 'workstation:conversation_1', host: 'workstation' }, 'opening history keeps the local project and explicit host');
  assert.equal(remote.actions[1].result.read_context_key, 'project_local\0workstation:project_remote', 'opening history carries its read context');
  const [local] = conversationRows([conversation('conversation_1', 'project_local')], now, { projectId: 'project_local', readProjectId: 'project_local' });
  assert.deepEqual(local.params, { project_id: 'project_local', navigation_project_id: 'project_local', read_context_key: 'project_local\0project_local' });
  assert.equal(local.actions[1].result.read_context_key, 'project_local\0project_local', 'a local open is bound too');
  assert.equal(local.actions[1].result.target.host, undefined, 'a local row names no host');
});

test('media gallery scopes a raw legacy conversation from the qualified read', () => {
  const raw = { conversationId: 'conversation_1', messageId: 'message_1', sha256: 'b'.repeat(64), name: 'shot.png', conversationTitle: 'Remote title' };
  const remote = mediaGallery([raw], 'project_local', 'workstation', 'workstation:project_remote');
  assert.equal(remote[0].to.params.projectId, 'project_local', 'the local navigation project stays');
  assert.equal(remote[0].to.query.conversation, 'workstation:conversation_1', 'the read host scopes a raw legacy ID');
  assert.equal(remote[0].to.query.message, 'message_1', 'a message anchor stays conversation-local');
  assert.equal(remote[0].to.query.host, 'workstation', 'the explicit navigation host stays');
  assert.equal(remote[0].name, 'shot.png');
  const prequalified = mediaGallery([{ ...raw, conversationId: 'workstation:conversation_1' }], 'project_local', 'workstation', 'workstation:project_remote');
  assert.equal(prequalified[0].to.query.conversation, 'workstation:conversation_1', 'a prequalified conversation is preserved');
  const local = mediaGallery([raw], 'project_local', null, 'project_local');
  assert.equal(local[0].to.query.conversation, 'conversation_1', 'a local read stays local');
  assert.equal(local[0].to.query.host, undefined);
});

test('history page reads choose typed or host tools by backend', async () => {
  const original = { window: globalThis.window, fetch: globalThis.fetch };
  const calls = [];
  const urls = [];
  const sha = 'a'.repeat(64);
  try {
    globalThis.window = { patterm: {
      typedApi: false,
      call: async (tool, args) => { calls.push({ tool, args }); return { conversations: [], conversation: null, messages: [], items: [] }; }
    } };
    globalThis.fetch = async (url) => { urls.push(String(url)); return { ok: false, status: 404, json: async () => ({ message: 'Not found' }) }; };
    await api.historyApi.families('workstation:project_a', { limit: 1 });
    await api.historyApi.conversation('workstation:conversation_1', { anchor_message_id: 'message_1' });
    await api.historyApi.media('workstation:project_a', { limit: 1 });
    await api.historyApi.mediaData('workstation:project_a', sha);
    await api.historyApi.resume({ conversation_id: 'workstation:conversation_1', project_id: 'workstation:project_a' });
    assert.deepEqual(calls.map((call) => call.tool), ['history_families', 'history_get', 'media_list', 'media_get', 'history_resume']);
    assert.deepEqual(urls, [], 'a TypeScript page must not touch typed page reads');
    calls.length = 0;
    urls.length = 0;
    globalThis.window.patterm.typedApi = true;
    globalThis.fetch = async (url) => { urls.push(String(url)); return { ok: true, status: 200, json: async () => ({}) }; };
    await api.historyApi.families('workstation:project_a', { limit: 1 });
    await api.historyApi.conversation('workstation:conversation_1', { anchor_message_id: 'message_1' });
    await api.historyApi.media('workstation:project_a', { limit: 1 });
    await api.historyApi.mediaData('workstation:project_a', sha);
    await api.historyApi.resume({ conversation_id: 'workstation:conversation_1', project_id: 'workstation:project_a' });
    assert.deepEqual(calls, [], 'a Rust page must not use the host tools');
    assert.equal(urls.length, 5);
    assert.ok(urls.some((url) => url.includes('/api/projects/workstation%3Aproject_a/history/families')));
    assert.ok(urls.some((url) => url.includes('/api/history/conversations/workstation%3Aconversation_1')));
    assert.ok(urls.some((url) => url.includes('/api/projects/workstation%3Aproject_a/media?')));
    assert.ok(urls.some((url) => url.includes(`/api/projects/workstation%3Aproject_a/media/${sha}`)));
    assert.ok(urls.includes('/api/history/resume'));
  } finally {
    globalThis.window = original.window;
    globalThis.fetch = original.fetch;
  }
});

test('without a query the picker pages through recent conversations', async () => {
  const { dialog, calls, open } = mount();
  open.value = true;
  await flush();
  const first = calls.at(-1);
  assert.equal(first.tool, 'history_list');
  assert.equal(first.channel, 'typed', 'the Rust page uses the typed route');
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
  assert.equal(secondSearch.channel, 'typed', 'search uses the typed route');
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

test('a TypeScript-backed picker uses the legacy reads and resume', async () => {
  const { dialog, calls, open, runTimers } = mount({ typedApi: false });
  open.value = true;
  await flush();
  const list = calls.at(-1);
  assert.equal(list.tool, 'history_list');
  assert.equal(list.channel, undefined, 'a TypeScript page has no typed route');
  list.resolve({ conversations: [conversation('older')] });
  await flush();
  dialog.query.value = 'older';
  await runTimers();
  const search = calls.at(-1);
  assert.equal(search.tool, 'history_search');
  assert.equal(search.channel, undefined);
  search.resolve({ conversations: [conversation('older')] });
  await flush();
  const resuming = dialog.resume(dialog.visible.value[0]);
  const resume = calls.at(-1);
  assert.equal(resume.tool, 'history_resume');
  assert.equal(resume.channel, undefined);
  resume.resolve({ session_id: 'session_ts' });
  await resuming;
  assert.equal(calls.some((call) => call.channel === 'typed'), false, 'no typed URL was tried');
});

test('a Rust picker relays a qualified project through the typed route', async () => {
  const { dialog, calls, open } = mount({ projectId: 'workstation:project_a' });
  open.value = true;
  await flush();
  const list = calls.at(-1);
  assert.equal(list.channel, 'typed');
  assert.equal(list.args.project_id, 'workstation:project_a');
  list.resolve({ conversations: [conversation('workstation:conversation_1', { projectId: 'workstation:project_a', providerConversationId: 'native_remote' })] });
  await flush();
  const resuming = dialog.resume(dialog.visible.value[0]);
  const resume = calls.at(-1);
  assert.equal(resume.channel, 'typed');
  assert.equal(resume.args.project_id, 'workstation:project_a');
  assert.equal(resume.args.conversation_id, 'workstation:conversation_1');
  resume.resolve({ session_id: 'session_new' });
  await resuming;
});

test('a TypeScript picker keeps a qualified project on its host tools', async () => {
  const { dialog, calls, open } = mount({ projectId: 'workstation:project_a', typedApi: false });
  open.value = true;
  await flush();
  const list = calls.at(-1);
  assert.equal(list.channel, undefined);
  assert.equal(list.args.project_id, 'workstation:project_a');
  list.resolve({ conversations: [conversation('workstation:conversation_1', { projectId: 'workstation:project_a', providerConversationId: 'native_remote' })] });
  await flush();
  const resuming = dialog.resume(dialog.visible.value[0]);
  const resume = calls.at(-1);
  assert.equal(resume.tool, 'history_resume');
  assert.equal(resume.channel, undefined);
  resume.resolve({ session_id: 'session_new' });
  await resuming;
});

test('a remote tab names its host explicitly and keeps its replacement', async () => {
  const { dialog, calls, open } = mount({ processId: 'workstation:process_1' });
  open.value = true;
  await flush();
  const list = calls.at(-1);
  assert.equal(list.channel, 'typed');
  assert.equal(list.args.project_id, 'workstation:project_remote', 'the process host selects its linked project');
  list.resolve({ conversations: [conversation('workstation:conversation_1', { projectId: 'project_a', providerConversationId: 'native_remote' })] });
  await flush();
  const resuming = dialog.resume(dialog.visible.value[0]);
  const resume = calls.at(-1);
  assert.equal(resume.channel, 'typed');
  assert.equal(resume.args.project_id, 'workstation:project_remote');
  assert.equal(resume.args.replace_process_id, 'workstation:process_1');
  resume.resolve({ session_id: 'session_new' });
  await resuming;
});

test('a local tab stays local and a foreign-host replacement is omitted', async () => {
  const local = mount();
  local.open.value = true;
  await flush();
  assert.equal(local.calls.at(-1).args.project_id, 'project_a');
  local.calls.at(-1).resolve({ conversations: [] });

  const foreign = mount({ projectId: 'workstation:project_a', processId: 'server:process_1' });
  foreign.open.value = true;
  await flush();
  assert.equal(foreign.calls.at(-1).args.project_id, 'workstation:project_a', 'a directly qualified project is preserved');
  foreign.calls.at(-1).resolve({ conversations: [conversation('workstation:conversation_1', { projectId: 'workstation:project_a', providerConversationId: 'native_remote' })] });
  await flush();
  const resuming = foreign.dialog.resume(foreign.dialog.visible.value[0]);
  const resume = foreign.calls.at(-1);
  assert.equal(resume.args.replace_process_id, undefined, 'a process on another host is never replaced');
  resume.resolve({ session_id: 'session_new' });
  await resuming;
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
