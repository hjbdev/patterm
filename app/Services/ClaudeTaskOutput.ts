import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { envValue } from '../Platform/Environment';
import { userHome } from '../Platform/ServiceProcess';
import { ClaudeHistoryAdapter } from './AgentHistory/ClaudeHistoryAdapter';
import { projectHistoryTaskMessages } from '../Agents/HistoryTaskProjection';
import {
  workflowTaskOutput,
  type IntegratedTaskOutput,
  type IntegratedWorkflowAgent,
  type IntegratedWorkflowOutput,
  type IntegratedWorkflowPhase
} from './IntegratedConversation';

// Claude writes every background task's output to
// <tmp>/claude-<uid>/<project>/<session>/tasks/<task>.output, or on Windows to
// %TEMP%\claude\<project>\<session>\tasks\<task>.output. For a background
// agent that file links to its transcript at
// <config>/projects/<project>/<session>/subagents/agent-<task>.jsonl, which
// outlives the temporary directory. Workflows write JSON to `.output` and
// `workflows/<runId>.json` plus agent transcripts under `subagents/workflows/<runId>/`.
// Shells write plain text.

const TASK_ID = /^[A-Za-z0-9_-]{1,128}$/;
const WORKFLOW_AGENT_TASK = /^wf-agent:([A-Za-z0-9_-]{1,128}):([A-Za-z0-9_-]{1,128})$/;
const TEXT_LIMIT_BYTES = 256 * 1024;
const JSON_LIMIT_BYTES = 2 * 1024 * 1024;
// Messages per transcript page. The drawer loads earlier pages on request.
const TRANSCRIPT_PAGE = 200;

export interface ClaudeLiveWorkflowPhase {
  index: number;
  title: string;
}

export interface ClaudeLiveWorkflowAgent {
  index?: number;
  label: string;
  phaseIndex?: number;
  phaseTitle?: string;
  agentId?: string;
  model?: string;
  state?: string;
  startedAt?: number;
  queuedAt?: number;
  lastProgressAt?: number;
  attempt?: number;
  promptPreview?: string;
  promptFramed?: string;
  tokens?: number;
  toolCalls?: number;
  durationMs?: number;
  resultPreview?: string;
}

export interface ClaudeLiveWorkflowState {
  taskId: string;
  runId?: string;
  toolUseId?: string;
  workflowName?: string;
  description?: string;
  status: 'running' | 'completed' | 'failed' | 'stopped';
  outputFile?: string;
  transcriptDir?: string;
  scriptPath?: string;
  summary?: string;
  totalTokens?: number;
  totalToolCalls?: number;
  durationMs?: number;
  phases: ClaudeLiveWorkflowPhase[];
  agents: ClaudeLiveWorkflowAgent[];
}

export interface ClaudeTaskLocation {
  cwd: string;
  sessionId: string;
  env: NodeJS.ProcessEnv;
}

export type ClaudeTaskOutput = IntegratedTaskOutput;

// Without a cursor, reads the newest page. A transcript's cursor is the index
// of the first message already shown: the file only grows at the end, so the
// index still names the same message on a later read.
export function readClaudeTaskOutput(
  location: ClaudeTaskLocation,
  taskId: string,
  since?: string | null,
  cursor?: string | null,
  liveWorkflow?: ClaudeLiveWorkflowState | null
): ClaudeTaskOutput {
  const wfAgent = WORKFLOW_AGENT_TASK.exec(taskId);
  if (wfAgent) {
    const [, runId, agentId] = wfAgent;
    const transcriptFile = findWorkflowAgentFile(location, runId!, agentId!, liveWorkflow?.transcriptDir);
    if (!transcriptFile) return { format: 'missing', version: null };
    const stat = fs.statSync(transcriptFile);
    const version = `${stat.size}:${stat.mtimeMs}`;
    if (since === version && !cursor) return { format: 'unchanged', version };
    const end = cursor ? Number(cursor) : null;
    if (end !== null && (!Number.isInteger(end) || end < 0)) throw new Error('Invalid task output cursor');
    return transcript(transcriptFile, taskId, version, end);
  }
  if (!TASK_ID.test(taskId)) throw new Error('Invalid background task id');
  const file = taskFile(location, taskId, liveWorkflow?.outputFile);
  if (file?.endsWith('.jsonl')) {
    const stat = fs.statSync(file);
    const version = `${stat.size}:${stat.mtimeMs}`;
    if (since === version && !cursor) return { format: 'unchanged', version };
    const end = cursor ? Number(cursor) : null;
    if (end !== null && (!Number.isInteger(end) || end < 0)) throw new Error('Invalid task output cursor');
    return transcript(file, taskId, version, end);
  }
  const parsedOutput = file ? readJsonRecord(file) : null;
  const runId = liveWorkflow?.runId ?? stringOrUndefined(parsedOutput?.runId) ?? findWorkflowRunIdByTask(location, taskId);
  const runRecord = runId ? readWorkflowRecord(location, runId) : null;
  if (liveWorkflow || runRecord || isWorkflowOutputRecord(parsedOutput)) {
    const workflow = buildClaudeWorkflowOutput(location, liveWorkflow ?? null, parsedOutput, runRecord, runId ?? null);
    return workflowTaskOutput(workflow, since);
  }
  if (!file) return { format: 'missing', version: null };
  const stat = fs.statSync(file);
  const version = `${stat.size}:${stat.mtimeMs}`;
  if (since === version && !cursor) return { format: 'unchanged', version };
  return text(file, stat.size, version);
}

// Claude Code appends `claude-<uid>` to CLAUDE_CODE_TMPDIR, or /tmp. Windows has
// no uid, and Claude Code appends `claude` to CLAUDE_CODE_TMPDIR, or the user's
// temp directory.
function taskRoot(env: NodeJS.ProcessEnv): string {
  const override = envValue(env, 'CLAUDE_CODE_TMPDIR');
  if (process.platform !== 'win32') return path.join(override || '/tmp', `claude-${os.userInfo().uid}`);
  return path.join(override || envValue(env, 'TEMP') || envValue(env, 'TMP') || os.tmpdir(), 'claude');
}

function taskFile(location: ClaudeTaskLocation, taskId: string, outputFileOverride?: string): string | null {
  if (outputFileOverride && path.isAbsolute(outputFileOverride) && path.basename(outputFileOverride) === `${taskId}.output`) {
    try {
      const real = fs.realpathSync(outputFileOverride);
      if (process.platform !== 'win32' || real.endsWith('.jsonl') || fs.statSync(real).size > 0) return real;
    } catch {
      // Fall through to standard session lookup.
    }
  }
  const tmp = taskRoot(location.env);
  const output = sessionFile(tmp, location, ['tasks', `${taskId}.output`]);
  let empty: string | null = null;
  if (output) {
    try {
      const real = fs.realpathSync(output);
      // Without symlink rights Windows leaves an agent's .output as an empty
      // file instead of a link to its transcript, so look for the transcript.
      if (process.platform !== 'win32' || real.endsWith('.jsonl') || fs.statSync(real).size > 0) return real;
      empty = real;
    } catch {
      // A dangling link falls through to the transcript directory.
    }
  }
  const config = claudeConfigDir(location.env);
  const transcript = sessionFile(path.join(config, 'projects'), location, ['subagents', `agent-${taskId}.jsonl`]);
  return transcript ?? empty;
}

function claudeConfigDir(env: NodeJS.ProcessEnv): string {
  return envValue(env, 'CLAUDE_CONFIG_DIR') || path.join(process.platform === 'win32' ? userHome(env) : env.HOME || os.homedir(), '.claude');
}

// Whether Claude saved a conversation to resume. Claude writes it only after
// the first turn, so resuming a session nobody messaged fails.
export function claudeConversationSaved(location: ClaudeTaskLocation): boolean {
  const root = path.join(claudeConfigDir(location.env), 'projects');
  const name = `${location.sessionId}.jsonl`;
  if (fs.existsSync(path.join(root, location.cwd.replace(/[^a-zA-Z0-9]/g, '-'), name))) return true;
  try {
    return fs.readdirSync(root).some((entry) => fs.existsSync(path.join(root, entry, name)));
  } catch {
    return false;
  }
}

// The session's own transcript, which records goal checks the stream leaves out.
export function claudeSessionTranscript(location: ClaudeTaskLocation): string | null {
  const root = path.join(claudeConfigDir(location.env), 'projects');
  const name = `${location.sessionId}.jsonl`;
  const direct = path.join(root, location.cwd.replace(/[^a-zA-Z0-9]/g, '-'), name);
  if (fs.existsSync(direct)) return direct;
  try {
    const entry = fs.readdirSync(root).find((candidate) => fs.existsSync(path.join(root, candidate, name)));
    return entry ? path.join(root, entry, name) : null;
  } catch {
    return null;
  }
}

// Claude names the project directory after the cwd with every other character
// replaced by '-', and shortens long paths, so fall back to finding the
// session directory by its unique id.
function sessionFile(root: string, location: ClaudeTaskLocation, parts: string[]): string | null {
  const direct = path.join(root, location.cwd.replace(/[^a-zA-Z0-9]/g, '-'), location.sessionId, ...parts);
  if (fs.existsSync(direct)) return direct;
  let entries: string[];
  try {
    entries = fs.readdirSync(root);
  } catch {
    return null;
  }
  for (const entry of entries) {
    const candidate = path.join(root, entry, location.sessionId, ...parts);
    if (fs.existsSync(candidate)) return candidate;
  }
  return null;
}

function text(file: string, size: number, version: string): ClaudeTaskOutput {
  const start = Math.max(0, size - TEXT_LIMIT_BYTES);
  const buffer = Buffer.alloc(size - start);
  const handle = fs.openSync(file, 'r');
  try {
    fs.readSync(handle, buffer, 0, buffer.length, start);
  } finally {
    fs.closeSync(handle);
  }
  return { format: 'text', version, text: buffer.toString('utf8'), truncated: start > 0 };
}

function transcript(file: string, taskId: string, version: string, before: number | null): ClaudeTaskOutput {
  const messages = new ClaudeHistoryAdapter().parseFile(file).conversations[0]?.messages ?? [];
  const end = Math.min(before ?? messages.length, messages.length);
  const start = Math.max(0, end - TRANSCRIPT_PAGE);
  const kept = messages.slice(start, end);
  return {
    format: 'messages',
    version,
    cursor: start > 0 ? String(start) : null,
    messages: projectHistoryTaskMessages(taskId, kept)
  };
}

function stringOrUndefined(value: unknown): string | undefined {
  return typeof value === 'string' && value.trim() ? value : undefined;
}

function finiteNumber(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined;
}

function plainRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : null;
}

function readJsonRecord(file: string): Record<string, unknown> | null {
  try {
    const stat = fs.statSync(file);
    if (!stat.isFile() || stat.size <= 0 || stat.size > JSON_LIMIT_BYTES) return null;
    const raw = fs.readFileSync(file, 'utf8').trimStart();
    if (!raw.startsWith('{')) return null;
    return plainRecord(JSON.parse(raw));
  } catch {
    return null;
  }
}

function isWorkflowOutputRecord(value: Record<string, unknown> | null): boolean {
  if (!value) return false;
  return Array.isArray(value.workflowProgress)
    || Array.isArray(value.workflow_progress)
    || (Array.isArray(value.logs) && typeof value.agentCount === 'number');
}

function findWorkflowRunIdByTask(location: ClaudeTaskLocation, taskId: string): string | null {
  const dir = sessionFile(path.join(claudeConfigDir(location.env), 'projects'), location, ['workflows']);
  if (!dir) return null;
  try {
    for (const entry of fs.readdirSync(dir)) {
      if (!entry.endsWith('.json')) continue;
      const parsed = readJsonRecord(path.join(dir, entry));
      if (parsed && parsed.taskId === taskId) {
        return stringOrUndefined(parsed.runId) ?? entry.slice(0, -5);
      }
    }
  } catch {
    return null;
  }
  return null;
}

function readWorkflowRecord(location: ClaudeTaskLocation, runId: string): Record<string, unknown> | null {
  if (!TASK_ID.test(runId)) return null;
  const file = sessionFile(path.join(claudeConfigDir(location.env), 'projects'), location, ['workflows', `${runId}.json`]);
  return file ? readJsonRecord(file) : null;
}

function findWorkflowAgentFile(location: ClaudeTaskLocation, runId: string, agentId: string, transcriptDir?: string): string | null {
  if (!TASK_ID.test(runId) || !TASK_ID.test(agentId)) return null;
  if (transcriptDir && path.isAbsolute(transcriptDir)) {
    const resolvedDir = path.resolve(transcriptDir);
    const direct = path.join(resolvedDir, `agent-${agentId}.jsonl`);
    if (path.dirname(direct) === resolvedDir && fs.existsSync(direct)) return direct;
  }
  return sessionFile(path.join(claudeConfigDir(location.env), 'projects'), location, ['subagents', 'workflows', runId, `agent-${agentId}.jsonl`]);
}

function mapAgentState(value: unknown): IntegratedWorkflowAgent['state'] {
  const normalized = String(value ?? '').toLowerCase();
  if (normalized === 'done' || normalized === 'completed' || normalized === 'success') return 'completed';
  if (normalized === 'failed' || normalized === 'error' || normalized === 'stopped' || normalized === 'killed') return 'failed';
  if (normalized === 'start' || normalized === 'running' || normalized === 'in_progress' || normalized === 'started') return 'running';
  return 'pending';
}

function stateRank(state: IntegratedWorkflowAgent['state']): number {
  if (state === 'completed' || state === 'failed') return 3;
  if (state === 'running') return 2;
  return 1;
}

function mapWorkflowStatus(value: unknown, fallback: IntegratedWorkflowOutput['status']): IntegratedWorkflowOutput['status'] {
  const normalized = String(value ?? '').toLowerCase();
  if (normalized === 'failed' || normalized === 'error') return 'failed';
  if (normalized === 'stopped' || normalized === 'killed' || normalized === 'cancelled') return 'stopped';
  if (normalized === 'completed' || normalized === 'done' || normalized === 'success') return 'completed';
  if (normalized === 'running' || normalized === 'started') return 'running';
  return fallback;
}

function formatWorkflowResult(value: unknown): string | undefined {
  if (typeof value === 'string') return value.trim() ? value : undefined;
  if (value === undefined || value === null) return undefined;
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return String(value);
  }
}

function buildClaudeWorkflowOutput(
  location: ClaudeTaskLocation,
  live: ClaudeLiveWorkflowState | null,
  parsedOutput: Record<string, unknown> | null,
  runRecord: Record<string, unknown> | null,
  runId: string | null
): IntegratedWorkflowOutput {
  const progressSources = [
    ...(Array.isArray(parsedOutput?.workflowProgress) ? parsedOutput.workflowProgress : Array.isArray(parsedOutput?.workflow_progress) ? parsedOutput.workflow_progress : []),
    ...(Array.isArray(runRecord?.workflowProgress) ? runRecord.workflowProgress : Array.isArray(runRecord?.workflow_progress) ? runRecord.workflow_progress : [])
  ];

  const phasesByIndex = new Map<number, IntegratedWorkflowPhase>();
  const upsertPhase = (index: number, title: string | undefined): void => {
    const existing = phasesByIndex.get(index);
    const cleaned = title?.trim();
    phasesByIndex.set(index, {
      index,
      title: cleaned || existing?.title || `Phase ${index}`
    });
  };

  if (Array.isArray(runRecord?.phases)) {
    runRecord.phases.forEach((raw, idx) => {
      const row = plainRecord(raw);
      if (!row) return;
      const index = finiteNumber(row.index) ?? idx + 1;
      upsertPhase(index, stringOrUndefined(row.title));
    });
  }
  for (const phase of live?.phases ?? []) upsertPhase(phase.index, phase.title);
  for (const raw of progressSources) {
    const row = plainRecord(raw);
    if (!row || row.type !== 'workflow_phase') continue;
    const index = finiteNumber(row.index) ?? phasesByIndex.size + 1;
    upsertPhase(index, stringOrUndefined(row.title));
  }

  type MergedAgent = ClaudeLiveWorkflowAgent & { mappedState: IntegratedWorkflowAgent['state'] };
  const mergedAgents: MergedAgent[] = [];
  const mergeAgent = (entry: ClaudeLiveWorkflowAgent): void => {
    const mappedState = mapAgentState(entry.state);
    const existing = mergedAgents.find((candidate) =>
      (entry.agentId && candidate.agentId && candidate.agentId === entry.agentId)
      || (candidate.label === entry.label && candidate.phaseIndex === entry.phaseIndex && candidate.index === entry.index)
    );
    if (!existing) {
      mergedAgents.push({ ...entry, mappedState });
      return;
    }
    if (entry.agentId) existing.agentId = entry.agentId;
    if (entry.model) existing.model = entry.model;
    if (entry.phaseIndex !== undefined) existing.phaseIndex = entry.phaseIndex;
    if (entry.phaseTitle) existing.phaseTitle = entry.phaseTitle;
    if (entry.promptPreview) existing.promptPreview = entry.promptPreview;
    if (entry.promptFramed) existing.promptFramed = entry.promptFramed;
    if (entry.resultPreview !== undefined) existing.resultPreview = entry.resultPreview;
    if (entry.durationMs !== undefined) existing.durationMs = entry.durationMs;
    if (entry.tokens !== undefined) existing.tokens = entry.tokens;
    if (entry.toolCalls !== undefined) existing.toolCalls = entry.toolCalls;
    if (stateRank(mappedState) >= stateRank(existing.mappedState)) {
      existing.mappedState = mappedState;
      if (entry.state) existing.state = entry.state;
    }
  };

  for (const agent of live?.agents ?? []) mergeAgent(agent);
  for (const raw of progressSources) {
    const row = plainRecord(raw);
    if (!row || row.type !== 'workflow_agent') continue;
    const index = finiteNumber(row.index);
    const phaseIndex = finiteNumber(row.phaseIndex);
    const phaseTitle = stringOrUndefined(row.phaseTitle);
    const agentId = stringOrUndefined(row.agentId);
    const model = stringOrUndefined(row.model);
    const state = stringOrUndefined(row.state);
    const promptPreview = stringOrUndefined(row.promptPreview);
    const tokens = finiteNumber(row.tokens);
    const toolCalls = finiteNumber(row.toolCalls);
    const durationMs = finiteNumber(row.durationMs);
    const resultPreview = stringOrUndefined(row.resultPreview);
    mergeAgent({
      ...(index !== undefined ? { index } : {}),
      label: stringOrUndefined(row.label) ?? agentId ?? 'Agent',
      ...(phaseIndex !== undefined ? { phaseIndex } : {}),
      ...(phaseTitle ? { phaseTitle } : {}),
      ...(agentId ? { agentId } : {}),
      ...(model ? { model } : {}),
      ...(state ? { state } : {}),
      ...(promptPreview ? { promptPreview } : {}),
      ...(tokens !== undefined ? { tokens } : {}),
      ...(toolCalls !== undefined ? { toolCalls } : {}),
      ...(durationMs !== undefined ? { durationMs } : {}),
      ...(resultPreview !== undefined ? { resultPreview } : {})
    });
  }

  for (const agent of mergedAgents) {
    if (agent.phaseIndex !== undefined && !phasesByIndex.has(agent.phaseIndex)) {
      upsertPhase(agent.phaseIndex, agent.phaseTitle);
    }
  }

  const agents: IntegratedWorkflowAgent[] = mergedAgents.map((agent, idx) => {
    const agentId = agent.agentId && TASK_ID.test(agent.agentId) ? agent.agentId : undefined;
    const resolvedRunId = runId && TASK_ID.test(runId) ? runId : undefined;
    const agentFile = resolvedRunId && agentId ? findWorkflowAgentFile(location, resolvedRunId, agentId, live?.transcriptDir) : null;
    const inspectable = Boolean(agentFile);
    return {
      id: agentId ?? `agent-${agent.phaseIndex ?? 0}-${agent.index ?? idx + 1}`,
      label: agent.label,
      ...(agent.phaseIndex !== undefined ? { phaseIndex: agent.phaseIndex } : {}),
      ...(agent.phaseTitle ? { phaseTitle: agent.phaseTitle } : {}),
      ...(agent.model ? { model: agent.model } : {}),
      state: agent.mappedState,
      ...(agent.durationMs !== undefined ? { durationMs: agent.durationMs } : {}),
      ...(agent.tokens !== undefined ? { tokens: agent.tokens } : {}),
      ...(agent.toolCalls !== undefined ? { toolCalls: agent.toolCalls } : {}),
      ...(agent.promptPreview ? { prompt: agent.promptPreview } : {}),
      ...(agent.resultPreview ? { result: agent.resultPreview } : {}),
      ...(inspectable && resolvedRunId && agentId ? { taskId: `wf-agent:${resolvedRunId}:${agentId}` } : {}),
      inspectable
    };
  });

  const diskStatus = runRecord?.status !== undefined ? mapWorkflowStatus(runRecord.status, 'completed') : undefined;
  const outputFinished = parsedOutput && ('result' in parsedOutput || 'logs' in parsedOutput) ? 'completed' as const : 'running' as const;
  const status: IntegratedWorkflowOutput['status'] = live && live.status !== 'running'
    ? live.status
    : diskStatus ?? live?.status ?? outputFinished;

  const phases = [...phasesByIndex.values()]
    .sort((a, b) => a.index - b.index)
    .map((phase): IntegratedWorkflowPhase => {
      const members = agents.filter((agent) => agent.phaseIndex === phase.index);
      let phaseStatus: IntegratedWorkflowPhase['status'] = 'pending';
      if (members.some((agent) => agent.state === 'failed')) phaseStatus = 'failed';
      else if (members.some((agent) => agent.state === 'running')) phaseStatus = 'running';
      else if (members.length && members.every((agent) => agent.state === 'completed')) phaseStatus = 'completed';
      else if (status === 'completed') phaseStatus = 'completed';
      return { ...phase, status: phaseStatus };
    });

  const rawLogs = Array.isArray(runRecord?.logs) ? runRecord.logs : Array.isArray(parsedOutput?.logs) ? parsedOutput.logs : [];
  const logs = rawLogs.map((entry) => typeof entry === 'string' ? entry : formatWorkflowResult(entry) ?? '').filter(Boolean);
  const result = formatWorkflowResult(runRecord?.result ?? parsedOutput?.result);
  const title = live?.workflowName ?? stringOrUndefined(runRecord?.workflowName) ?? live?.description;
  const summary = stringOrUndefined(runRecord?.summary) ?? stringOrUndefined(parsedOutput?.summary) ?? live?.summary;
  const durationMs = finiteNumber(runRecord?.durationMs) ?? live?.durationMs;
  const totalTokens = finiteNumber(runRecord?.totalTokens) ?? finiteNumber(parsedOutput?.totalTokens) ?? live?.totalTokens;
  const totalToolCalls = finiteNumber(runRecord?.totalToolCalls) ?? finiteNumber(parsedOutput?.totalToolCalls) ?? live?.totalToolCalls;

  return {
    ...(title ? { title } : {}),
    status,
    phases,
    agents,
    ...(logs.length ? { logs } : {}),
    ...(result !== undefined ? { result } : {}),
    ...(durationMs !== undefined ? { durationMs } : {}),
    ...(totalTokens !== undefined ? { totalTokens } : {}),
    ...(totalToolCalls !== undefined ? { totalToolCalls } : {}),
    ...(summary ? { summary } : {})
  };
}
