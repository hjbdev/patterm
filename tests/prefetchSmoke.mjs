import assert from 'node:assert/strict';
import fs from 'node:fs';
import { test } from 'node:test';
import ts from 'typescript';
import * as vue from 'vue';
import { cachedConversation, forgetConversation, hasCachedConversation, rememberConversation, snapshotHistoryCursor } from '../dist/tests/app/Services/TranscriptProjection.js';
import { archiveTranscript } from '../dist/tests/resources/js/lib/historyTranscript.js';
import * as agentApi from '../dist/tests/resources/js/lib/agentConversation.js';

// Exercise the actual prefetch module with a stub workbench, browser and
// network, and the real conversation cache.
const source = fs.readFileSync(new URL('../resources/js/lib/prefetch.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } });

function load({ connection = undefined, runtime = 'browser', touch = false, preference = null, visible = true } = {}) {
  const storage = new Map(preference ? [['patterm.prefetch.conversations', preference]] : []);
  const calls = [];
  const contextReads = [];
  const projects = vue.ref([]);
  const document = { visibilityState: visible ? 'visible' : 'hidden', listeners: [], addEventListener(_name, listener) { this.listeners.push(listener); } };
  const globals = {
    window: { patterm: { runtime, call: (name, args) => new Promise((resolve) => calls.push({ name, args, resolve })) } },
    navigator: connection ? { connection } : {},
    document,
    localStorage: { getItem: (key) => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value) },
    matchMedia: () => ({ matches: touch }),
    PerformanceObserver: undefined
  };
  const previews = {};
  const code = fs.readFileSync(new URL('../resources/js/lib/threadPreview.ts', import.meta.url), 'utf8');
  new Function('exports', 'sessionStorage', ts.transpileModule(code, {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS }
  }).outputText)(previews, { ...globals.localStorage, removeItem: key => storage.delete(key) });
  const modules = {
    vue,
    '../Composables/useWorkbench': { useWorkbench: () => ({ projects, lifecycleRevision: vue.ref(0), loaded: vue.ref(true) }) },
    './historyTranscript': { archiveTranscript },
    './threadPreview': previews,
    // The adapter reads `window` when called.
    './agentConversation': { readConversation: (...args) => { globalThis.window = globals.window; return agentApi.readConversation(...args); } },
    './integratedConversation': { hasCachedConversation, rememberConversation, snapshotHistoryCursor, normaliseConversation: (value) => ({ messages: value.messages ?? [], permissions: [], questions: [], forms: [], usage: null, tasks: [], queue: [] }) },
    './projectContext': {
      contextRead: (name, projectId, args) => new Promise((resolve) => contextReads.push({ name, projectId, args, resolve })),
      projectContextVersion: () => 'v'
    }
  };
  const exports = {};
  new Function('exports', 'require', ...Object.keys(globals), outputText)(exports, (name) => modules[name], ...Object.values(globals));
  return { prefetch: exports, previews, calls, contextReads, projects, document, storage };
}

// The queue runs on zero-delay timers, which fire in the order they were set. Waiting
// for turns rather than a fixed time holds however slow the machine is.
const settle = async () => {
  for (let turn = 0; turn < 5; turn++) await new Promise((resolve) => setTimeout(resolve, 0));
};
const session = (id) => ({ id, processId: `process_${id}`, exitedAt: null });
const project = (id, sessions) => ({ project: { id }, projectSessions: sessions, processes: [], worktrees: [], timers: [] });

test('link classes follow the connection', () => {
  assert.equal(load({ runtime: 'desktop', connection: { saveData: true } }).prefetch.linkClass(), 'fast', 'the desktop app is always fast');
  assert.equal(load({ connection: { saveData: true } }).prefetch.linkClass(), 'slow');
  assert.equal(load({ connection: { effectiveType: '2g' } }).prefetch.linkClass(), 'slow');
  assert.equal(load({ connection: { rtt: 400 } }).prefetch.linkClass(), 'slow');
  assert.equal(load({ connection: { type: 'cellular', rtt: 50 } }).prefetch.linkClass(), 'cellular');
  assert.equal(load({ connection: { type: 'wifi', rtt: 50 } }).prefetch.linkClass(), 'fast');
  assert.equal(load({ touch: true }).prefetch.linkClass(), 'cellular', 'a phone that reports nothing is treated as on mobile data');
  assert.equal(load({}).prefetch.linkClass(), 'fast');
});

test('the preference is stored per device and defaults to automatic', () => {
  const { prefetch, storage } = load({});
  assert.equal(prefetch.prefetchPreference(), 'auto');
  prefetch.setPrefetchPreference('never');
  assert.equal(storage.get('patterm.prefetch.conversations'), 'never');
  assert.equal(prefetch.prefetchPreference(), 'never');
});

test('reload previews keep only text, isolate sessions and clear on opt-out', () => {
  const { prefetch, previews } = load({});
  const row = { id: 'm', role: 'assistant', kind: 'text', text: 'recent' };
  previews.savePreview('one', [
    { ...row, tool: { result: 'private' } },
    { ...row, delivery: { state: 'uncertain' } },
    { ...row, kind: 'reasoning' },
    { ...row, attachments: [{ path: '/private' }] }
  ]);
  assert.deepEqual(previews.previewRows('one'), [row]);
  assert.deepEqual(previews.previewRows('two'), []);
  prefetch.setPrefetchPreference('never');
  assert.deepEqual(previews.previewRows('one'), []);
});

test('at most two reads run at once, the pointer first, and none while hidden', async () => {
  const hidden = load({ visible: false, preference: 'never' });
  hidden.projects.value = [project('p', [session('a')])];
  hidden.prefetch.prefetchProject('p', hidden.prefetch.Tier.Current);
  await settle();
  assert.equal(hidden.contextReads.length, 0, 'a hidden tab reads nothing');

  const { prefetch, contextReads, projects } = load({ preference: 'never' });
  projects.value = [project('p', ['a', 'b', 'c'].map((id) => session(id))), project('q', [session('urgent')])];
  prefetch.prefetchProject('p', prefetch.Tier.Other);
  prefetch.prefetchTab(session('elsewhere'));
  await settle();
  assert.deepEqual(contextReads.map((read) => read.args.session_id), ['a', 'b']);
  assert.deepEqual(contextReads[0].args, { session_id: 'a', limit: 100 }, 'the panel’s own arguments, so it finds the read cached');
  prefetch.prefetchSession('q', session('urgent'), prefetch.Tier.Intent);
  contextReads[0].resolve();
  await settle();
  assert.equal(contextReads[2].args.session_id, 'urgent', 'what the pointer is on goes ahead of the queue');
  assert.ok(!contextReads.some((read) => read.args.session_id === 'elsewhere'), 'a tab no project lists reads nothing');
  prefetch.prefetchTab(session('c'));
  contextReads.slice(0, 3).forEach((read) => read.resolve());
  await settle();
  assert.ok(contextReads.some((read) => read.args.session_id === 'c' && read.projectId === 'p'), 'a tab reads against the project that lists it');
});

test('conversations prefetch on fast links, not on slow ones or when turned off', async () => {
  const fast = load({ connection: { type: 'wifi', rtt: 40 } });
  fast.projects.value = [project('p', [session('a')])];
  fast.prefetch.prefetchSession('p', session('a'), fast.prefetch.Tier.Other);
  await settle();
  assert.deepEqual(fast.calls.map((call) => [call.name, call.args]), [['integrated_get', { process_id: 'process_a', transcript_only: true }]], 'without the command and model lists');

  const slow = load({ connection: { saveData: true } });
  slow.projects.value = [project('p', [session('a')])];
  slow.prefetch.prefetchSession('p', session('a'), slow.prefetch.Tier.Intent);
  await settle();
  assert.equal(slow.calls.length, 0, 'data saver reads no conversation');

  const off = load({ preference: 'never' });
  off.projects.value = [project('p', [session('a')])];
  off.prefetch.prefetchSession('p', session('a'), off.prefetch.Tier.Intent);
  await settle();
  assert.equal(off.calls.length, 0);

  const forced = load({ connection: { saveData: true }, preference: 'always' });
  forced.projects.value = [project('p', [session('a')])];
  forced.prefetch.prefetchSession('p', session('a'), forced.prefetch.Tier.Other);
  await settle();
  assert.equal(forced.calls.length, 1, 'Always reads conversations on any link');
});

test('on mobile data only the hovered or open project’s conversations prefetch, each once', async () => {
  const { prefetch, calls, contextReads, projects } = load({ connection: { type: 'cellular', rtt: 60 } });
  projects.value = [project('other', [session('x'), session('y')])];
  // Context reads finish at once here, so they never hold the two slots.
  const finishContext = async () => { await settle(); contextReads.splice(0).forEach((read) => read.resolve()); await settle(); };
  prefetch.prefetchSession('other', session('x'), prefetch.Tier.Other);
  await finishContext();
  await settle();
  assert.equal(calls.length, 0, 'another project in the background reads no conversation');
  prefetch.prefetchSession('other', session('y'), prefetch.Tier.Intent);
  await finishContext();
  assert.equal(calls.length, 1, 'the pointer on it does');
  forgetConversation();
  calls[0].resolve({ messages: [], provider: 'claude' });
  await settle();
  forgetConversation('process_y');
  prefetch.prefetchSession('other', session('y'), prefetch.Tier.Intent);
  await finishContext();
  assert.equal(calls.length, 1, 'once per window');
});

test('a read-ahead conversation fills the cache without evicting opened ones', async () => {
  forgetConversation();
  const entry = { messages: [], permissions: [], questions: [], forms: [], usage: null, tasks: [], queue: [], controls: { selectors: [], commands: [] }, provider: null, streaming: false, historyTruncated: false, historyUnavailable: false, historyCursor: null, historyLoaded: false };
  for (let index = 0; index < 8; index++) rememberConversation(`opened_${index}`, entry);
  rememberConversation('ahead', entry, { evict: false });
  assert.equal(cachedConversation('ahead'), undefined, 'no room, so it is dropped');
  assert.ok(cachedConversation('opened_0'), 'the oldest opened conversation stays');
  forgetConversation('opened_1');
  const { prefetch, calls, projects } = load({ runtime: 'desktop' });
  projects.value = [project('p', [session('z')])];
  prefetch.prefetchSession('p', session('z'), prefetch.Tier.Other);
  await settle();
  calls[0].resolve({ messages: [{ id: 'm' }], provider: 'codex', streaming: true, history_truncated: true, history_cursor: { next: 'c1' } });
  await settle();
  const cached = cachedConversation('process_z');
  assert.equal(cached?.provider, 'codex');
  assert.equal(cached?.historyCursor, 'c1');
  assert.equal(cached?.streaming, true);
  // Hibernated sessions return archived_messages instead of live messages;
  // prefetch must cache those rows rather than an empty transcript.
  forgetConversation('process_z');
  prefetch.prefetchSession('p', session('z'), prefetch.Tier.Other);
  await settle();
  calls[1].resolve({
    messages: [],
    archived_messages: [{ id: 'a1', role: 'assistant', kind: 'message', text: 'saved reply', createdAt: '2026-11-24T12:00:00.000Z', metadata: null, media: [] }],
    provider: 'claude',
    streaming: false,
    history_truncated: true,
    history_cursor: 'archive:1'
  });
  await settle();
  const hibernated = cachedConversation('process_z');
  assert.equal(hibernated?.messages.length, 1);
  assert.equal(hibernated?.messages[0]?.text, 'saved reply');
  assert.equal(hibernated?.historyCursor, 'archive:1');
  forgetConversation();
});

test('a queued read checks again before it runs: Never, an ended agent, and the budget', async () => {
  const { prefetch, calls, contextReads, projects, document, storage } = load({ connection: { type: 'cellular', rtt: 60 }, visible: false });
  projects.value = [project('p', ['a', 'b'].map((id) => session(id)))];
  prefetch.prefetchProject('p', prefetch.Tier.Intent);
  // While hidden, the user turns conversations off and agent b ends.
  storage.set('patterm.prefetch.conversations', 'never');
  projects.value = [project('p', [session('a')])];
  document.visibilityState = 'visible';
  prefetch.prefetchProject('p', prefetch.Tier.Other);
  await settle();
  assert.deepEqual(contextReads.map((read) => read.args.session_id), ['a'], 'the ended agent is not read');
  assert.equal(calls.length, 0, 'Never applies to reads already queued');
});

test('reads started together count against the budget before they finish', async () => {
  const { prefetch, calls, contextReads, projects } = load({ connection: { type: 'cellular', rtt: 60 } });
  // 30 conversations in the open project, far over the 2 MB mobile budget at
  // the 100 KB each counted while in flight.
  const sessions = Array.from({ length: 30 }, (_, index) => session(`s${index}`));
  projects.value = [project('p', sessions)];
  for (const item of sessions) prefetch.prefetchSession('p', item, prefetch.Tier.Intent);
  for (let round = 0; round < 40; round++) {
    await settle();
    contextReads.splice(0).forEach((read) => read.resolve());
    // Each conversation is 300 KB, so the 2 MB budget allows about seven.
    calls.forEach((call) => { if (!call.done) { call.done = true; call.resolve({ messages: ['x'.repeat(300_000)] }); } });
  }
  assert.ok(calls.length >= 2 && calls.length <= 8, `about the budget's worth of reads, not all 30 (${calls.length})`);
});

test("a paired host's conversations are never read ahead, and a hovered tab past the sweep cap still is", async () => {
  const { prefetch, calls, contextReads, projects } = load({ runtime: 'desktop' });
  const remote = { id: 'workstation:session_r', processId: 'workstation:process_r', exitedAt: null };
  // 13 newer live sessions push the oldest past the 12-session sweep cap.
  const sessions = Array.from({ length: 13 }, (_, index) => session(`t${index}`));
  projects.value = [project('p', [remote, ...sessions])];
  prefetch.prefetchTab(remote);
  prefetch.prefetchTab(sessions[0]);
  const read = [];
  for (let round = 0; round < 6; round++) {
    await settle();
    for (const entry of contextReads.splice(0)) { read.push(entry.args.session_id); entry.resolve(); }
    for (const call of calls) { if (!call.done) { call.done = true; call.resolve({ messages: [], provider: 'claude' }); } }
  }
  assert.ok(!calls.some((call) => call.args.process_id === 'workstation:process_r'), 'no integrated_get to a paired host');
  assert.ok(read.includes('t0'), 'the hovered tab past the cap is read');
  assert.ok(read.includes('workstation:session_r'), "the paired host's context still is");
});
