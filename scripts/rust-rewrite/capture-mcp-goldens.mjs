#!/usr/bin/env node
// Captures the TypeScript server's MCP replies as goldens for the Rust
// server's contract tests.
//
// It builds the TypeScript server and helper into dist/mcp-goldens (inside
// the checkout, so they find node_modules), starts the server on a scratch data directory and home, seeds the
// synthetic projects, processes and sessions below, waits for start-up's
// harness scan and model refresh, then sends each case in
// crates/patterm-server/tests/goldens/mcp/cases.json to its MCP socket and
// writes the cases with their replies to goldens.json beside it. Paths
// under the scratch directory read `<root>`; call timings read 0.
//
// The scratch home holds the synthetic transcripts under goldens/mcp/home,
// with `<root>` filled in, and the server imports them at startup. A
// request names an imported conversation as `<conversation:ID>` and a
// message as `<message:ID:SEQ>`, by the CLI's own conversation ID; replies
// read the same way, with imported files as `<file:NAME>`, and import times
// read `<now>`.
//
//   node scripts/rust-rewrite/capture-mcp-goldens.mjs [--port 48012]
//
// The terminal sidecar must be built first (`mbx build -p patterm-terminal`)
// or named by PATTERM_SIDECAR. A case is
// `{ name, request, setup? }`: `request` is the socket line without
// `version` and `id`, `setup` is SQL run against app.db before it, and
// `files` maps paths under the scratch directory to base64 contents written
// before it.

import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const goldens = path.join(repo, 'crates/patterm-server/tests/goldens/mcp');
const portFlag = process.argv.indexOf('--port');
const port = portFlag >= 0 ? Number(process.argv[portFlag + 1]) : 48012;
const sidecar = process.env.PATTERM_SIDECAR ?? path.join(repo, 'target/debug/patterm-terminal-core');
if (!fs.existsSync(sidecar)) {
  console.error(`No terminal sidecar at ${sidecar}. Run \`mbx build -p patterm-terminal\` or set PATTERM_SIDECAR.`);
  process.exit(1);
}

const build = path.join(repo, 'dist/mcp-goldens');

const bin = (name) => path.join(repo, 'node_modules/.bin', name);
execFileSync(bin('tsc'), ['-p', 'tsconfig.server.json', '--outDir', path.join(build, 'dist/server')], { cwd: repo, stdio: 'inherit' });
// The server serves its client from beside its build; the goldens don't need one.
fs.mkdirSync(path.join(build, 'dist/renderer'), { recursive: true });
fs.writeFileSync(path.join(build, 'dist/renderer/index.html'), '');
execFileSync(bin('esbuild'), ['mcp/shim.ts', '--bundle', '--platform=node', '--format=cjs', `--outfile=${path.join(build, 'mcp/patterm-mcp.js')}`, '--log-level=warning'], { cwd: repo, stdio: 'inherit' });

// The scratch directory is made only once the builds succeed, so a failed
// build leaves nothing behind.
const root = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-mcp-goldens-'));
const data = path.join(root, 'data');
for (const dir of [data, path.join(root, 'home'), path.join(root, 'alpha'), path.join(root, 'beta')]) {
  fs.mkdirSync(dir, { recursive: true });
}
copyHome(path.join(goldens, 'home'), path.join(root, 'home'));
// A synthetic vault key, bytes 1 to 32, so cases can insert secrets sealed
// with it. tests/contract.rs writes the same one.
fs.writeFileSync(path.join(data, 'secrets.key'), JSON.stringify({ version: 1, wrapped: false, key: Buffer.from(Array.from({ length: 32 }, (_, i) => i + 1)).toString('base64') }), { mode: 0o600 });

const server = spawn(process.execPath, [path.join(build, 'dist/server/server/main.js')], {
  cwd: repo,
  env: {
    PATH: process.env.PATH,
    HOME: path.join(root, 'home'),
    PATTERM_DATA_DIR: data,
    PATTERM_PORT: String(port),
    PATTERM_SIDECAR: sidecar,
    PATTERM_MCP_SHIM: path.join(build, 'mcp/patterm-mcp.js'),
    // The server fetches nothing, so model prices stay unset, as in the
    // Rust contract test.
    NODE_USE_ENV_PROXY: '1',
    HTTP_PROXY: 'http://127.0.0.1:9',
    HTTPS_PROXY: 'http://127.0.0.1:9'
  },
  stdio: ['ignore', 'pipe', 'pipe'],
  // Its own process group, so the harness CLIs it probes stop with it.
  detached: true
});
let log = '';
server.stdout.on('data', (chunk) => { log += chunk; });
server.stderr.on('data', (chunk) => { log += chunk; });

// Replies that show imported conversations, whose import times differ
// every run. The transcripts' own times are in 2099.
const HISTORY_TOOLS = new Set(['history_list', 'history_get', 'search_conversation_history']);

const socketPath = path.join(data, 'mcp.sock');
try {
  await waitFor(() => fs.existsSync(socketPath) && log.includes('Patterm listening'), 30_000);
  seed(path.join(data, 'app.db'));
  // Start-up scans for harnesses and refreshes their models in the
  // background; the harness cases replace both, so wait for them first.
  await waitFor(() => startupDiscoveryDone(path.join(data, 'app.db')), 120_000);
  const ids = await importedIds(path.join(data, 'history.db'));
  const cases = JSON.parse(fs.readFileSync(path.join(goldens, 'cases.json'), 'utf8'));
  const captured = [];
  for (const entry of cases) {
    for (const [name, content] of Object.entries(entry.files ?? {})) {
      fs.mkdirSync(path.dirname(path.join(root, name)), { recursive: true });
      fs.writeFileSync(path.join(root, name), Buffer.from(content, 'base64'));
    }
    if (entry.setup) run(path.join(data, 'app.db'), entry.setup);
    const reply = await request(socketPath, JSON.parse(resolveIds(JSON.stringify(entry.request), ids)));
    delete reply.id;
    captured.push({ ...entry, reply: JSON.parse(nameIds(JSON.stringify(reply), ids, HISTORY_TOOLS.has(entry.request?.tool))) });
  }
  const text = JSON.stringify(captured, null, 1).replaceAll(root, '<root>').replace(/"ms": \d+(\.\d+)?/g, '"ms": 0');
  fs.writeFileSync(path.join(goldens, 'goldens.json'), `${text}\n`);
  console.log(`Captured ${captured.length} cases into ${path.relative(repo, path.join(goldens, 'goldens.json'))}.`);
} catch (error) {
  console.error(log);
  throw error;
} finally {
  if (server.exitCode === null) {
    const exited = new Promise((resolve) => server.once('exit', resolve));
    signalGroup('SIGTERM');
    await exited;
  }
  // Harness CLIs the server started may still be writing to the scratch
  // HOME; stop what's left of the group, then remove the directory until
  // nothing puts it back.
  signalGroup('SIGKILL');
  for (let attempt = 0; attempt < 20; attempt += 1) {
    fs.rmSync(root, { recursive: true, force: true });
    await new Promise((resolve) => setTimeout(resolve, 250));
    if (!fs.existsSync(root)) break;
  }
  fs.rmSync(build, { recursive: true, force: true });
}

function signalGroup(signal) {
  try { process.kill(-server.pid, signal); } catch { /* the group is gone */ }
}

// Two workspace projects. Alpha has an orchestrator (Codex, so Patterm's
// code mode) with a Claude child and a running command; Beta has an
// OpenCode agent, which uses its own code mode.
function seed(file) {
  const r = (name) => path.join(root, name);
  run(file, `
    insert into projects (id, name, path, created_at, updated_at, kind) values
      ('project_alpha', 'Alpha', '${r('alpha')}', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
      ('project_beta', 'Beta', '${r('beta')}', '2026-12-01T00:00:01.000Z', '2026-12-01T00:00:01.000Z', 'workspace');
    insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, created_at, updated_at) values
      ('process_10', 'project_alpha', null, 'agent', 'Orchestrator', 'running', '${r('alpha')}', '2026-12-01T01:00:00.000Z', '2026-12-01T01:00:00.000Z'),
      ('process_11', 'project_alpha', 'process_10', 'agent', 'Child', 'running', '${r('alpha')}', '2026-12-01T01:00:01.000Z', '2026-12-01T01:00:01.000Z'),
      ('process_12', 'project_alpha', null, 'command', 'shell', 'running', '${r('alpha')}', '2026-12-01T01:00:02.000Z', '2026-12-01T01:00:02.000Z'),
      ('process_13', 'project_beta', null, 'agent', 'Beta agent', 'running', '${r('beta')}', '2026-12-01T01:00:03.000Z', '2026-12-01T01:00:03.000Z');
    insert into sessions (id, project_id, process_id, harness, session_role, started_at, cwd, mcp_identity, display_name, interface_mode) values
      ('session_orch', 'project_alpha', 'process_10', 'codex', 'orchestrator', '2026-12-01T01:00:00.000Z', '${r('alpha')}', 'identity-orch', 'Orchestrator', 'integrated'),
      ('session_child', 'project_alpha', 'process_11', 'claude', 'child', '2026-12-01T01:00:01.000Z', '${r('alpha')}', 'identity-child', 'Child', 'integrated'),
      ('session_beta', 'project_beta', 'process_13', 'opencode', 'orchestrator', '2026-12-01T01:00:03.000Z', '${r('beta')}', 'identity-beta', 'Beta agent', 'integrated');
  `);
}

function startupDiscoveryDone(file) {
  const db = new DatabaseSync(file);
  try {
    const harnesses = db.prepare('select count(*) as count from harness_installations').get().count;
    const models = db.prepare("select count(*) as count from settings where key = 'harness.models.v1'").get().count;
    return harnesses >= 4 && models > 0;
  } finally {
    db.close();
  }
}

function run(file, sql) {
  const db = new DatabaseSync(file);
  try {
    db.exec(sql);
  } finally {
    db.close();
  }
}

function request(socket, payload) {
  return new Promise((resolve, reject) => {
    const client = net.createConnection(socket);
    let buffer = '';
    client.setEncoding('utf8');
    client.on('connect', () => client.write(`${JSON.stringify({ version: 2, id: 1, ...payload })}\n`));
    client.on('data', (chunk) => {
      buffer += chunk;
      const end = buffer.indexOf('\n');
      if (end >= 0) {
        client.end();
        resolve(JSON.parse(buffer.slice(0, end)));
      }
    });
    client.on('error', reject);
  });
}

function copyHome(from, to) {
  for (const entry of fs.readdirSync(from, { withFileTypes: true })) {
    const source = path.join(from, entry.name);
    const target = path.join(to, entry.name);
    if (entry.isDirectory()) {
      fs.mkdirSync(target, { recursive: true });
      copyHome(source, target);
    } else {
      fs.writeFileSync(target, fs.readFileSync(source, 'utf8').replaceAll('<root>', root));
    }
  }
}

// Waits for the startup import of the synthetic transcripts, then names
// each imported conversation and message by its CLI's IDs.
async function importedIds(file) {
  const expected = 3;
  const settled = () => {
    if (!fs.existsSync(file)) return false;
    const db = new DatabaseSync(file, { readOnly: true });
    try {
      const done = db.prepare(`select count(*) as n from conversation_import_batches where status like 'completed%'`).get().n > 0;
      const running = db.prepare(`select count(*) as n from conversation_import_batches where status = 'running'`).get().n;
      return done && running === 0 && db.prepare('select count(*) as n from conversations').get().n >= expected;
    } catch {
      return false;
    } finally {
      db.close();
    }
  };
  await waitFor(settled, 60_000);
  const db = new DatabaseSync(file, { readOnly: true });
  try {
    const names = new Map();
    for (const row of db.prepare('select id, provider_conversation_id as native from conversations').all()) names.set(row.id, `<conversation:${row.native}>`);
    for (const row of db.prepare('select m.id, c.provider_conversation_id as native, m.seq from conversation_messages m join conversations c on c.id = m.conversation_id').all()) names.set(row.id, `<message:${row.native}:${row.seq}>`);
    for (const row of db.prepare('select id, path from conversation_import_files').all()) names.set(row.id, `<file:${path.basename(row.path)}>`);
    return names;
  } finally {
    db.close();
  }
}

function resolveIds(text, ids) {
  for (const [id, name] of ids) text = text.replaceAll(name, id);
  return text;
}

function nameIds(text, ids, imported) {
  for (const [id, name] of ids) text = text.replaceAll(id, name);
  return imported ? text.replace(/(?!2099)\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, '<now>') : text;
}

async function waitFor(ready, timeout) {
  const deadline = Date.now() + timeout;
  while (!ready()) {
    if (server.exitCode !== null || Date.now() > deadline) throw new Error('the TypeScript server did not start');
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}
