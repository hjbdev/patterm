import assert from 'node:assert/strict';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { test } from 'node:test';
import { build } from 'esbuild';
import ts from 'typescript';
import { computed, effectScope, nextTick, reactive, ref, watch } from 'vue';
import { createMemoryHistory, createRouter } from 'vue-router';

// Run the component's actual handlers and watchers with a harmless window.close.
function transpile(source) {
  return ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } }).outputText;
}

const settle = async () => {
  await new Promise((resolve) => setTimeout(resolve, 0));
  await nextTick();
  await new Promise((resolve) => setTimeout(resolve, 0));
  await nextTick();
};

// A palette on a real memory-history router, with the real sources, so a
// host-only browser Back is exercised rather than a prop change.
async function mountPaletteAtHistory(usePaletteSources, entries) {
  const router = createRouter({ history: createMemoryHistory(), routes: [{ path: '/:pathMatch(.*)*', component: { render: () => null } }] });
  for (const entry of entries) await router.push(entry);
  await router.isReady();
  const routeView = reactive({ query: {}, params: {}, path: '', name: null });
  const routeScope = effectScope();
  routeScope.run(() => watch(() => router.currentRoute.value, (route) => {
    routeView.query = { ...route.query };
    routeView.params = { ...route.params };
    routeView.path = route.path;
    routeView.name = route.name ?? null;
  }, { immediate: true }));

  const project = {
    project: { id: 'project_local', name: 'Local', path: '/local', remotes: [
      { host: 'alpha', projectId: 'alpha:project_remote' },
      { host: 'beta', projectId: 'beta:project_remote' }
    ] },
    projectSessions: [], processes: [], worktrees: [], timers: []
  };
  const workbench = {
    revision: ref(0), lifecycleRevision: ref(0), projects: ref([project]), harnesses: ref([]),
    archivedSessions: ref(new Map()), assistantProject: ref(null), botProjects: ref([])
  };
  const conversation = (id, title) => ({
    id, provider: 'claude', projectId: 'project_local', providerConversationId: 'native', title,
    messageCount: 2, updatedAt: '2026-12-04T11:55:00Z', importedAt: '2026-12-04T11:00:00Z'
  });
  const byProject = {
    'alpha:project_remote': [conversation('alpha:conversation_1', 'Alpha')],
    'beta:project_remote': [conversation('beta:conversation_1', 'Beta')],
    'project_local': [conversation('conversation_local_1', 'Local')]
  };
  globalThis.__paletteWorkbench = workbench;
  globalThis.__paletteApi = {
    typedApi: true,
    list: async (projectId) => ({ conversations: byProject[projectId] ?? [] }),
    call: async () => ({ conversations: [] })
  };
  globalThis.__paletteQuery = { cached: undefined };

  const runs = [];
  const openTargets = [];
  const navigated = [];
  const scope = effectScope();
  const customDeps = {
    ...dependencies,
    useRoute: () => routeView,
    useWorkbench: () => workbench,
    usePaletteSources,
    defineEmits: () => (event, payload) => {
      if (event === 'openTarget') openTargets.push(payload);
      if (event === 'navigate') navigated.push(payload);
    }
  };
  const palette = scope.run(() => setup(...Object.values(customDeps),
    () => ({ context: { active_project_id: 'project_local', active_terminal_id: null, active_tab: 'history' } }), () => ref(false),
    { close: () => {}, patterm: { commandsList: async () => ({ commands: [] }), commandsRun: async payload => { runs.push(payload); return { refresh: true }; }, timerSet: async () => {} } }));
  palette.open.value = true;
  await settle();
  return {
    router, palette, workbench, runs, openTargets, navigated,
    stop() {
      scope.stop();
      routeScope.stop();
      delete globalThis.__paletteWorkbench;
      delete globalThis.__paletteApi;
      delete globalThis.__paletteQuery;
    }
  };
}

// The real palette sources, with only the workbench, transport, and cache
// edges replaced, so the deferred read-context behaviour is the composable's.
async function loadPaletteSources() {
  const output = path.resolve('dist/tests/palette-sources-fixture.cjs');
  await build({
    entryPoints: ['resources/js/Composables/usePaletteSources.ts'],
    outfile: output, bundle: true, platform: 'node', format: 'cjs', external: ['vue'],
    loader: { '.svg': 'text' },
    plugins: [
      { name: 'workbench', setup(builder) {
        builder.onResolve({ filter: /useWorkbench$/ }, () => ({ path: 'useWorkbench', namespace: 'workbench' }));
        builder.onLoad({ filter: /.*/, namespace: 'workbench' }, () => ({ contents: 'export const useWorkbench = () => globalThis.__paletteWorkbench;' }));
      } },
      { name: 'client', setup(builder) {
        builder.onResolve({ filter: /api\/client$/ }, () => ({ path: 'client', namespace: 'client' }));
        builder.onLoad({ filter: /.*/, namespace: 'client' }, () => ({
          contents: 'export const historyApi = { list: (projectId, input) => globalThis.__paletteApi.list(projectId, input) }; export const searchApi = { search: async () => ({ results: [] }) }; export const typedApi = () => globalThis.__paletteApi.typedApi === true;'
        }));
      } },
      { name: 'serverQuery', setup(builder) {
        builder.onResolve({ filter: /serverQuery$/ }, () => ({ path: 'serverQuery', namespace: 'serverQuery' }));
        builder.onLoad({ filter: /.*/, namespace: 'serverQuery' }, () => ({
          contents: 'export const latestQueryData = () => globalThis.__paletteQuery?.cached; export const topicRead = (_topic, _key, read) => read(); export const topicCall = (_topic, _tool, args) => globalThis.__paletteApi.list(args.project_id, args); export const harnessPresets = async () => null;'
        }));
      } }
    ]
  });
  const loaded = createRequire(import.meta.url)(output);
  fs.unlinkSync(output);
  return loaded;
}
const library = {};
new Function('exports', transpile(fs.readFileSync(new URL('../resources/js/lib/commandPalette.ts', import.meta.url), 'utf8')))(library);
const timers = {};
new Function('exports', transpile(fs.readFileSync(new URL('../resources/js/lib/timers.ts', import.meta.url), 'utf8')))(timers);
const page = fs.readFileSync(new URL('../resources/js/Components/CommandPalette.vue', import.meta.url), 'utf8');
const source = page.match(/<script setup lang="ts">([\s\S]*?)<\/script>/)[1];
const parsed = ts.createSourceFile('palette.ts', source, ts.ScriptTarget.Latest, true);
const executable = parsed.statements.filter(statement => !ts.isImportDeclaration(statement)).map(statement => statement.getFullText(parsed)).join('\n');
const historyResumes = [];
const toastErrors = [];
const dependencies = { computed, nextTick, reactive, ref, watch, ...library, useId: () => 'palette', useRoute: () => ({ query: {} }), historyApi: { resume: async (input) => { historyResumes.push(input); return { session_id: 'session_resumed' }; } }, historyReplaceProcessId: (readProjectId, processId) => { const host = id => id?.includes(':') ? id.slice(0, id.indexOf(':')) : null; return processId && host(processId) === host(readProjectId) ? processId : null; }, useWorkbench: () => ({ revision: ref(0), lifecycleRevision: ref(0), projects: ref([]), harnesses: ref([]), archivedSessions: ref(new Map()), assistantProject: ref(null), botProjects: ref([]) }), topicGeneration: () => 0, countCommand: () => {}, onMounted: () => {}, onBeforeUnmount: () => {}, defineEmits: () => () => {}, agentLabel: session => session.displayName, publishedIntegratedControls: () => null, lastContextRead: () => undefined, sendWorkspaceRequest: () => false, toast: { success: () => {}, error: (message) => toastErrors.push(message), loading: () => 'toast-1', dismiss: () => {} },
  harnessLabel: id => id, newConversationShortcut: () => true, showSnoozed: ref(false), setShowSnoozed: () => {}, showBotAgents: ref(true), setShowBotAgents: () => {}, canSnoozeProject: () => false, openProjectSnooze: () => {}, wakeProject: () => {}, projectSnoozed: () => false, launchParams: () => ({}), launchSummary: () => '', presetLabel: () => '', worktreeLabel: () => '', resumeInPlace: rows => rows,
  displayPath: path => path, sessionStatusIcon: () => ({ label: 'Idle' }), processStatusIcon: () => ({ label: 'Exited' }), Sparkles: {}, Brain: {}, ShieldCheck: {}, Zap: {}, ...timers,
  usePaletteSources: () => {
    const empty = computed(() => []);
    return { launch: reactive({ harness: '', presetId: null, worktreeId: null, prompt: '' }), launchHarnesses: empty, launchPresets: empty, launchWorktrees: empty, presetSettings: ref({ presets: [], defaultPresetIdByHarness: {} }), chooseHarness: () => {}, rememberHarness: () => {}, readProjectId: ref(null), readContextKey: ref(null), conversationCommands: empty, timers: empty, timerCommands: empty, searchCommands: empty, searching: ref(false), now: ref(0) };
  } };
const setup = new Function(...Object.keys(dependencies), 'defineProps', 'defineModel', 'window', `${transpile(executable)}\nreturn { open, query, highlighted, visibleRows, runHighlighted, runCommand, handleEscape, handleEscapeKey, reloadCommands, page, pages, openPage, error };`);
const quit = { id: 'renderer:quit', label: 'Quit', hint: 'close Patterm Desktop', confirmation: 'This stops running agents, commands, and timers.', group: 'quit', kind: 'renderer' };

async function mount(t, { listed = [quit], query = 'quit', runs = [], timerSets = [] } = {}) {
  let closes = 0;
  const scope = effectScope();
  t.after(() => scope.stop());
  const palette = scope.run(() => setup(...Object.values(dependencies),
    () => ({ context: { active_project_id: null, active_terminal_id: null, active_tab: null } }), () => ref(false),
    { close: () => closes++, patterm: { commandsList: async () => ({ commands: listed }), commandsRun: async payload => { runs.push(payload); return payload.id === quit.id ? { rendererAction: 'quit' } : { refresh: true }; }, timerSet: async payload => { timerSets.push(payload); } } }));
  palette.open.value = true;
  await palette.reloadCommands();
  await nextTick();
  palette.query.value = query;
  await nextTick();
  return { palette, closes: () => closes };
}

async function enter(palette, extra = {}) {
  palette.runHighlighted({ repeat: false, isComposing: false, ...extra });
  for (let i = 0; i < 5; i++) await nextTick();
}

test('Empty Quit runs on the first Enter', async t => {
  const { confirmation, ...emptyQuit } = quit;
  const { palette, closes } = await mount(t, { listed: [emptyQuit] });
  await enter(palette);
  assert.equal(closes(), 1);
});

test('Quit with running work requires two distinct Enter presses and ignores key repeat and composition', async t => {
  const { palette, closes } = await mount(t);
  await enter(palette, { isComposing: true });
  await enter(palette);
  assert.equal(closes(), 0, 'First Enter must only arm confirmation');
  assert.equal(palette.open.value, true);
  await enter(palette, { repeat: true });
  assert.equal(closes(), 0, 'Holding Enter must not confirm');
  await enter(palette);
  assert.equal(closes(), 1);
});

for (const reset of ['query', 'selection', 'escape', 'reopen']) {
  test(`${reset} cancels pending Quit confirmation`, async t => {
    const { palette, closes } = await mount(t);
    await enter(palette);
    assert.equal(closes(), 0);
    if (reset === 'query') { palette.query.value = 'qu'; palette.query.value = 'quit'; }
    if (reset === 'selection') { palette.highlighted.value = 1; palette.highlighted.value = 0; }
    if (reset === 'escape') {
      let prevented = false;
      palette.handleEscape({ preventDefault: () => { prevented = true; } });
      assert.equal(prevented, true);
    }
    if (reset === 'reopen') {
      palette.open.value = false;
      await nextTick();
      palette.open.value = true;
      await nextTick();
      palette.query.value = 'quit';
    }
    await nextTick();
    await enter(palette);
    assert.equal(closes(), 0, 'Reset must require a fresh confirmation');
    await enter(palette);
    assert.equal(closes(), 1);
  });
}

test('Clicking Quit also requires confirmation', async t => {
  const { palette, closes } = await mount(t);
  await palette.runCommand(quit);
  assert.equal(closes(), 0);
  await palette.runCommand(quit);
  assert.equal(closes(), 1);
});

test('Closing an agent with running subagents asks first and then confirms', async t => {
  const close = { id: 'process:close:agent', label: 'Close agent', confirmation: 'Closing Root also closes 1 subagent: Child.', confirmVerb: 'close all of them', group: 'current', kind: 'backend' };
  const runs = [];
  const { palette } = await mount(t, { listed: [close], query: 'close agent', runs });
  assert.equal(palette.visibleRows.value[0]?.command.id, close.id);
  await enter(palette);
  assert.deepEqual(runs, [], 'First Enter must only arm confirmation');
  await enter(palette);
  assert.deepEqual(runs.map(run => [run.id, run.input]), [[close.id, { confirmed: true }]]);
  assert.equal(palette.open.value, false);
});

test('Escape goes back a level from a page, and only closes from the top', async t => {
  const actions = { id: 'navigate:agent:p:a', label: 'Child', group: 'agent', kind: 'navigate', actions: [{ id: 'process:close:a', label: 'Close agent', group: 'agent', kind: 'backend' }] };
  const { palette } = await mount(t, { listed: [actions], query: 'child' });
  await palette.runCommand({ id: 'page:a', label: 'Child', group: 'agent', kind: 'page', actions: actions.actions });
  assert.equal(palette.page.value?.title, 'Child');
  let stopped = false;
  let prevented = false;
  palette.handleEscapeKey({ isComposing: false, preventDefault: () => { prevented = true; }, stopPropagation: () => { stopped = true; } });
  assert.equal(palette.page.value, null, 'Escape leaves the page');
  assert.ok(prevented && stopped, 'the dialog never sees an Escape that went back');
  assert.equal(palette.query.value, 'child', 'the list keeps its search');
  prevented = false;
  stopped = false;
  palette.handleEscapeKey({ isComposing: false, preventDefault: () => { prevented = true; }, stopPropagation: () => { stopped = true; } });
  assert.ok(!prevented && !stopped, 'at the top, Escape is left for the dialog to close');
});

test('A workbench update with the same target keeps the open page', async t => {
  const props = reactive({ context: { active_project_id: null, active_terminal_id: null, active_tab: null, active_session_id: 's' } });
  const scope = effectScope();
  t.after(() => scope.stop());
  const palette = scope.run(() => setup(...Object.values(dependencies), () => props, () => ref(false),
    { close: () => {}, patterm: { commandsList: async () => ({ commands: [] }), commandsRun: async () => ({}) } }));
  palette.open.value = true;
  await nextTick();
  await palette.runCommand({ id: 'page:a', label: 'Child', group: 'agent', kind: 'page', actions: [{ id: 'x', label: 'X', group: 'agent', kind: 'backend' }] });
  // Workbench updates hand the palette a new context object with the same values.
  props.context = { ...props.context };
  await nextTick();
  assert.equal(palette.page.value?.title, 'Child');
  props.context = { ...props.context, active_session_id: 'other' };
  await nextTick();
  assert.equal(palette.page.value, null, 'a different agent resets the palette');
});

test('Renaming takes the name in the palette input, and Escape returns to the list', async t => {
  const rename = { id: 'process:rename:a', label: 'Rename agent…', group: 'current', kind: 'backend', input: { type: 'text', title: 'Rename agent', placeholder: 'Agent name', value: 'Old name' } };
  const runs = [];
  const { palette } = await mount(t, { listed: [rename], query: 'rename', runs });
  await enter(palette);
  assert.equal(palette.page.value?.title, 'Rename agent');
  assert.equal(palette.query.value, 'Old name', 'the input starts from the current name');
  palette.query.value = '';
  await enter(palette);
  assert.deepEqual(runs, [], 'an empty name is not sent');
  assert.equal(palette.error.value, 'Type a name.');
  palette.handleEscapeKey({ isComposing: false, preventDefault: () => {}, stopPropagation: () => {} });
  assert.equal(palette.page.value, null);
  assert.equal(palette.query.value, 'rename', 'the list keeps its search');
  await enter(palette);
  palette.query.value = 'New name';
  assert.equal(palette.visibleRows.value[0]?.command.label, 'Rename to “New name”');
  await enter(palette);
  assert.deepEqual(runs.map(run => [run.id, run.input]), [[rename.id, { name: 'New name' }]]);
  assert.equal(palette.open.value, false);
});

test('A timer reads its duration first, and the words after it are its message', async t => {
  const timer = { id: 'timer:set:a', label: 'Set timer…', group: 'current', kind: 'backend', input: { type: 'timer-form', title: 'Set timer' } };
  const timerSets = [];
  const { palette } = await mount(t, { listed: [timer], query: 'set timer', timerSets });
  await enter(palette);
  assert.deepEqual(palette.visibleRows.value.map(row => row.command.label), ['30 seconds', '1 minute', '5 minutes', '15 minutes', '1 hour']);
  palette.query.value = 'soon';
  assert.equal(palette.visibleRows.value[0]?.command.hint, 'Start with a duration, like 10m');
  palette.query.value = '10m check the build';
  assert.equal(palette.visibleRows.value[0]?.command.label, 'Set timer for 10 minutes');
  await enter(palette);
  assert.deepEqual(timerSets, [{ owner_process_id: 'a', seconds: 600, label: 'check the build', body: 'check the build' }]);
});

test('A list of choices opens on the current one', async t => {
  const { palette } = await mount(t, { listed: [], query: '' });
  await palette.runCommand({ id: 'page:model', label: 'Model', group: 'current', kind: 'page', actions: [
    { id: 'pick:a', label: 'Opus', group: 'current', kind: 'renderer' },
    { id: 'pick:b', label: 'Sonnet', current: true, group: 'current', kind: 'renderer' }
  ] });
  assert.equal(palette.visibleRows.value[palette.highlighted.value]?.command.id, 'pick:b');
});

test('Navigation runs client-side without calling commandsRun, and slow backend actions close immediately', async t => {
  let resolveSlow;
  const slowDone = new Promise(resolve => { resolveSlow = resolve; });
  const runs = [];
  const navigated = [];
  const scope = effectScope();
  t.after(() => scope.stop());
  const customDeps = { ...dependencies, defineEmits: () => (event, payload) => { if (event === 'navigate') navigated.push(payload); } };
  const palette = scope.run(() => setup(...Object.values(customDeps),
    () => ({ context: { active_project_id: 'p', active_terminal_id: null, active_tab: 'agents' } }), () => ref(false),
    {
      close: () => {},
      patterm: {
        commandsList: async () => ({ commands: [
          { id: 'navigate:agent:p:child', label: 'Child', group: 'agent', kind: 'navigate' },
          { id: 'spawn:terminal', label: 'New terminal', group: 'create', kind: 'backend' }
        ] }),
        commandsRun: async payload => { runs.push(payload); await slowDone; return { navigate: { projectId: 'p', terminalProcessId: 'pty_1' } }; },
        timerSet: async () => {}
      }
    }));
  palette.open.value = true;
  await palette.reloadCommands();
  await nextTick();

  // Navigation resolves immediately on the client without hitting commandsRun.
  await palette.runCommand({ id: 'navigate:agent:p:child', label: 'Child', group: 'agent', kind: 'navigate' });
  assert.equal(palette.open.value, false);
  assert.deepEqual(runs, []);
  assert.deepEqual(navigated, [{ projectId: 'p', sessionId: 'child' }]);

  // Backend action closes the palette immediately while the RPC is still pending,
  // and a second click during the closing animation cannot run it twice.
  palette.open.value = true;
  await nextTick();
  await palette.runCommand({ id: 'spawn:terminal', label: 'New terminal', group: 'create', kind: 'backend' });
  assert.equal(palette.open.value, false, 'Palette closes immediately without waiting for slow backend');
  await palette.runCommand({ id: 'spawn:terminal', label: 'New terminal', group: 'create', kind: 'backend' });
  resolveSlow();
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.equal(runs.length, 1);
  assert.equal(runs[0].id, 'spawn:terminal');
  assert.deepEqual(navigated.at(-1), { projectId: 'p', terminalProcessId: 'pty_1' });
});

test('a paired history resume uses the owner route and keeps its bound project', async t => {
  const runs = [];
  const navigated = [];
  const scope = effectScope();
  t.after(() => scope.stop());
  const baseSources = dependencies.usePaletteSources();
  const customDeps = {
    ...dependencies,
    defineEmits: () => (event, payload) => { if (event === 'navigate') navigated.push(payload); },
    usePaletteSources: () => ({ ...baseSources, readContextKey: ref('project_origin\0workstation:project_remote') })
  };
  const palette = scope.run(() => setup(...Object.values(customDeps),
    () => ({ context: { active_project_id: 'project_local', active_terminal_id: null, active_tab: 'history', active_process_id: 'workstation:process_1' } }), () => ref(false),
    { close: () => {}, patterm: { commandsList: async () => ({ commands: [] }), commandsRun: async payload => { runs.push(payload); return { refresh: true }; }, timerSet: async () => {} } }));
  palette.open.value = true;
  await nextTick();
  historyResumes.length = 0;
  const command = { id: 'history:resume:workstation:conversation_1', label: 'Remote', group: 'conversation', kind: 'backend', params: { project_id: 'workstation:project_remote', navigation_project_id: 'project_origin', read_context_key: 'project_origin\0workstation:project_remote' } };
  await palette.runCommand(command);
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(historyResumes, [{ conversation_id: 'workstation:conversation_1', project_id: 'workstation:project_remote' }], 'the paired conversation resumes on its host project');
  assert.deepEqual(runs, [], 'a paired resume never reaches the local command handler');
  assert.deepEqual(navigated, [{ projectId: 'project_origin', sessionId: 'session_resumed' }], 'the new agent opens under the row\'s bound project');
});

test('a stale paired row cannot resume into the next project', async t => {
  const runs = [];
  const scope = effectScope();
  t.after(() => scope.stop());
  const baseSources = dependencies.usePaletteSources();
  const customDeps = {
    ...dependencies,
    usePaletteSources: () => ({ ...baseSources, readContextKey: ref('project_local\0beta:project_remote') })
  };
  const palette = scope.run(() => setup(...Object.values(customDeps),
    () => ({ context: { active_project_id: 'project_local', active_terminal_id: null, active_tab: 'history' } }), () => ref(false),
    { close: () => {}, patterm: { commandsList: async () => ({ commands: [] }), commandsRun: async payload => { runs.push(payload); return { refresh: true }; }, timerSet: async () => {} } }));
  palette.open.value = true;
  await nextTick();
  historyResumes.length = 0;
  toastErrors.length = 0;
  const command = { id: 'history:resume:alpha:conversation_1', label: 'Alpha', group: 'conversation', kind: 'backend', params: { project_id: 'alpha:project_remote', read_context_key: 'project_local\0alpha:project_remote' } };
  await palette.runCommand(command);
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(historyResumes, [], 'an old row does not resume on the new context');
  assert.deepEqual(runs, []);
  assert.equal(palette.error.value, 'That conversation belongs to another project.', 'the stale row is refused inline');
});

test('a failed paired history resume reports the error and never falls back', async t => {
  const runs = [];
  const scope = effectScope();
  t.after(() => scope.stop());
  const customDeps = { ...dependencies, historyApi: { resume: async () => { throw new Error('workstation is not connected'); } } };
  const palette = scope.run(() => setup(...Object.values(customDeps),
    () => ({ context: { active_project_id: 'project_local', active_terminal_id: null, active_tab: 'history' } }), () => ref(false),
    { close: () => {}, patterm: { commandsList: async () => ({ commands: [] }), commandsRun: async payload => { runs.push(payload); return { refresh: true }; }, timerSet: async () => {} } }));
  palette.open.value = true;
  await nextTick();
  toastErrors.length = 0;
  const command = { id: 'history:resume:workstation:conversation_1', label: 'Remote', group: 'conversation', kind: 'backend', params: { project_id: 'workstation:project_remote' } };
  await palette.runCommand(command);
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(toastErrors, ['workstation is not connected'], 'the host error is shown');
  assert.deepEqual(runs, [], 'a failed paired resume never falls back to the local command handler');
});

test('the palette derives its peer from the routed session or page host', async t => {
  const route = reactive({ query: {} });
  const remote = {
    id: 'beta:session_1', host: 'beta', processId: 'beta:process_1', parentId: null, worktreeId: null, harness: 'claude',
    sessionRole: 'orchestrator', resumeStatus: 'found', activity: 'idle', lastTitle: null, displayName: 'Remote', model: null,
    reasoning: null, startedAt: '2026-12-01T00:00:00.000Z', exitedAt: null
  };
  const project = {
    project: { id: 'project_local', name: 'Local', path: '/local', remotes: [
      { host: 'alpha', projectId: 'alpha:project_remote' },
      { host: 'beta', projectId: 'beta:project_remote' }
    ] },
    projectSessions: [remote], processes: [], worktrees: [], timers: []
  };
  const projects = ref([project]);
  const useWorkbench = () => ({
    revision: ref(0), lifecycleRevision: ref(0), projects, harnesses: ref([]), archivedSessions: ref(new Map()),
    assistantProject: ref(null), botProjects: ref([])
  });
  let captured;
  const customDeps = {
    ...dependencies,
    useRoute: () => route,
    useWorkbench,
    usePaletteSources: (options) => { captured = options; return dependencies.usePaletteSources(); }
  };
  const props = reactive({ context: { active_project_id: 'project_local', active_terminal_id: null, active_tab: 'history', active_session_id: 'beta:session_1' } });
  const scope = effectScope();
  t.after(() => scope.stop());
  scope.run(() => setup(...Object.values(customDeps), () => props, () => ref(false),
    { close: () => {}, patterm: { commandsList: async () => ({ commands: [] }), commandsRun: async () => ({}), timerSet: async () => {} } }));

  assert.equal(captured.host.value, 'beta', 'a routed session names its host even without a process route');
  assert.equal(captured.processId.value, 'beta:process_1', 'the session process carries the peer');

  route.query.host = 'alpha';
  await nextTick();
  assert.equal(captured.host.value, 'alpha', 'an explicit page host still wins');

  route.query.host = undefined;
  props.context = { active_project_id: 'project_local', active_terminal_id: null, active_tab: 'project', active_process_id: 'server:process_2' };
  await nextTick();
  assert.equal(captured.host.value, null);
  assert.equal(captured.processId.value, 'server:process_2', 'a terminal route names its host in the process ID');

  props.context = { active_project_id: 'project_local', active_terminal_id: null, active_tab: 'project' };
  await nextTick();
  assert.equal(captured.host.value, null, 'a local route stays local');
  assert.equal(captured.processId.value, null);
});

test('a cold alpha to beta palette switch never shows stale rows', async t => {
  const { usePaletteSources } = await loadPaletteSources();
  const projects = ref([{
    project: { id: 'project_local', name: 'Local', path: '/local', remotes: [
      { host: 'alpha', projectId: 'alpha:project_remote' },
      { host: 'beta', projectId: 'beta:project_remote' }
    ] },
    projectSessions: [], processes: [], worktrees: [], timers: []
  }]);
  const pending = new Map();
  globalThis.__paletteWorkbench = { projects, harnesses: ref([]) };
  globalThis.__paletteApi = {
    typedApi: true,
    list: (projectId) => new Promise((resolve) => pending.set(projectId, resolve)),
    call: async () => ({ conversations: [] })
  };
  globalThis.__paletteQuery = { cached: undefined };
  const host = ref('alpha');
  const open = ref(true);
  const scope = effectScope();
  t.after(() => {
    scope.stop();
    delete globalThis.__paletteWorkbench;
    delete globalThis.__paletteApi;
    delete globalThis.__paletteQuery;
  });
  const sources = scope.run(() => usePaletteSources({
    open, projectId: ref('project_local'), host, processId: ref(null), query: ref(''), searchEnabled: ref(false)
  }));
  await nextTick();
  assert.equal(sources.readProjectId.value, 'alpha:project_remote');
  assert.ok(pending.has('alpha:project_remote'), 'alpha starts its read');

  host.value = 'beta';
  await nextTick();
  assert.equal(sources.readProjectId.value, 'beta:project_remote');
  assert.deepEqual(sources.conversationCommands.value, [], 'alpha rows disappear before beta answers');
  assert.ok(pending.has('beta:project_remote'), 'beta starts its own read');

  const conversation = (id, title) => ({
    id, provider: 'claude', projectId: 'project_local', providerConversationId: 'native', title,
    messageCount: 2, updatedAt: '2026-12-04T11:55:00Z', importedAt: '2026-12-04T11:00:00Z'
  });
  pending.get('alpha:project_remote')({ conversations: [conversation('alpha:conversation_1', 'Alpha')] });
  await nextTick();
  assert.deepEqual(sources.conversationCommands.value, [], 'a late alpha reply cannot win');

  pending.get('beta:project_remote')({ conversations: [conversation('beta:conversation_1', 'Beta')] });
  await nextTick();
  assert.deepEqual(sources.conversationCommands.value.map((row) => row.id), ['history:resume:beta:conversation_1']);
  assert.equal(sources.conversationCommands.value[0].params.project_id, 'beta:project_remote');
  assert.equal(sources.conversationCommands.value[0].params.navigation_project_id, 'project_local');
  assert.equal(sources.conversationCommands.value[0].params.read_context_key, 'project_local\0beta:project_remote');
});

test('a peer disconnect keeps an unrelated local form draft', async t => {
  const { usePaletteSources } = await loadPaletteSources();
  const mounted = await mountPaletteAtHistory(usePaletteSources, [{ path: '/projects/project_local/history', query: { host: 'alpha' } }]);
  try {
    await mounted.palette.runCommand({ id: 'spawn:process', label: 'New process…', group: 'create', kind: 'backend', input: { type: 'process-form', title: 'New process', placeholder: 'Command' } });
    await nextTick();
    assert.equal(mounted.palette.page.value?.title, 'New process', 'the local form opens');
    mounted.palette.query.value = 'pnpm dev';

    // The explicit host stops mapping to a linked project, as after a peer
    // disconnect. That changes the read context, but not this local form.
    const project = mounted.workbench.projects.value[0];
    mounted.workbench.projects.value = [{ ...project, project: { ...project.project, remotes: [] } }];
    await settle();

    assert.equal(mounted.palette.page.value?.title, 'New process', 'the unrelated form survives');
    assert.equal(mounted.palette.query.value, 'pnpm dev', 'the local draft survives');
    assert.equal(mounted.palette.pages.value.length, 1);
  } finally {
    mounted.stop();
  }
});

test('host-only Back while a conversation menu is open drops stale actions', async t => {
  const { usePaletteSources } = await loadPaletteSources();
  const cases = [
    {
      name: 'alpha to beta',
      entries: [
        { path: '/projects/project_local/history', query: { host: 'beta' } },
        { path: '/projects/project_local/history', query: { host: 'alpha' } }
      ],
      title: 'Alpha'
    },
    {
      name: 'local to beta',
      entries: [
        { path: '/projects/project_local/history', query: { host: 'beta' } },
        { path: '/projects/project_local/history' }
      ],
      title: 'Local'
    }
  ];
  for (const entry of cases) {
    const mounted = await mountPaletteAtHistory(usePaletteSources, entry.entries);
    try {
      await mounted.palette.runCommand({ id: 'page:conversations', label: 'Resume conversation…', group: 'create', kind: 'page' });
      await settle();
      const conversation = mounted.palette.visibleRows.value.find(row => row.command.id.startsWith('history:resume:'))?.command;
      assert.ok(conversation, `${entry.name}: the conversations page lists a row`);
      mounted.palette.openPage(conversation);
      await nextTick();
      assert.equal(mounted.palette.page.value?.title, entry.title, `${entry.name}: the actions page names the conversation`);
      const [staleResume, staleOpen] = mounted.palette.page.value.commands;
      historyResumes.length = 0;

      const navigated = new Promise((resolve) => { const remove = mounted.router.afterEach(() => { remove(); resolve(); }); });
      mounted.router.back();
      await navigated;
      await settle();
      assert.equal(mounted.router.currentRoute.value.query.host, 'beta', `${entry.name}: Back changes only the host`);
      assert.equal(mounted.palette.page.value, null, `${entry.name}: the nested page closes`);

      mounted.palette.error.value = '';
      await mounted.palette.runCommand(staleResume);
      await settle();
      assert.equal(mounted.palette.error.value, 'That conversation belongs to another project.', `${entry.name}: stale Resume is refused`);

      mounted.palette.error.value = '';
      await mounted.palette.runCommand(staleOpen);
      await settle();
      assert.equal(mounted.palette.error.value, 'That conversation belongs to another project.', `${entry.name}: stale Open is refused`);

      assert.deepEqual(mounted.runs, [], `${entry.name}: no backend dispatch`);
      assert.deepEqual(historyResumes, [], `${entry.name}: no history resume`);
      assert.deepEqual(mounted.openTargets, [], `${entry.name}: no combine navigation`);
      assert.deepEqual(mounted.navigated, [], `${entry.name}: no palette navigation`);
      assert.equal(mounted.router.currentRoute.value.query.host, 'beta', `${entry.name}: no host navigation from a stale action`);
    } finally {
      mounted.stop();
    }
  }
});

test('Agent launches from the palette use optimistic onLaunch and close immediately', async t => {
  const launched = [];
  const runs = [];
  const scope = effectScope();
  t.after(() => scope.stop());
  const project = { project: { id: 'p', name: 'Project', path: '/tmp/project' }, projectSessions: [], processes: [], worktrees: [], timers: [] };
  const customDeps = {
    ...dependencies,
    useWorkbench: () => ({ revision: ref(1), lifecycleRevision: ref(1), projects: ref([project]), harnesses: ref([{ harness: 'claude', status: 'available' }]), archivedSessions: ref(new Map()), assistantProject: ref(null), botProjects: ref([]) })
  };
  const palette = scope.run(() => setup(...Object.values(customDeps),
    () => ({ context: { active_project_id: 'p', active_terminal_id: null, active_tab: 'agents' }, onLaunch: input => launched.push(input) }), () => ref(false),
    { close: () => {}, patterm: { commandsList: () => new Promise(() => {}), commandsRun: async payload => { runs.push(payload); return {}; } } }));
  palette.open.value = true;
  await nextTick();

  // Workbench commands are available synchronously even while commandsList is still pending.
  const spawn = palette.visibleRows.value.find(row => row.command.id === 'spawn:agent:claude');
  assert.ok(spawn, 'Workbench commands render immediately without waiting for commandsList');
  const openRowCount = palette.visibleRows.value.length;
  await palette.runCommand(spawn.command);
  assert.equal(palette.open.value, false);
  assert.equal(palette.visibleRows.value.length, openRowCount, 'Closing keeps rendered rows until exit animation unmounts');
  assert.deepEqual(runs, []);
  assert.deepEqual(launched, [{ projectId: 'p', targetProjectId: 'p', harness: 'claude' }]);
});
