#!/usr/bin/env node
// Run checks or a composed suite, preparing each build once and using Node's
// process-isolated test runner for the independent smoke test files.
import { execSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import { run } from 'node:test';
import { spec } from 'node:test/reporters';

const { scripts } = JSON.parse(fs.readFileSync('package.json', 'utf8'));
const preparation = new Set();
const files = new Set();

// Schedule the slowest smoke test files first (longest-processing-time-first)
// so fast tests fill the other workers instead of leaving a long serial tail.
const SLOW_FIRST = new Map([
  'dist/tests/tests/openCodeServerSmoke.js',
  'dist/tests/tests/acpProviderSmoke.js',
  'dist/tests/tests/codexAppServerSmoke.js',
  'dist/tests/tests/claudeReconnectSmoke.js',
  'dist/tests/tests/webServerSmoke.js',
  'dist/tests/tests/crossHostSmoke.js',
  'dist/tests/tests/claudeStreamSmoke.js',
  'dist/tests/tests/terminalSidecarControlsSmoke.js',
  'tests/releaseInstallerSmoke.mjs',
  'tests/nativeTypecheckSmoke.mjs',
  'dist/tests/tests/workbenchReadSmoke.js',
  'tests/tailscaleLauncherSmoke.mjs',
  'dist/tests/tests/secretsSmoke.js',
  'tests/macInstallerSmoke.mjs',
  'dist/tests/tests/idleCompactionSmoke.js',
  'dist/tests/tests/mcpServersSmoke.js',
  'dist/tests/tests/agentResultsSmoke.js',
].map((file, index) => [file, index]));

// Independent preparation steps that can safely execute concurrently.
// collect() expands nested `pnpm run test:*` scripts, so include the expanded
// terminal core test command directly from package.json.
const TERMINAL_CORE_TEST = scripts['test:terminal:core'];
const PARALLEL_PREP = new Set([
  'pnpm run typecheck',
  'pnpm run notices:check',
  'tsc -p tsconfig.tests.json',
  'pnpm run build:mcp',
  'pnpm run build:sidecar',
  ...(TERMINAL_CORE_TEST ? [TERMINAL_CORE_TEST] : []),
]);

// Cargo commands share target/ and its build lock, so chain them in one lane.
const CARGO_PREP = new Set([
  'pnpm run build:sidecar',
  ...(TERMINAL_CORE_TEST ? [TERMINAL_CORE_TEST] : []),
]);

function collect(command) {
  for (const part of command.split(' && ')) {
    const suite = /^pnpm run (test:\S+)$/.exec(part);
    if (suite) {
      if (!scripts[suite[1]]) throw new Error(`Missing check script: ${suite[1]}`);
      collect(scripts[suite[1]]);
      continue;
    }
    const args = part.split(/\s+/);
    if (args.shift() === 'node') {
      if (args[0] === '--test') args.shift();
      if (args.length && args.every(file => /^(dist\/tests\/tests\/|tests\/).+\.(js|mjs)$/.test(file))) {
        for (const file of args) files.add(file);
        continue;
      }
    }
    // Other commands run once before the test files.
    preparation.add(part);
  }
}

function runShellCommand(command) {
  return new Promise((resolve) => {
    const child = spawn(command, { shell: true, stdio: 'inherit' });
    child.on('error', () => resolve(1));
    child.on('exit', (code, signal) => resolve(code ?? (signal ? 1 : 0)));
  });
}

async function runPreparation(steps) {
  if (!steps.length) return;
  if (steps.length > 1 && steps.every((step) => PARALLEL_PREP.has(step))) {
    const cargoLane = steps.filter((step) => CARGO_PREP.has(step));
    const lanes = steps.filter((step) => !CARGO_PREP.has(step)).map((step) => [step]);
    if (cargoLane.length) lanes.push(cargoLane);
    const statuses = await Promise.all(lanes.map(async (lane) => {
      for (const step of lane) {
        const status = await runShellCommand(step);
        if (status !== 0) return status;
      }
      return 0;
    }));
    const failed = statuses.find((status) => status !== 0);
    if (failed !== undefined) process.exit(failed);
    return;
  }
  try {
    execSync(steps.join(' && '), { stdio: 'inherit' });
  } catch (error) {
    process.exit(error.status ?? 1);
  }
}

const selected = process.argv[2] ?? 'check:all';
if (!scripts[selected]) throw new Error(`Missing check script: ${selected}`);
collect(scripts[selected]);
// The notices are the same on every platform, and checking them downloads every
// platform's crates. Linux CI does it once, so Windows CI need not.
if (process.env.CI && process.platform === 'win32') preparation.delete('pnpm run notices:check');
if (!files.size) throw new Error(`No smoke test files found in ${selected}`);
await runPreparation([...preparation]);

const orderedFiles = [...files].sort((a, b) => {
  const rankA = SLOW_FIRST.get(a) ?? Number.MAX_SAFE_INTEGER;
  const rankB = SLOW_FIRST.get(b) ?? Number.MAX_SAFE_INTEGER;
  return rankA - rankB;
});
// Hosted Windows runs did not improve with eight workers; keep its earlier cap.
const workers = process.platform === 'win32' ? 4 : 8;
console.log(`Running ${orderedFiles.length} Node smoke test files with ${workers} workers.`);
// Use node:test's programmatic runner so files execute in slow-first order
// rather than being re-sorted alphabetically by `node --test`.
let failed = false;
const stream = run({ files: orderedFiles, concurrency: workers, execArgv: [] });
stream.on('test:fail', () => {
  failed = true;
});
const reporter = stream.compose(new spec());
reporter.pipe(process.stdout);
await new Promise((resolve, reject) => {
  reporter.on('end', resolve);
  reporter.on('error', reject);
  stream.on('error', reject);
});
process.exitCode = failed ? 1 : 0;
