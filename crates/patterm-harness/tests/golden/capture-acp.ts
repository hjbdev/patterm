// Captures the Antigravity (ACP) projection goldens from the TypeScript host
// and service. For each fixture in tests/fixtures/acp, it starts the real ACP
// Integrated host in-process against fake-agy.mjs, sends the fixture's
// prompts, waits for each turn's `mark-<n>` title, then reads the snapshot,
// and older pages while it has a cursor, through AcpProviderService and the
// client normalisers, the path a browser's transcript takes. Every fixture
// is synthetic: the repository is public. From the repository root, after
// `pnpm install`:
//
//   pnpm exec tsc -p crates/patterm-harness/tests/golden/tsconfig.json
//   node dist/harness-goldens/crates/patterm-harness/tests/golden/capture-acp.js
//   rm -r dist/harness-goldens
//
// The Rust side, tests/acp_projection.rs, normalises its snapshot with the
// same rules as `normalise` below.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { startAcpHostSession } from '../../../../app/Runtime/AcpIntegratedHost';
import { AcpProviderService } from '../../../../app/Services/AcpProviderService';
import { callIntegratedHost } from '../../../../app/Services/IntegratedHostLauncher';
import type { DatabaseService } from '../../../../app/Services/DatabaseService';
import { normaliseForms, normalisePermissions, normaliseTasks, normaliseUsage } from '../../../../app/Services/TranscriptProjection';

type Json = Record<string, unknown>;

// Run from the repository root.
const crate = path.resolve('crates/patterm-harness');
const fixtures = path.join(crate, 'tests/fixtures/acp');
const fake = path.join(crate, 'tests/golden/fake-agy.mjs');
const promptId = (index: number) => `00000000-0000-4000-8000-${String(index + 1).padStart(12, '0')}`;

const TIMES = new Set(['createdAt', 'completedAt', 'observedAt', 'lastModelActivityAt', 'lastTurnBoundaryAt']);
const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;

function record(value: unknown): Json {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Json : {};
}

// Times and random ids differ run to run; empty fields are omitted on one
// side and present on the other. Rows Patterm adds with random ids
// (chunks, notices) and cursors, which carry the host's random id, are
// masked; the order of rows still shows.
function normalise(value: unknown, key = ''): unknown {
  if (Array.isArray(value)) return value.map((item) => normalise(item));
  if (value && typeof value === 'object') {
    const out: Json = {};
    for (const [name, item] of Object.entries(value)) {
      if (item === undefined || item === null) continue;
      if (Array.isArray(item) && item.length === 0 && name === 'attachments') continue;
      out[name] = normalise(item, name);
    }
    return out;
  }
  if (TIMES.has(key) && typeof value === 'string') return '<time>';
  if (key === 'version' && typeof value === 'string') return '<version>';
  if ((key === 'id' || key === 'cursor' || key === 'historyCursor') && typeof value === 'string') return value.replace(UUID, '<uuid>');
  return value;
}

async function waitFor<T>(read: () => Promise<T | undefined>, what: string): Promise<T> {
  for (let attempt = 0; attempt < 500; attempt++) {
    const value = await read().catch(() => undefined);
    if (value !== undefined) return value;
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  throw new Error(`Timed out waiting for ${what}`);
}

async function capture(name: string): Promise<void> {
  const fixturePath = path.join(fixtures, `${name}.json`);
  const fixture = JSON.parse(fs.readFileSync(fixturePath, 'utf8')) as {
    sessionId: string; turns: Array<{ prompt: string }>; mcpServers: unknown[]; task_files?: Record<string, unknown>; task_outputs?: string[];
  };
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-acp-golden-'));
  // The host reads agy's private files under the home directory; keep it
  // in the scratch directory.
  process.env.HOME = scratch;
  const cwd = path.join(scratch, 'work');
  const run = path.join(scratch, 'run');
  for (const directory of [cwd, run]) fs.mkdirSync(directory, { recursive: true });
  const socketPath = path.join(run, 'host.sock');
  const configPath = path.join(run, 'host.json');
  fs.writeFileSync(configPath, JSON.stringify({
    socketPath, settingsDirectory: path.join(run, 'settings'), executable: fake, cwd, resumeId: null,
    context: 'Synthetic context', model: null, reasoning: null, mcpServers: fixture.mcpServers,
    imageDirectory: path.join(scratch, 'images')
  }));
  const env = { ...process.env, HOME: scratch, PATTERM_GOLDEN_FIXTURE: fixturePath };
  const session = startAcpHostSession(configPath, env);
  try {
    const controls = async () => record(await callIntegratedHost(socketPath, 'controls', {}));
    await waitFor(async () => (record(await callIntegratedHost(socketPath, 'conversation', {})).status === 'idle' ? true : undefined), 'the host');
    for (const [index, turn] of fixture.turns.entries()) {
      await callIntegratedHost(socketPath, 'prompt', {
        prompt: [{ type: 'text', text: turn.prompt }], text: turn.prompt, clientMessageId: promptId(index), attachments: []
      });
      await waitFor(async () => ((await controls()).title === `mark-${index + 1}` ? true : undefined), `turn ${index + 1}`);
    }
    // Let the host's deferred end-of-turn status settle.
    await new Promise((resolve) => setTimeout(resolve, 50));
    const runtimeState = JSON.stringify({ hostKind: 'acp-host', socketPath, pid: null, configPath });
    const database = { connection: { prepare: () => ({
      get: () => ({ argv: null, runtime_state: runtimeState, session_id: 'session_1', resume_id: fixture.sessionId }),
      all: () => []
    }) } } as unknown as DatabaseService;
    const service = new AcpProviderService(database, run, process.execPath, env);
    const snapshot = record(await service.conversation('process_1'));
    const serviceControls = await service.controls('process_1');
    const first = typeof record(snapshot.history_cursor).next === 'string' ? record(snapshot.history_cursor).next as string : undefined;
    let cursor = first ?? null;
    const older: unknown[] = [];
    while (cursor) {
      const page = record(await service.olderMessages('process_1', cursor));
      older.push({ messages: record(page.messages).data, ...(page.cursor ? { cursor: page.cursor } : {}) });
      cursor = typeof page.cursor === 'string' ? page.cursor : null;
    }
    // Task files, under `$BRAIN`, go in after the snapshot so the host's
    // trackers cannot change it. A string is written as is, a list as
    // JSONL, anything else as JSON.
    const brain = path.join(scratch, '.gemini', 'antigravity-cli', 'brain');
    for (const [name, content] of Object.entries(fixture.task_files ?? {})) {
      const file = path.join(brain, ...name.split('/').slice(1));
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, typeof content === 'string' ? content : Array.isArray(content) ? content.map((line) => `${JSON.stringify(line)}\n`).join('') : JSON.stringify(content));
    }
    const taskOutputs: Json = {};
    for (const taskId of fixture.task_outputs ?? []) {
      taskOutputs[taskId] = await service.taskOutput('process_1', taskId, null, null).catch((error: Error) => ({ error: error.message }));
    }
    // The client always says whether a task can be stopped; Rust omits false.
    const tasks = normaliseTasks(snapshot.tasks).map(({ stoppable, ...task }) => (stoppable ? { ...task, stoppable } : task));
    const golden = record(normalise({
      status: snapshot.status,
      statusDetail: snapshot.status_detail,
      messages: record(snapshot.messages).data,
      historyCursor: first,
      permissions: normalisePermissions(snapshot.permissions),
      forms: normaliseForms(snapshot.forms),
      usage: normaliseUsage(snapshot.usage),
      tasks,
      controls: { ...serviceControls, revision: '<revision>' },
      lastTurnBoundaryAt: snapshot.last_turn_boundary_at,
      older,
      ...(fixture.task_outputs ? { taskOutputs } : {})
    }));
    const empty = (value: unknown) => Array.isArray(value) && value.length === 0;
    const trimmed = Object.fromEntries(Object.entries(golden).filter(([, value]) => !empty(value)));
    fs.writeFileSync(path.join(fixtures, `${name}.golden.json`), `${JSON.stringify(trimmed, null, 2)}\n`);
    console.log(`captured ${name}`);
  } finally {
    await session.stop().catch(() => undefined);
    fs.rmSync(scratch, { recursive: true, force: true });
  }
}

async function main(): Promise<void> {
  const names = fs.readdirSync(fixtures).filter((file) => file.endsWith('.json') && !file.endsWith('.golden.json')).map((file) => file.slice(0, -5)).sort();
  for (const name of names) await capture(name);
  process.exit(0);
}

void main();
