import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { createRequire } from 'node:module';
import { build } from 'esbuild';
import { createRenderer, nextTick, ref, watch } from 'vue';
import { createMemoryHistory } from 'vue-router';
import ts from 'typescript';

const tick = () => new Promise(resolve => setTimeout(resolve, 0));
const deferred = () => { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; };
const renderer = createRenderer({ createComment: () => ({}), insert() {}, remove() {}, parentNode: () => null, nextSibling: () => null,
  createElement: () => ({}), createText: () => ({}), setText() {}, setElementText() {}, patchProp() {} });

// Real router, shared workbench, launch store and composable; only pages and
// the native RPC are replaced. No live harness, server or database is changed.
test('launch tabs open before native readiness; independent completions preserve selection and project', async () => {
  const output = path.resolve('dist/tests/harness-launch-ui-fixture.cjs');
  await build({ stdin: { contents: `export { createWorkbenchRouter } from './resources/js/router';
    export { useHarnessLaunch, useHarnessLaunchCleanup, useSelectedHarnessLaunch } from './resources/js/Composables/useHarnessLaunch';
    export { harnessLaunches } from './resources/js/lib/harnessLaunches';
    export { lastProjectLocation } from './resources/js/lib/projectLocations';
    export { useWorkbench } from './resources/js/Composables/useWorkbench';`, resolveDir: process.cwd() },
    outfile: output, bundle: true, platform: 'node', format: 'cjs', external: ['vue', 'vue-router'],
    plugins: [{ name: 'page-stubs', setup(builder) { builder.onLoad({ filter: /\.vue$/ }, () => ({ contents: 'export default {}', loader: 'js' })); } }] });
  const calls = [], urls = [], native = [];
  let failRefresh = false, refreshGate = null;
  const projects = ['p1', 'p2'].map(id => ({ project: { id }, projectSessions: [], processes: [] }));
  globalThis.window = { patterm: {
    workbench: async () => { if (failRefresh) throw new Error('offline'); if (refreshGate) await refreshGate.promise; return { projects: structuredClone(projects) }; },
  }, addEventListener() {} };
  // Launches go to the server's typed route; a rejection is a dropped connection.
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    assert.equal(init.method, 'POST');
    const pending = deferred(); calls.push(JSON.parse(init.body)); urls.push(url); native.push(pending);
    const value = await pending.promise;
    return { ok: true, status: 200, json: async () => value };
  };
  const fixture = createRequire(import.meta.url)(output);
  const router = fixture.createWorkbenchRouter(createMemoryHistory());
  await router.push('/projects/p1');
  let launchHarness, selectedLaunch;
  const app = renderer.createApp({ setup() { fixture.useHarnessLaunchCleanup(); ({ launchHarness } = fixture.useHarnessLaunch()); selectedLaunch = fixture.useSelectedHarnessLaunch(); return () => null; } });
  app.use(router).mount({});
  const store = fixture.harnessLaunches;
  // Exercise the real overlay-dismissal watcher against the same router.
  const sidebarSource = fs.readFileSync('resources/js/Components/Sidebar/WorkbenchSidebar.vue', 'utf8').match(/<script setup lang="ts">([\s\S]*?)<\/script>/)[1];
  const sidebarParsed = ts.createSourceFile('sidebar.ts', sidebarSource, ts.ScriptTarget.Latest, true);
  const watchSource = sidebarParsed.statements.find(statement => ts.isExpressionStatement(statement)
    && statement.getText(sidebarParsed).startsWith('watch(') && statement.getText(sidebarParsed).includes('sidebar.page')).getText(sidebarParsed);
  const sidebarLayout = { drawerOpen: true };
  const stopSidebarWatch = new Function('watch', 'sidebar', 'selectedLaunch', 'sidebarLayout', `return ${watchSource}`)(watch,
    { page: ref(null), tabs: ref([]) }, selectedLaunch, sidebarLayout);
  async function settle(index, sessionId, projectId = 'p1') {
    projects.find(project => project.project.id === projectId).projectSessions.push({ id: sessionId });
    native[index].resolve({ session_id: sessionId });
    await tick(); await tick(); await nextTick();
  }
  try {
    await fixture.useWorkbench().refresh();
    launchHarness({ projectId: 'p1', targetProjectId: 'p1', harness: 'opencode' });
    assert.equal(store.launches[0].state, 'starting', 'Starting tab is present synchronously');
    await tick();
    const firstId = store.launches[0].id;
    assert.equal(router.currentRoute.value.name, 'launch');
    assert.equal(router.currentRoute.value.params.launchId, firstId);
    assert.equal(calls.length, 1);
    assert.equal(urls[0], '/api/agents', 'A local launch names no host');
    assert.equal(sidebarLayout.drawerOpen, false, 'Project-to-launch navigation closes the narrow sidebar');
    assert.equal(fixture.lastProjectLocation('p1').name, 'project', 'Temporary routes do not become saved project locations');

    sidebarLayout.drawerOpen = true;
    launchHarness({ projectId: 'p1', targetProjectId: 'p1', harness: 'claude', preset: 'fast' });
    await tick();
    const secondId = store.launches[1].id;
    assert.equal(calls.length, 2, 'Claude RPC starts while OpenCode remains pending');
    assert.equal(router.currentRoute.value.params.launchId, secondId);
    assert.equal(sidebarLayout.drawerOpen, false, 'Selecting another pending tab closes the narrow sidebar');
    await settle(1, 'claude');
    assert.equal(router.currentRoute.value.params.sessionId, 'claude');
    await settle(0, 'opencode');
    assert.equal(router.currentRoute.value.params.sessionId, 'claude', 'Late OpenCode completion never steals focus');
    assert.equal(store.launches.length, 0, 'Real sessions replace temporary entries');

    // Complete the older launch first while viewing the newer pending tab.
    launchHarness({ projectId: 'p1', targetProjectId: 'p1', harness: 'opencode' }); await tick();
    launchHarness({ projectId: 'p1', targetProjectId: 'p1', harness: 'claude' }); await tick();
    const currentId = router.currentRoute.value.params.launchId;
    await settle(2, 'older');
    assert.equal(router.currentRoute.value.params.launchId, currentId);
    await router.push('/projects/p2');
    await settle(3, 'newer');
    assert.equal(router.currentRoute.value.params.projectId, 'p2', 'Project switches survive native completion');

    // A paired-host target still opens in the initiating project's merged view.
    launchHarness({ projectId: 'p1', targetProjectId: 'workstation:remote', harness: 'claude', host: 'workstation' }); await tick();
    assert.equal(calls[4].project_id, 'workstation:remote');
    assert.equal(urls[4], '/api/agents?host=workstation', 'The selected linked peer is explicit');
    assert.equal(router.currentRoute.value.params.projectId, 'p1');
    await settle(4, 'workstation:claude');
    assert.equal(router.currentRoute.value.params.sessionId, 'workstation:claude');

    launchHarness({ projectId: 'p1', targetProjectId: 'p1', harness: 'opencode' }); await tick();
    native[5].reject(new Error('Server connection failed')); await tick();
    assert.equal(store.launches[0].state, 'failed');
    assert.equal(store.launches[0].error, 'Server connection failed');
    assert.equal(router.currentRoute.value.name, 'launch', 'Failure keeps its visible error tab');
    assert.equal(calls.length, 6, 'Errors never automatically replay native launches');
    store.dismiss(store.launches[0].id);

    launchHarness({ projectId: 'p1', targetProjectId: 'p1', harness: 'claude' }); await tick();
    failRefresh = true;
    native[6].resolve({ session_id: 'successful-offline' }); await tick(); await tick();
    assert.equal(router.currentRoute.value.params.sessionId, 'successful-offline');
    assert.equal(store.launches[0].state, 'ready', 'Refresh failure cannot reclassify a successful launch');
    assert.equal(calls.length, 7);
    failRefresh = false;
    projects[0].projectSessions.push({ id: 'successful-offline' });
    await fixture.useWorkbench().refresh(); await tick();
    assert.equal(store.launches.length, 0, 'A later snapshot retires a completed temporary launch');
    projects[0].projectSessions = projects[0].projectSessions.filter(session => session.id !== 'successful-offline');
    await fixture.useWorkbench().refresh(); await tick();
    assert.equal(store.launches.length, 0, 'An aged-out session never resurrects a Ready tab');

    launchHarness({ projectId: 'p1', targetProjectId: 'p1', harness: 'claude' }); await tick();
    native[7].resolve({}); await tick();
    assert.equal(store.launches[0].state, 'failed', 'Malformed replies do not leave an eternal spinner');
    assert.match(store.launches[0].error, /Check the project/);
    store.dismiss(store.launches[0].id);

    // A live patch can observe the session before the completion refresh
    // returns. Keep the selected launch view through that handoff.
    launchHarness({ projectId: 'p1', targetProjectId: 'p1', harness: 'claude' }); await tick();
    const handoffId = router.currentRoute.value.params.launchId;
    refreshGate = deferred();
    native[8].resolve({ session_id: 'handoff' }); await tick();
    fixture.useWorkbench().projects.value[0].projectSessions.push({ id: 'handoff' });
    await tick();
    assert.equal(store.launches[0].id, handoffId, 'Observed sessions retain the selected placeholder during handoff');
    assert.equal(router.currentRoute.value.params.launchId, handoffId);
    projects[0].projectSessions.push({ id: 'handoff' });
    refreshGate.resolve(); refreshGate = null;
    await tick(); await tick();
    assert.equal(router.currentRoute.value.params.sessionId, 'handoff');
    assert.equal(store.launches.length, 0, 'Navigation handoff retires the observed launch');

    // A live workbench update can list the new session while the completion
    // refresh is still waiting. Open the agent without waiting for that read.
    launchHarness({ projectId: 'p1', targetProjectId: 'p1', harness: 'opencode' }); await tick();
    const pendingId = router.currentRoute.value.params.launchId;
    refreshGate = deferred();
    native[native.length - 1].resolve({ session_id: 'patched' }); await tick();
    assert.equal(router.currentRoute.value.params.launchId, pendingId, 'No navigation before the session is in the workbench');
    const workbench = fixture.useWorkbench();
    workbench.projects.value = workbench.projects.value.map((project, index) => index === 0
      ? { ...project, projectSessions: [...project.projectSessions, { id: 'patched' }] }
      : project);
    await tick(); await tick();
    assert.equal(router.currentRoute.value.params.sessionId, 'patched', 'A live workbench update opens the agent while a slow refresh waits');
    assert.equal(store.launches.length, 0, 'The observed launch is retired after navigation');
    projects[0].projectSessions.push({ id: 'patched' });
    refreshGate.resolve(); refreshGate = null;
    await tick(); await tick();
  } finally { stopSidebarWatch?.(); app.unmount(); delete globalThis.window; globalThis.fetch = realFetch; fs.unlinkSync(output); }
});

// An open tab keeps the build it loaded. After a redeploy, a page it never
// loaded is gone, and opening it fails.
test('a launch view that cannot load still opens the agent, unless the user moved on', async () => {
  const output = path.resolve('dist/tests/harness-launch-stale-fixture.cjs');
  await build({ stdin: { contents: `export { createWorkbenchRouter } from './resources/js/router';
    export { useHarnessLaunch } from './resources/js/Composables/useHarnessLaunch';
    export { useWorkbench } from './resources/js/Composables/useWorkbench';`, resolveDir: process.cwd() },
    outfile: output, bundle: true, platform: 'node', format: 'cjs', external: ['vue', 'vue-router'],
    plugins: [{ name: 'page-stubs', setup(builder) { builder.onLoad({ filter: /\.vue$/ }, (args) => ({ contents: args.path.endsWith('HarnessLaunchPage.vue')
      ? 'throw new Error("Failed to fetch dynamically imported module")' : 'export default {}', loader: 'js' })); } }] });
  const native = [];
  const projects = [{ project: { id: 'p1' }, projectSessions: [{ id: 'current' }], processes: [] }];
  globalThis.window = { patterm: {
    workbench: async () => ({ projects: structuredClone(projects) })
  }, addEventListener() {} };
  const realFetch = globalThis.fetch;
  globalThis.fetch = async () => {
    const pending = deferred(); native.push(pending);
    const value = await pending.promise;
    return { ok: true, status: 200, json: async () => value };
  };
  const fixture = createRequire(import.meta.url)(output);
  const router = fixture.createWorkbenchRouter(createMemoryHistory());
  router.onError(() => {});
  await router.push('/projects/p1/agents/current');
  let launchHarness;
  const app = renderer.createApp({ setup() { ({ launchHarness } = fixture.useHarnessLaunch()); return () => null; } });
  app.use(router).mount({});
  async function settle(index, sessionId) {
    projects[0].projectSessions.push({ id: sessionId });
    native[index].resolve({ session_id: sessionId });
    await tick(); await tick(); await tick();
  }
  try {
    await fixture.useWorkbench().refresh();
    launchHarness({ projectId: 'p1', targetProjectId: 'p1', harness: 'claude' });
    await tick();
    assert.equal(router.currentRoute.value.params.sessionId, 'current', 'The launch view failed to open');
    await settle(0, 'spawned');
    assert.equal(router.currentRoute.value.params.sessionId, 'spawned', 'The new agent opens anyway');
    router.back(); await tick(); await tick();
    assert.equal(router.currentRoute.value.params.sessionId, 'current', 'Back returns to where the launch started');

    launchHarness({ projectId: 'p1', targetProjectId: 'p1', harness: 'claude' });
    await tick();
    await router.push('/projects/p1/todos');
    await settle(1, 'later');
    assert.equal(router.currentRoute.value.name, 'todos', 'Moving on before the launch finishes keeps the user there');
  } finally { app.unmount(); delete globalThis.window; globalThis.fetch = realFetch; fs.unlinkSync(output); }
});

test('slow launches do not inherit the generic API request timeout', async () => {
  const output = path.resolve('dist/tests/harness-launch-timeout-fixture.cjs');
  await build({ stdin: { contents: `export { harnessApi, historyApi, projectsApi } from './resources/js/api/client';`, resolveDir: process.cwd() },
    outfile: output, bundle: true, platform: 'node', format: 'cjs' });
  globalThis.window = { patterm: { typedApi: true } };
  const realTimeout = AbortSignal.timeout;
  AbortSignal.timeout = (ms) => realTimeout.call(AbortSignal, ms === 60_000 ? 20 : ms);
  const realFetch = globalThis.fetch;
  let release;
  const gate = new Promise((resolve) => { release = resolve; });
  let launchSignal;
  globalThis.fetch = async (url, init) => {
    if (url === '/api/agents') launchSignal = init.signal;
    const response = await new Promise((resolve, reject) => {
      if (init.signal?.aborted) return reject(init.signal.reason);
      init.signal?.addEventListener('abort', () => reject(init.signal.reason), { once: true });
      void gate.then(() => resolve({ ok: true, status: 200, json: async () => ({ session_id: 'session_slow', process_id: 'process_slow', harness: 'opencode', name: 'OpenCode' }) }));
    });
    return response;
  };
  try {
    const fixture = createRequire(import.meta.url)(output);
    const launch = fixture.harnessApi.launch({ harness: 'opencode', project_id: 'p1' });
    const resume = fixture.historyApi.resume({ conversation_id: 'c1' });
    const ordinary = fixture.projectsApi.list().catch((error) => error);
    await new Promise((resolve) => setTimeout(resolve, 60));
    const ordinaryResult = await ordinary;
    assert.ok(ordinaryResult instanceof Error && /timeout|abort/i.test(ordinaryResult.message), 'ordinary API requests keep their timeout');
    assert.ok(launchSignal instanceof AbortSignal && !launchSignal.aborted, 'a launch keeps its own longer timeout');
    release();
    const result = await launch;
    assert.equal((await resume).session_id, 'session_slow');
    assert.equal(result.session_id, 'session_slow', 'a launch still succeeds after the ordinary request would have timed out');
  } finally { delete globalThis.window; AbortSignal.timeout = realTimeout; globalThis.fetch = realFetch; fs.unlinkSync(output); }
});

test('new conversation launches pass profile, overrides, and worktree for both local and remote targets', () => {
  const calls = [];
  const page = fs.readFileSync('resources/js/Components/NewConversation.vue', 'utf8');
  const parsed = ts.createSourceFile('new.ts', page.match(/<script setup lang="ts">([\s\S]*?)<\/script>/)[1], ts.ScriptTarget.Latest, true);
  const fn = parsed.statements.find(statement => ts.isFunctionDeclaration(statement) && statement.name?.text === 'start').getText(parsed);
  const js = ts.transpileModule(fn, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText;
  const target = { value: { projectId: 'p1', targetProjectId: 'p1', host: null } };
  const harness = { value: 'codex' };
  const draft = { value: { text: '  Review PR 126  ', chips: [] } };
  const profile = { value: { id: 'smarty', model: 'gpt-6.2-sol', reasoning: 'max' } };
  const model = { value: 'gpt-6.2-sol' };
  const reasoning = { value: 'max' };
  const worktreeId = { value: null };
  const start = new Function('target', 'harness', 'draft', 'profile', 'model', 'reasoning', 'worktreeId', 'composer', 'handOffComposer', 'rememberNewConversationHarness', 'launchHarness', 'canStart', 'draftKey', 'takeAttachments', `${js};return start;`)(
    target, harness, draft, profile, model, reasoning, worktreeId, { value: null }, () => {}, () => {}, input => calls.push(input),
    { value: true }, { value: 'new-conversation' }, () => []
  );
  // The composer sends the draft's text, with chips as tokens.
  const send = (text) => { draft.value.text = text; start({ text, references: [], attachments: [], messageId: 'm' }); };

  // Local launch using its chosen profile.
  send('  Review PR 126  ');
  // Remote launch with overridden model, reasoning, and remote worktree.
  target.value = { projectId: 'p1', targetProjectId: 'remote:p9', host: 'remote' };
  harness.value = 'claude';
  profile.value = { id: 'preset_remote', model: 'claude-sonnet', reasoning: null };
  model.value = 'claude-opus';
  reasoning.value = 'high';
  worktreeId.value = 'remote:worktree_7';
  send('Ship it');
  // Blank drafts never launch.
  send('   ');

  assert.equal(calls.length, 2);
  assert.deepEqual(calls[0], {
    harness: 'codex',
    projectId: 'p1',
    targetProjectId: 'p1',
    initialPrompt: 'Review PR 126',
    initialDraft: { text: '  Review PR 126  ', chips: [] },
    initialDraftKey: 'new-conversation',
    preset: 'smarty'
  });
  assert.deepEqual(calls[1], {
    harness: 'claude',
    projectId: 'p1',
    targetProjectId: 'remote:p9',
    initialPrompt: 'Ship it',
    initialDraft: { text: 'Ship it', chips: [] },
    initialDraftKey: 'new-conversation',
    host: 'remote',
    preset: 'preset_remote',
    model: 'claude-opus',
    reasoning: 'high',
    worktreeId: 'remote:worktree_7'
  });
});
