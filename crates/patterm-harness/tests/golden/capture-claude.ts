// Captures the Claude projection goldens from the TypeScript host and
// service. For each fixture in tests/fixtures/claude, it starts the real
// Claude Integrated host in-process against fake-claude.mjs, sends the
// fixture's prompts, waits for each turn's replay, then reads the snapshot
// through ClaudeStreamService and the client normalisers, the path a
// browser's transcript takes. Every fixture is synthetic: the repository is
// public. From the repository root, after `pnpm install`:
//
//   pnpm exec tsc -p crates/patterm-harness/tests/golden/tsconfig.json
//   node dist/harness-goldens/crates/patterm-harness/tests/golden/capture-claude.js
//   rm -r dist/harness-goldens
//
// The Rust side, tests/claude_projection.rs, normalises its snapshot with the
// same rules as `normalise` below.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { startClaudeHostSession } from '../../../../app/Runtime/ClaudeIntegratedHost';
import { ClaudeStreamService } from '../../../../app/Services/ClaudeStreamService';
import { callIntegratedHost } from '../../../../app/Services/IntegratedHostLauncher';
import type { DatabaseService } from '../../../../app/Services/DatabaseService';
import { normaliseGoal } from '../../../../app/Services/IntegratedGoal';
import {
  normaliseForms,
  normalisePermissions,
  normaliseQuestions,
  normaliseTasks,
  normaliseUsage
} from '../../../../app/Services/TranscriptProjection';

type Json = Record<string, unknown>;

// Run from the repository root.
const crate = path.resolve('crates/patterm-harness');
const fixtures = path.join(crate, 'tests/fixtures/claude');
const fake = path.join(crate, 'tests/golden/fake-claude.mjs');
// Fixed, so the goal transcript has a known name and the prompt rows known ids.
const SESSION_ID = '11111111-1111-4111-8111-111111111111';
const promptId = (index: number) => `00000000-0000-4000-8000-${String(index + 1).padStart(12, '0')}`;

const TIMES = new Set(['createdAt', 'completedAt', 'observedAt', 'lastModelActivityAt', 'lastTurnBoundaryAt']);
const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;

function record(value: unknown): Json {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Json : {};
}

// Times and random ids differ run to run; empty fields are omitted on one
// side and present on the other.
function normalise(value: unknown, key = ''): unknown {
  if (Array.isArray(value)) return value.map((item) => normalise(item));
  if (value && typeof value === 'object') {
    const out: Json = {};
    for (const [name, item] of Object.entries(value)) {
      if (item === undefined || item === null) continue;
      out[name] = normalise(item, name);
    }
    return out;
  }
  if (TIMES.has(key) && typeof value === 'string') return '<time>';
  if (key === 'version' && typeof value === 'string') return '<version>';
  if (key === 'id' && typeof value === 'string') return value.replace(UUID, '<uuid>');
  return value;
}

// The host row shape with the client's camelCase times. `tool.output` is
// always the row's text for Claude, and the Rust row has no copy of it.
function row(message: unknown): Json {
  const { created_at, completed_at, tool, ...rest } = record(message);
  const { output: _output, ...toolRest } = record(tool);
  return {
    ...rest,
    ...(tool ? { tool: toolRest } : {}),
    ...(created_at ? { createdAt: created_at } : {}),
    ...(completed_at ? { completedAt: completed_at } : {})
  };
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
    turns: Array<{ prompt: string }>; goal_transcript?: unknown[]; task_files?: Record<string, unknown>; task_outputs?: string[];
  };
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-claude-golden-'));
  const cwd = path.join(scratch, 'work');
  const configDir = path.join(scratch, 'config');
  const run = path.join(scratch, 'run');
  for (const directory of [cwd, configDir, run]) fs.mkdirSync(directory, { recursive: true });
  const socketPath = path.join(run, 'host.sock');
  const configPath = path.join(run, 'host.json');
  const mcpConfigPath = path.join(run, 'host-mcp.json');
  fs.writeFileSync(mcpConfigPath, '{}');
  fs.writeFileSync(configPath, JSON.stringify({
    socketPath, executable: fake, cwd, sessionId: SESSION_ID, resume: false, context: 'Synthetic context',
    mcpConfigPath, imageDirectory: path.join(scratch, 'images')
  }));
  const tmpdir = path.join(scratch, 'tmp');
  const env = { ...process.env, PATTERM_GOLDEN_FIXTURE: fixturePath, CLAUDE_CONFIG_DIR: configDir, CLAUDE_CODE_TMPDIR: tmpdir };
  const session = startClaudeHostSession(configPath, env);
  try {
    const conversation = async () => record(await callIntegratedHost(socketPath, 'conversation', {}));
    const marks = async () => Number(record(record((await conversation()).diagnostics).unhandled).fixture_mark ?? 0);
    await waitFor(async () => (await conversation()).models ? true : undefined, 'the host');
    for (const [index, turn] of fixture.turns.entries()) {
      await callIntegratedHost(socketPath, 'prompt', { text: turn.prompt, clientMessageId: promptId(index) });
      await waitFor(async () => (await marks()) > index ? true : undefined, `turn ${index + 1}`);
    }
    if (fixture.goal_transcript) {
      const directory = path.join(configDir, 'projects', cwd.replace(/[^a-zA-Z0-9]/g, '-'));
      fs.mkdirSync(directory, { recursive: true });
      fs.writeFileSync(path.join(directory, `${SESSION_ID}.jsonl`), fixture.goal_transcript.map((line) => `${JSON.stringify(line)}\n`).join(''));
    }
    // Task files: `$TASKS` is Claude's task directory, `$PROJECTS` its
    // transcripts. A string is written as is, a list as JSONL, else JSON.
    const roots: Record<string, string> = { $TASKS: path.join(tmpdir, `claude-${os.userInfo().uid}`), $PROJECTS: path.join(configDir, 'projects') };
    for (const [name, content] of Object.entries(fixture.task_files ?? {})) {
      const [root, ...rest] = name.split('/');
      const file = path.join(roots[root!]!, ...rest);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, typeof content === 'string' ? content : Array.isArray(content) ? content.map((line) => `${JSON.stringify(line)}\n`).join('') : JSON.stringify(content));
    }
    const runtimeState = JSON.stringify({ hostKind: 'claude-host', executable: fake, socketPath, pid: null, configPath });
    const database = { connection: { prepare: () => ({
      get: () => ({ argv: null, runtime_state: runtimeState, resume_id: SESSION_ID, session_id: 'session_1', cwd }),
      all: () => []
    }) } } as unknown as DatabaseService;
    const service = new ClaudeStreamService(database, run, process.execPath, env);
    const snapshot = record(await service.conversation('process_1'));
    const controls = await service.controls('process_1');
    const taskOutputs: Json = {};
    for (const taskId of fixture.task_outputs ?? []) taskOutputs[taskId] = await service.taskOutput('process_1', taskId, null, null);
    const usage = normaliseUsage(snapshot.usage);
    // The client drops a limit's observedAt; the Rust usage keeps it.
    const observed = Array.isArray(record(snapshot.usage).limits) ? record(snapshot.usage).limits as Json[] : [];
    if (usage?.limits) usage.limits = usage.limits.map((limit, index) => ({ ...limit, observedAt: observed[index]?.observedAt }));
    const golden = normalise({
      status: snapshot.status,
      statusDetail: snapshot.status_detail,
      messages: (record(snapshot.messages).data as unknown[]).map(row),
      permissions: normalisePermissions(snapshot.permissions),
      questions: normaliseQuestions(snapshot.questions),
      forms: normaliseForms(snapshot.forms),
      usage,
      // The client always says whether a task can be stopped; Rust omits false.
      tasks: normaliseTasks(snapshot.tasks).map(({ stoppable, ...task }) => (stoppable ? { ...task, stoppable } : task)),
      goal: normaliseGoal(snapshot.goal),
      controls: { ...controls, revision: '<revision>' },
      lastTurnBoundaryAt: snapshot.last_turn_boundary_at,
      ...(fixture.task_outputs ? { taskOutputs } : {})
    });
    const empty = (value: unknown) => Array.isArray(value) && value.length === 0;
    const trimmed = Object.fromEntries(Object.entries(record(golden)).filter(([, value]) => !empty(value)));
    fs.writeFileSync(path.join(fixtures, `${name}.golden.json`), `${JSON.stringify(trimmed, null, 2)}\n`);
    console.log(`captured ${name}`);
  } finally {
    await session.stop();
    session.cleanup();
    fs.rmSync(scratch, { recursive: true, force: true });
  }
}

async function main(): Promise<void> {
  const names = fs.readdirSync(fixtures).filter((file) => file.endsWith('.json') && !file.endsWith('.golden.json')).map((file) => file.slice(0, -5)).sort();
  for (const name of names) await capture(name);
  process.exit(0);
}

void main();
