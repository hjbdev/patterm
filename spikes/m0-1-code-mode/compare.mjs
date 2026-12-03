import { closeSync, mkdirSync, openSync, readFileSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { isDeepStrictEqual } from 'node:util';
import { setTimeout as sleep } from 'node:timers/promises';

process.umask(0o077);
const modules = process.env.PATTERM_NODE_MODULES ?? resolve(homedir(), 'Dev/patterm-desktop/node_modules');
const { Host, Runtime } = await import(process.env.PSYCHOSCRIPT_ENTRY ?? `${modules}/psychoscript/dist/index.js`);
const { parse } = await import(`${modules}/.pnpm/acorn@8.16.0/node_modules/acorn/dist/acorn.mjs`);
const bin = process.env.RUST_SPIKE_BIN ?? './target/release/m0-1-code-mode';
const options = new Set(process.argv.slice(2));
const probe = (id, code, rest = {}) => ({ id, code, ...rest });
const probes = [
  probe('echo', 'console.log("start", { a: 2 }); return await patterm.spike_echo({ a: 2 });'),
  probe('async-concurrent', 'return await Promise.all([patterm.spike_echo(), railway.spike_echo({x:1})]);'),
  probe('missing', 'return await patterm.spike_ech({});'),
  probe('missing-nested', 'return await patterm.spike_echo.nested({});'),
  probe('external-missing', 'return await railway.spike_ech({});'),
  probe('external-nested', 'return await railway.spike_echo.nested({});'),
  probe('keys', 'return [Object.keys(patterm).slice(0, 5), Object.keys(railway).slice(0, 5), Object.keys(patterm.spike_echo)];'),
  probe('invalid-args', 'return await patterm.spike_echo(1);'),
  probe('denied', 'return await patterm.spike_denied({});'),
  probe('caught', 'try { await railway.spike_ech({}); } catch (e) { return [e.name, e.message, e.suggestions]; }'),
  probe('translate', 'return await patterm.spike_echo({ f: () => 1, p: Promise.resolve(7), a: [() => 2] });'),
  probe('return-promise', 'return patterm.spike_echo({ a: 1 });'),
  probe('return-undefined', 'return;'),
  probe('cap-below', 'return "x".repeat(127990);'),
  probe('cap-value', 'return "x".repeat(130000);'),
  probe('cap-logs', 'for(let i=0;i<5;i++) console.log("é".repeat(30000)); return 3;'),
  probe('utf16', 'return ["\\ud800", "\\ufffd"];'),
  probe('approval', 'return await patterm.spike_approval({});', { budget_ms: 100 }),
  probe('approval-parallel', 'return await Promise.all([patterm.spike_approval({}), railway.spike_approval_long({})]);', { budget_ms: 100 }),
  probe('preserve-budget', 'await railway.spike_work({}); await patterm.spike_approval({}); return await railway.spike_work({});', { budget_ms: 200 }),
  probe('resume-deadline', 'await patterm.spike_approval({}); return await railway.spike_slow({});', { budget_ms: 100 }),
  probe('ordinary-deadline', 'return await railway.spike_slow({});', { budget_ms: 100 }),
  probe('cpu-deadline', 'while (true) {}', { budget_ms: 100 }),
  probe('cancel-host', 'return await railway.spike_slow({});', { budget_ms: 2000, cancel: true }),
  probe('cancel-approval', 'return await patterm.spike_approval({});', { budget_ms: 2000, cancel: true }),
];

const namespaceNames = (
  'patterm browserbase clickhouse lifeos linear_entrypath linear_popdog nightwatch popdog ' +
  'posthog_entrypath posthog_popdog railway stratbase there_email tldraw torch'
).split(' ');
const catalog = new Map(namespaceNames.map(name => [name, new Set()]));
for (const name of ['patterm', 'railway']) {
  for (const tool of ['spike_echo', 'spike_approval', 'spike_approval_long', 'spike_slow', 'spike_denied', 'spike_work']) {
    catalog.get(name).add(tool);
  }
}

function collectTools(code) {
  let ast;
  try {
    ast = parse(code, { ecmaVersion: 'latest', allowReturnOutsideFunction: true, allowAwaitOutsideFunction: true });
  } catch {
    return;
  }
  function visit(node) {
    if (!node || typeof node !== 'object') return;
    if (node.type === 'MemberExpression' && node.object.type === 'Identifier') {
      const tools = catalog.get(node.object.name);
      const name = node.computed ? node.property.value : node.property.name;
      if (tools && typeof name === 'string') tools.add(name);
    }
    for (const child of Object.values(node)) {
      if (Array.isArray(child)) child.forEach(visit);
      else visit(child);
    }
  }
  visit(ast);
}

function suggestions(target, names) {
  const lower = target.toLowerCase();
  return names.filter(name => name.toLowerCase().includes(lower) || lower.includes(name.toLowerCase())).slice(0, 5);
}

async function run({ id, code, budget_ms = 60_000, cancel = false }, names) {
  const start = performance.now();
  const controller = new AbortController();
  const outer = new AbortController();
  outer.signal.addEventListener('abort', () => controller.abort(outer.signal.reason), { once: true });
  const timedOut = () => controller.abort(new Error(`Code execution timed out after ${budget_ms} ms.`));
  let remaining = budget_ms;
  let activeSince = start;
  let timer = setTimeout(timedOut, remaining);
  let waiting = 0;
  let started = 0;
  let completed = 0;
  let stopped = 0;
  function changeWaiting(change) {
    waiting += change;
    if (change === 1 && waiting === 1) {
      clearTimeout(timer);
      remaining = Math.max(0, remaining - (performance.now() - activeSince));
    } else if (waiting === 0) {
      activeSince = performance.now();
      timer = setTimeout(timedOut, remaining);
    }
  }
  const runtime = Runtime.make({
    limits: { maxOutputBytes: 128_000 },
    translate: { functions: 'drop', promises: 'await' },
    globals: () => Object.fromEntries([...names].map(([server, tools]) => [server, Host.namespace({
      keys: path => path.length === 0 ? tools : [],
      resolve: path => {
        const tool = path[0] ?? '';
        const label = `${server}.${path.join('.')}`;
        if (path.length !== 1) return Host.missing(`${label} is not a tool`, suggestions(tool, tools));
        if (server === 'patterm' && !tools.includes(tool)) {
          return Host.missing(`Unknown Patterm tool ${label}`, suggestions(tool, tools));
        }
        return Host.fn(async (raw, { signal }) => {
          let args = raw[0];
          if (args === undefined) args = {};
          else if (raw.length > 1 || !args || typeof args !== 'object' || Array.isArray(args)) {
            throw Host.fail('InvalidArguments', `${label} expects a single arguments object, e.g. ${label}({ ... })`);
          }
          if (!tools.includes(tool)) throw Host.fail('UnknownTool', `Unknown tool ${label}`, suggestions(tool, tools));
          started++;
          const approve = tool === 'spike_approval' || tool === 'spike_approval_long';
          if (approve) changeWaiting(1);
          try {
            if (tool === 'spike_work') await sleep(120, null, { signal });
            if (approve || tool === 'spike_slow') {
              const delay = tool === 'spike_approval_long' ? 430 : approve ? 250 : 650;
              const work = sleep(delay, null, { signal });
              if (cancel) queueMicrotask(() => outer.abort(new Error('Execution cancelled.')));
              await work;
            }
            if (tool === 'spike_denied') throw Host.fail('PermissionDenied', 'Stub permission denied');
            completed++;
            return { tool: label, args };
          } catch (error) {
            stopped++;
            throw error;
          } finally {
            if (approve) changeWaiting(-1);
          }
        }, { type: 'async' });
      },
    })])),
  });
  let outcome;
  let truncated = false;
  try {
    const result = await runtime.execute(code, { signal: controller.signal });
    truncated = result.truncated ?? false;
    outcome = result.ok
      ? { ok: true, value: result.value, logs: result.logs ?? [], warnings: result.warnings?.map(w => w.message) ?? [] }
      : { ok: false, logs: result.logs ?? [], error: { kind: result.error.kind,
          message: result.error.message, suggestions: result.error.suggestions ?? [] } };
  } catch (error) {
    outcome = { ok: false, logs: [], error: {
      kind: controller.signal.aborted ? 'TimeoutOrCancelled' : 'ExecutionFailure',
      message: controller.signal.reason?.message ?? error.message, suggestions: [],
    }};
  } finally {
    clearTimeout(timer);
  }
  return { id, outcome, truncated, ms: performance.now() - start, started, completed, stopped, waiting };
}

function rust(inputPath) {
  const fd = openSync(inputPath, 'r');
  let child;
  try {
    child = spawnSync(bin, { stdio: [fd, 'pipe', 'pipe'], encoding: 'utf8',
      timeout: 120_000, maxBuffer: 8 * 1024 * 1024 });
  } finally {
    closeSync(fd);
  }
  if (child.status !== 0) throw new Error(`Rust runner failed (status ${child.status}, signal ${child.signal}, ${child.error?.code ?? 'no spawn error'})`);
  return child.stdout.trim().split('\n').map(line => JSON.parse(line));
}

function stats(numbers) {
  const sorted = numbers.toSorted((a, b) => a - b);
  return {
    median: sorted[Math.floor(sorted.length / 2)],
    p95: sorted[Math.ceil(sorted.length * 0.95) - 1],
    mean: sorted.reduce((sum, n) => sum + n, 0) / sorted.length,
  };
}

const comparedFields = ['outcome', 'truncated', 'started', 'completed', 'stopped', 'waiting'];
function differs(a, b) {
  return comparedFields.filter(key => !isDeepStrictEqual(a[key], b[key]));
}

function readRuns(name) {
  return new Map(readFileSync(`corpus/${name}.jsonl`, 'utf8').trim().split('\n').map(line => {
    const row = JSON.parse(line);
    return [row.id, row];
  }));
}

if (options.has('--classify')) {
  const npm = readRuns('npm');
  const rust = readRuns('rust');
  const reference = readRuns('reference');
  if (npm.size !== rust.size || npm.size !== reference.size) throw new Error('Different corpus sizes');
  const groups = {};
  const rows = [];
  for (const [id, baseline] of npm) {
    const rs = rust.get(id);
    const ref = reference.get(id);
    const fields = differs(baseline, rs);
    const referenceFields = differs(rs, ref);
    const scope = id.startsWith('history-') ? 'history' : 'probe';
    const kind = baseline.outcome.error?.kind ?? 'success';
    const category = !referenceFields.length
      ? fields.length ? 'version skew' : 'match'
      : 'investigate reference mismatch';
    rows.push({ id, scope, kind, category, fields, referenceFields });
    const key = [scope, category, fields.length || referenceFields.length ? kind : 'all'].join(' / ');
    groups[key] = (groups[key] ?? 0) + 1;
  }
  writeFileSync('corpus/classified.jsonl', rows.map(row => JSON.stringify(row)).join('\n') + '\n', { mode: 0o600 });
  console.log(JSON.stringify(groups));
  process.exit(0);
}

const fixture = new Map([...catalog].map(([name, tools]) => [name, [...tools]]));
if (options.has('--cold')) {
  const result = await run(probes[0], fixture);
  if (!result.outcome.ok) process.exitCode = 1;
} else {
  mkdirSync('corpus', { recursive: true, mode: 0o700 });
  const history = options.has('--probes-only') ? [] :
    readFileSync('corpus/programs.jsonl', 'utf8').trim().split('\n').map(line => JSON.parse(line));
  for (const { code } of history) collectTools(code);
  const names = new Map([...catalog].map(([name, tools]) => [name, [...tools]]));
  const cases = [...history, ...probes];
  const rustInput = [JSON.stringify([...names]), ...cases.map(row => JSON.stringify(row))].join('\n') + '\n';
  const inputPath = 'corpus/input.jsonl';
  if (!options.has('--reference-only')) writeFileSync(inputPath, rustInput, { mode: 0o600 });
  if (options.has('--input-only')) process.exit(0);
  const rustRuns = options.has('--reference-only') ? [] : rust(inputPath);
  const tsRuns = [];
  for (const row of cases) {
    if (options.has('--trace')) console.error(row.id);
    tsRuns.push(JSON.parse(JSON.stringify(await run(row, names))));
  }
  const target = process.env.PSYCHOSCRIPT_ENTRY ? 'reference' : 'npm';
  writeFileSync(`corpus/${target}.jsonl`, tsRuns.map(row => JSON.stringify(row)).join('\n') + '\n', { mode: 0o600 });
  if (rustRuns.length) {
    writeFileSync('corpus/rust.jsonl', rustRuns.map(row => JSON.stringify(row)).join('\n') + '\n', { mode: 0o600 });
    const mismatches = [];
    let historyMatches = 0;
    for (const [i, ts] of tsRuns.entries()) {
      const rs = rustRuns[i];
      if (rs.id !== ts.id) throw new Error('Output sequence differs');
      const fields = differs(ts, rs);
      if (fields.length) mismatches.push({ id: ts.id, fields });
      else if (i < history.length) historyMatches++;
    }
    const successful = runs => runs.slice(0, history.length).filter(x => x.outcome.ok).length;
    console.log(JSON.stringify({
      history: history.length, historyMatches, npmOk: successful(tsRuns), rustOk: successful(rustRuns),
      historyWithHostCalls: tsRuns.slice(0, history.length).filter(x => x.started > 0).length,
      namespacesWithObservedTools: [...names].filter(([, tools]) => tools.length).length,
      mismatches,
    }));
    if (history.length) {
      console.log(JSON.stringify({
        perProgramMs: {
          npm: stats(tsRuns.slice(0, history.length).map(x => x.ms)),
          rust: stats(rustRuns.slice(0, history.length).map(x => x.ms)),
        },
      }));
    }
    const lifecycle = probes.slice(probes.findIndex(row => row.id === 'approval')).map(({ id }) =>
      [id, ...[tsRuns, rustRuns].map(runs => {
        const { outcome, ms, started, completed, stopped, waiting } = runs.find(x => x.id === id);
        return { result: outcome.ok ? 'ok' : outcome.error.kind, ms, started, completed, stopped, waiting };
      })]);
    console.log(JSON.stringify({ lifecycle }));
    if (options.has('--bench-startup')) {
      const input = JSON.stringify([...fixture]) + '\n' + JSON.stringify(probes[0]) + '\n';
      const coldInput = 'corpus/cold.jsonl';
      writeFileSync(coldInput, input, { mode: 0o600 });
      const startup = { npm: [], rust: [] };
      for (let i = 0; i < 21; i++) {
        const start = performance.now();
        const child = spawnSync(process.execPath, [import.meta.filename, '--cold'], { timeout: 5000 });
        if (child.status !== 0) throw new Error('Cold Node start failed');
        startup.npm.push(performance.now() - start);
        const rustStart = performance.now();
        rust(coldInput);
        startup.rust.push(performance.now() - rustStart);
      }
      console.log(JSON.stringify({ coldFirstResultMs: { npm: stats(startup.npm), rust: stats(startup.rust) } }));
    }
  }
}
