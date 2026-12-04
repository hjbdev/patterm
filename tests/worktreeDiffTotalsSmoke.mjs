import assert from 'node:assert/strict';
import fs from 'node:fs';
import { test } from 'node:test';
import ts from 'typescript';
import * as vue from 'vue';

// Exercise the actual diff totals composable with a controlled server.
const source = fs.readFileSync(new URL('../resources/js/Composables/useWorktreeDiff.ts', import.meta.url), 'utf8');
const { outputText } = ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } });

function load() {
  const reads = [];
  const read = (name, args) => new Promise((resolve) => reads.push({ name, args, resolve }));
  const window = { patterm: { call: read } };
  // Local worktrees read through the typed API; paired hosts' through the bridge.
  const worktreesApi = { diff: (worktreeId, scope) => read('diff_current', { worktree_id: worktreeId, scope }) };
  const document = { visibilityState: 'visible', addEventListener() {}, removeEventListener() {} };
  const teardown = [];
  const modules = { vue: { ...vue, onMounted: () => {}, onBeforeUnmount: (callback) => teardown.push(callback) }, '../lib/worktreeDiff': {}, '../api/client': { worktreesApi } };
  const exports = {};
  new Function('exports', 'require', 'window', 'document', 'localStorage', outputText)(exports, (name) => modules[name], window, document, { getItem: () => null, setItem() {} });
  return { useWorktreeDiffTotals: exports.useWorktreeDiffTotals, reads, unmount: () => teardown.splice(0).forEach((callback) => callback()) };
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
const totals = (files) => ({ totals: { files, additions: files, deletions: 0 } });

test('switching back to fresh totals reads nothing, and a slower read for the previous worktree cannot replace them', async () => {
  const { useWorktreeDiffTotals, reads, unmount } = load();
  const ids = vue.ref(['B']);
  const scope = vue.effectScope();
  const { states } = scope.run(() => useWorktreeDiffTotals(ids));
  await settle();
  reads.shift().resolve(totals(2));
  await settle();
  assert.equal(states.value.get('B')?.totals?.files, 2);
  ids.value = ['A'];
  await vue.nextTick();
  const slowA = reads.shift();
  assert.equal(slowA.args.worktree_id, 'A');
  ids.value = ['B'];
  await vue.nextTick();
  assert.equal(reads.length, 0, 'totals read moments ago are shown without running git');
  assert.equal(states.value.get('B')?.totals?.files, 2);
  slowA.resolve(totals(9));
  await settle();
  assert.deepEqual([...states.value.keys()], ['B'], "the previous worktree's late read does not replace them");
  // Unmounting stops the poll, so the test doesn't wait on its timer.
  unmount();
  scope.stop();
});
