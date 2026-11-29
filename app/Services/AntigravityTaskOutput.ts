import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { userHome } from '../Platform/ServiceProcess';
import { AntigravityHistoryAdapter } from './AgentHistory/AntigravityHistoryAdapter';
import { readJsonl } from './AgentHistory/HistoryAdapterUtils';
import { projectHistoryTaskMessages } from '../Agents/HistoryTaskProjection';
import {
  boardTaskOutput,
  workflowTaskOutput,
  type IntegratedBoardMember,
  type IntegratedBoardMessage,
  type IntegratedBoardOutput,
  type IntegratedTaskOutput,
  type IntegratedWorkflowAgent,
  type IntegratedWorkflowOutput,
  type IntegratedWorkflowPhase
} from './IntegratedConversation';

const CONVERSATION_ID = /^[A-Za-z0-9_-]{1,128}$/;
const WORKFLOW_STEP = /^\d{1,12}$/;
// Messages per transcript page. The drawer loads earlier pages on request.
const TRANSCRIPT_PAGE = 200;

export type AntigravityTaskOutput = IntegratedTaskOutput;

export interface AntigravitySwarmSummary {
  board: IntegratedBoardOutput;
  workerIds: string[];
  activeWorkers: number;
  totalWorkers: number;
  killedWorkers: number;
  messageCount: number;
}

export function antigravityBrainDir(env: NodeJS.ProcessEnv = process.env): string {
  const home = process.platform === 'win32' ? userHome(env) : env.HOME || os.homedir();
  return path.join(home, '.gemini', 'antigravity-cli', 'brain');
}

export function antigravityTranscriptPath(conversationId: string, env: NodeJS.ProcessEnv = process.env): string | null {
  if (!CONVERSATION_ID.test(conversationId)) return null;
  return path.join(antigravityBrainDir(env), conversationId, '.system_generated', 'logs', 'transcript.jsonl');
}

export function antigravityWorkflowLogPath(sessionId: string, step: string, env: NodeJS.ProcessEnv = process.env): string | null {
  if (!CONVERSATION_ID.test(sessionId) || !WORKFLOW_STEP.test(step)) return null;
  return path.join(antigravityBrainDir(env), sessionId, '.system_generated', 'tasks', `task-${step}.log`);
}

export function antigravityWorkflowOutputPath(sessionId: string, step: string, env: NodeJS.ProcessEnv = process.env): string | null {
  if (!CONVERSATION_ID.test(sessionId) || !WORKFLOW_STEP.test(step)) return null;
  return path.join(antigravityBrainDir(env), sessionId, '.system_generated', 'steps', step, 'output.txt');
}

export function antigravitySwarmDir(sessionId: string, env: NodeJS.ProcessEnv = process.env): string | null {
  if (!CONVERSATION_ID.test(sessionId)) return null;
  return path.join(antigravityBrainDir(env), sessionId, '.system_generated', 'swarm');
}

// Extracts the subagent conversationId from an invoke_subagent result, whether
// ACP delivered a structured object or the plain-text JSON summary.
export function extractAntigravitySubagentId(value: unknown): string | null {
  if (value && typeof value === 'object' && !Array.isArray(value)) {
    const row = value as Record<string, unknown>;
    const direct = row.conversationId ?? row.conversation_id;
    if (typeof direct === 'string' && CONVERSATION_ID.test(direct)) return direct;
    for (const key of ['output', 'text', 'content', 'result']) {
      if (row[key] !== undefined) {
        const nested = extractAntigravitySubagentId(row[key]);
        if (nested) return nested;
      }
    }
    return null;
  }
  if (typeof value !== 'string' || !value) return null;
  const field = /"conversationId"\s*:\s*"([A-Za-z0-9_-]{1,128})"/.exec(value);
  if (field?.[1]) return field[1];
  const uri = /\/brain\/([A-Za-z0-9_-]{1,128})\/\.system_generated\/logs\/transcript\.jsonl/.exec(value);
  return uri?.[1] ?? null;
}

/** Extracts non-synthetic child conversation IDs from a parsed Antigravity workflow log. */
export function antigravityWorkflowAgentIds(workflow: IntegratedWorkflowOutput): string[] {
  const ids: string[] = [];
  for (const agent of workflow.agents) {
    if (agent.taskId || !agent.id.startsWith('agy-agent-')) ids.push(agent.taskId ?? agent.id);
  }
  return ids;
}

// Subagent, workflow child, and swarm worker conversation IDs spawned by a
// parent session, read from its native disk artifacts. Used to check ownership
// even after a host restart.
export function antigravityParentSubagentIds(parentSessionId: string, env: NodeJS.ProcessEnv = process.env): Set<string> {
  const ids = new Set<string>();
  const addId = (candidate: string | null | undefined): void => {
    if (candidate && candidate !== parentSessionId && CONVERSATION_ID.test(candidate)) ids.add(candidate);
  };
  const file = antigravityTranscriptPath(parentSessionId, env);
  if (file && fs.existsSync(file)) {
    const parsed = readJsonl(file);
    const pending: string[] = [];
    for (const raw of parsed.records) {
      if (!raw || typeof raw !== 'object') continue;
      const row = raw as Record<string, unknown>;
      if (row.type === 'USER_INPUT' && row.source === 'USER_EXPLICIT') {
        pending.length = 0;
        continue;
      }
      if (row.type === 'PLANNER_RESPONSE' && row.source === 'MODEL' && Array.isArray(row.tool_calls)) {
        for (const call of row.tool_calls) {
          if (!call || typeof call !== 'object') continue;
          const name = (call as Record<string, unknown>).name;
          pending.push(typeof name === 'string' ? name : '');
        }
        continue;
      }
      if (row.type === 'GENERIC' && row.source === 'MODEL' && pending.length) {
        const name = pending.shift();
        if (name === 'invoke_subagent') addId(extractAntigravitySubagentId(row.content));
      }
    }
  }
  if (!CONVERSATION_ID.test(parentSessionId)) return ids;
  const generated = path.join(antigravityBrainDir(env), parentSessionId, '.system_generated');
  // Workflow task logs record spawned agent conversation IDs; reuse the workflow parser.
  const tasksDir = path.join(generated, 'tasks');
  try {
    for (const entry of fs.readdirSync(tasksDir)) {
      if (!/^task-\d+\.log$/.test(entry)) continue;
      const log = fs.readFileSync(path.join(tasksDir, entry), 'utf8');
      for (const id of antigravityWorkflowAgentIds(parseAntigravityWorkflowLog(log, { env }))) addId(id);
    }
  } catch { /* no workflow task logs yet */ }
  // Swarm members.json lists every member's conversation_id.
  const membersFile = path.join(generated, 'swarm', 'members.json');
  try {
    const parsed = JSON.parse(fs.readFileSync(membersFile, 'utf8')) as Record<string, unknown>;
    const members = parsed?.members && typeof parsed.members === 'object' ? parsed.members as Record<string, unknown> : {};
    for (const member of Object.values(members)) {
      if (member && typeof member === 'object') {
        const cid = (member as Record<string, unknown>).conversation_id;
        if (typeof cid === 'string') addId(cid);
      }
    }
  } catch { /* no swarm members yet */ }
  // Subagent descriptors record conversationId for tracked children.
  const subagentsDir = path.join(generated, 'subagents');
  try {
    for (const entry of fs.readdirSync(subagentsDir)) {
      if (!entry.endsWith('.json')) continue;
      const parsed = JSON.parse(fs.readFileSync(path.join(subagentsDir, entry), 'utf8')) as Record<string, unknown>;
      if (parsed && typeof parsed.conversationId === 'string') addId(parsed.conversationId);
    }
  } catch { /* no subagent descriptors */ }
  return ids;
}

// Without a cursor, reads the newest page. A transcript's cursor is the index
// of the first message already shown: the file only grows at the end, so the
// index still names the same message on a later read.
export function readAntigravityTaskOutput(
  taskId: string,
  env: NodeJS.ProcessEnv = process.env,
  since?: string | null,
  cursor?: string | null
): AntigravityTaskOutput {
  if (!CONVERSATION_ID.test(taskId)) throw new Error('Invalid background task id');
  const file = antigravityTranscriptPath(taskId, env);
  if (!file || !fs.existsSync(file)) return { format: 'missing', version: null };
  let stat: fs.Stats;
  try {
    stat = fs.statSync(file);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return { format: 'missing', version: null };
    throw error;
  }
  if (!stat.isFile()) return { format: 'missing', version: null };
  const version = `${stat.size}:${stat.mtimeMs}`;
  if (since === version && !cursor) return { format: 'unchanged', version };
  const end = cursor ? Number(cursor) : null;
  if (end !== null && (!Number.isInteger(end) || end < 0)) throw new Error('Invalid task output cursor');
  const messages = new AntigravityHistoryAdapter().parseFile(file).conversations[0]?.messages ?? [];
  const sliceEnd = Math.min(end ?? messages.length, messages.length);
  let start = Math.max(0, sliceEnd - TRANSCRIPT_PAGE);
  // Keep paired tool_call / tool_result rows in the same page so folding in
  // the drawer never splits a tool call from its output across a page edge.
  if (start > 0 && start < sliceEnd) {
    const callIndex = new Map<string, number>();
    for (let i = 0; i < sliceEnd; i++) {
      const msg = messages[i];
      const callId = typeof msg?.metadata?.callId === 'string' ? msg.metadata.callId : '';
      if (msg?.kind === 'tool_call' && callId && !callIndex.has(callId)) callIndex.set(callId, i);
    }
    for (let i = sliceEnd - 1; i >= start; i--) {
      const msg = messages[i];
      const callId = typeof msg?.metadata?.callId === 'string' ? msg.metadata.callId : '';
      if (msg?.kind !== 'tool_result' || !callId) continue;
      const paired = callIndex.get(callId);
      if (paired !== undefined && paired < start) start = paired;
    }
  }
  const kept = messages.slice(start, sliceEnd);
  return {
    format: 'messages',
    version,
    cursor: start > 0 ? String(start) : null,
    messages: projectHistoryTaskMessages(taskId, kept)
  };
}

function unquoteJsonString(value: string): string {
  const trimmed = value.trim();
  if (!trimmed.startsWith('"') || !trimmed.endsWith('"')) return trimmed;
  try {
    const parsed: unknown = JSON.parse(trimmed);
    return typeof parsed === 'string' ? parsed : trimmed;
  } catch {
    return trimmed;
  }
}

export function parseAntigravityWorkflowLog(
  logText: string,
  options?: { title?: string; status?: IntegratedWorkflowOutput['status']; outputText?: string; env?: NodeJS.ProcessEnv }
): IntegratedWorkflowOutput {
  const env = options?.env ?? process.env;
  const outputText = options?.outputText ?? '';
  const headerMatch = /^Workflow "([^"]+)" (completed|failed|stopped)\./m.exec(outputText);
  let body = logText;
  if (!body && outputText) {
    const logsIdx = outputText.indexOf('\nLogs:\n');
    body = logsIdx >= 0 ? outputText.slice(logsIdx + '\nLogs:\n'.length) : '';
  }

  let logSection = body;
  let result: string | undefined;
  const outputMarker = /(?:^|\r?\n)Output:\r?\n([\s\S]*)$/.exec(body || outputText);
  if (outputMarker) {
    if (body) logSection = body.slice(0, outputMarker.index);
    const extracted = outputMarker[1]?.trim();
    if (extracted) result = extracted;
  }

  const phases: IntegratedWorkflowPhase[] = [];
  const agents: IntegratedWorkflowAgent[] = [];
  const unidentified = new Set<IntegratedWorkflowAgent>();
  const logs: string[] = [];
  let currentPhase: IntegratedWorkflowPhase | null = null;

  for (const rawLine of logSection.split(/\r?\n/)) {
    const stripped = rawLine.trim().replace(/^-\s+/, '');
    if (!stripped) continue;

    const phaseMatch = /^\[phase\]\s+(.+)$/i.exec(stripped);
    if (phaseMatch?.[1]) {
      const phase: IntegratedWorkflowPhase = { index: phases.length + 1, title: phaseMatch[1].trim() };
      phases.push(phase);
      currentPhase = phase;
      continue;
    }

    const doneMatch = /^\[agent:([^\]]+)\]\s*(.+?):\s*(done|completed|running|started|pending|failed|error|skipped)(?:\s*\(([A-Za-z0-9_-]{1,128})\))?(?::\s*([\s\S]*))?$/i.exec(stripped);
    if (doneMatch) {
      const label = doneMatch[2]!.trim();
      const rawState = doneMatch[3]!.toLowerCase();
      const conversationId = doneMatch[4] && CONVERSATION_ID.test(doneMatch[4]) ? doneMatch[4] : undefined;
      const agentResult = doneMatch[5] ? unquoteJsonString(doneMatch[5]) : undefined;
      const state: IntegratedWorkflowAgent['state'] = rawState === 'done' || rawState === 'completed'
        ? 'completed'
        : rawState === 'failed' || rawState === 'error'
          ? 'failed'
          : rawState === 'running' || rawState === 'started'
            ? 'running'
            : 'pending';
      const transcriptFile = conversationId ? antigravityTranscriptPath(conversationId, env) : null;
      const inspectable = Boolean(transcriptFile && fs.existsSync(transcriptFile));
      const existing = conversationId
        ? agents.find((candidate) => !unidentified.has(candidate) && candidate.id === conversationId)
          ?? agents.find((candidate) => unidentified.has(candidate) && candidate.label === label && candidate.phaseIndex === currentPhase?.index)
        : agents.find((candidate) => unidentified.has(candidate) && candidate.label === label && candidate.phaseIndex === currentPhase?.index);
      if (existing) {
        if (conversationId) {
          unidentified.delete(existing);
          existing.id = conversationId;
        }
        existing.state = state;
        if (agentResult) existing.result = agentResult;
        if (inspectable && conversationId) existing.taskId = conversationId;
        existing.inspectable = inspectable;
      } else {
        const created: IntegratedWorkflowAgent = {
          id: conversationId ?? `agy-agent-${agents.length + 1}`,
          label,
          ...(currentPhase ? { phaseIndex: currentPhase.index, phaseTitle: currentPhase.title } : {}),
          state,
          ...(agentResult ? { result: agentResult } : {}),
          ...(inspectable && conversationId ? { taskId: conversationId } : {}),
          inspectable
        };
        if (!conversationId) unidentified.add(created);
        agents.push(created);
      }
      continue;
    }

    const startMatch = /^\[agent:([^\]]+)\]\s*(.+?)(?:\s*\(([A-Za-z0-9_-]{1,128})\))?$/i.exec(stripped);
    if (startMatch) {
      const label = startMatch[2]!.trim();
      const conversationId = startMatch[3] && CONVERSATION_ID.test(startMatch[3]) ? startMatch[3] : undefined;
      const transcriptFile = conversationId ? antigravityTranscriptPath(conversationId, env) : null;
      const inspectable = Boolean(transcriptFile && fs.existsSync(transcriptFile));
      const duplicate = Boolean(conversationId && agents.some((candidate) => !unidentified.has(candidate) && candidate.id === conversationId));
      if (!duplicate) {
        const created: IntegratedWorkflowAgent = {
          id: conversationId ?? `agy-agent-${agents.length + 1}`,
          label,
          ...(currentPhase ? { phaseIndex: currentPhase.index, phaseTitle: currentPhase.title } : {}),
          state: 'running',
          ...(inspectable && conversationId ? { taskId: conversationId } : {}),
          inspectable
        };
        if (!conversationId) unidentified.add(created);
        agents.push(created);
      }
      continue;
    }

    logs.push(stripped);
  }

  const headerStatus = headerMatch?.[2] === 'failed' ? 'failed' as const
    : headerMatch?.[2] === 'stopped' ? 'stopped' as const
      : headerMatch?.[2] === 'completed' ? 'completed' as const
        : undefined;
  const inferredStatus: IntegratedWorkflowOutput['status'] = options?.status && options.status !== 'running'
    ? options.status
    : headerStatus
      ?? (result !== undefined && !agents.some((agent) => agent.state === 'running')
        ? (agents.some((agent) => agent.state === 'failed') ? 'failed' : 'completed')
        : options?.status ?? 'running');

  const populatedPhases = phases.map((phase): IntegratedWorkflowPhase => {
    const members = agents.filter((agent) => agent.phaseIndex === phase.index);
    let phaseStatus: IntegratedWorkflowPhase['status'] = 'pending';
    if (members.some((agent) => agent.state === 'failed')) phaseStatus = 'failed';
    else if (members.some((agent) => agent.state === 'running')) phaseStatus = 'running';
    else if (members.length && members.every((agent) => agent.state === 'completed')) phaseStatus = 'completed';
    else if (inferredStatus === 'completed') phaseStatus = 'completed';
    return { ...phase, status: phaseStatus };
  });

  const title = options?.title ?? headerMatch?.[1];
  return {
    ...(title ? { title } : {}),
    status: inferredStatus,
    phases: populatedPhases,
    agents,
    ...(logs.length ? { logs } : {}),
    ...(result !== undefined ? { result } : {})
  };
}

export function readAntigravityWorkflowOutput(
  sessionId: string,
  step: string,
  env: NodeJS.ProcessEnv = process.env,
  since?: string | null,
  meta?: { title?: string; status?: IntegratedWorkflowOutput['status'] } | null
): AntigravityTaskOutput {
  const logPath = antigravityWorkflowLogPath(sessionId, step, env);
  const outPath = antigravityWorkflowOutputPath(sessionId, step, env);
  let logText = '';
  let outputText = '';
  let found = false;
  if (logPath && fs.existsSync(logPath)) {
    logText = fs.readFileSync(logPath, 'utf8');
    found = true;
  }
  if (outPath && fs.existsSync(outPath)) {
    outputText = fs.readFileSync(outPath, 'utf8');
    found = true;
  }
  if (!found && !meta) return { format: 'missing', version: null };
  const workflow = parseAntigravityWorkflowLog(logText, {
    ...(meta?.title ? { title: meta.title } : {}),
    ...(meta?.status ? { status: meta.status } : {}),
    outputText,
    env
  });
  return workflowTaskOutput(workflow, since);
}

export function readAntigravitySwarmSummary(sessionId: string, env: NodeJS.ProcessEnv = process.env): AntigravitySwarmSummary | null {
  const dir = antigravitySwarmDir(sessionId, env);
  if (!dir) return null;
  const swarmFile = path.join(dir, 'swarm.json');
  const membersFile = path.join(dir, 'members.json');
  const boardFile = path.join(dir, 'board.jsonl');
  if (!fs.existsSync(swarmFile) && !fs.existsSync(membersFile) && !fs.existsSync(boardFile)) return null;

  let swarmMeta: Record<string, unknown> = {};
  try {
    if (fs.existsSync(swarmFile)) swarmMeta = JSON.parse(fs.readFileSync(swarmFile, 'utf8')) as Record<string, unknown>;
  } catch { /* malformed swarm.json */ }

  const messages: IntegratedBoardMessage[] = [];
  if (fs.existsSync(boardFile)) {
    const parsed = readJsonl(boardFile);
    let idx = 0;
    for (const raw of parsed.records) {
      const currentIdx = idx++;
      if (!raw || typeof raw !== 'object') continue;
      const row = raw as Record<string, unknown>;
      const text = typeof row.text === 'string' ? row.text : '';
      const agent = typeof row.agent === 'string' ? row.agent : 'unknown';
      const seq = typeof row.seq === 'number' && Number.isFinite(row.seq) ? row.seq : currentIdx + 1;
      messages.push({
        seq,
        agent,
        ...(typeof row.time === 'string' && row.time ? { time: row.time } : {}),
        ...(typeof row.kind === 'string' && row.kind ? { kind: row.kind } : {}),
        text
      });
    }
    messages.sort((a, b) => a.seq - b.seq);
  }
  const latestSeq = messages.reduce((max, message) => Math.max(max, message.seq), 0);

  let membersData: Record<string, unknown> = {};
  try {
    if (fs.existsSync(membersFile)) membersData = JSON.parse(fs.readFileSync(membersFile, 'utf8')) as Record<string, unknown>;
  } catch { /* malformed members.json */ }

  const rawMembers = membersData.members && typeof membersData.members === 'object' ? membersData.members as Record<string, unknown> : {};
  const members: IntegratedBoardMember[] = [];
  const workerIds: string[] = [];
  let activeWorkers = 0;
  let totalWorkers = 0;
  let killedWorkers = 0;

  for (const [name, raw] of Object.entries(rawMembers)) {
    if (!raw || typeof raw !== 'object') continue;
    const entry = raw as Record<string, unknown>;
    const conversationId = typeof entry.conversation_id === 'string' ? entry.conversation_id : '';
    const role = typeof entry.role === 'string' ? entry.role : undefined;
    const model = typeof entry.applied_model === 'string' && entry.applied_model
      ? entry.applied_model
      : typeof entry.model === 'string' && entry.model
        ? entry.model
        : undefined;
    const workspaceMode = typeof entry.workspace_mode === 'string' && entry.workspace_mode ? entry.workspace_mode : undefined;
    const waitSince = typeof entry.wait_since === 'number' && Number.isFinite(entry.wait_since) ? entry.wait_since : undefined;
    const desiredState = String(entry.desired_state ?? '').toUpperCase();
    const phase = String(entry.phase ?? '').toUpperCase();

    let status: IntegratedBoardMember['status'] = 'working';
    if (entry.killed === true) status = 'killed';
    else if (desiredState === 'STOPPED' || phase === 'STOPPED') status = 'stopped';
    else if (phase === 'WAITING' || phase === 'IDLE' || (waitSince !== undefined && waitSince > 0 && waitSince >= latestSeq)) status = 'waiting';

    const isSelf = conversationId === sessionId || role === 'coordinator' || name === 'coordinator';
    const transcriptFile = conversationId && conversationId !== sessionId ? antigravityTranscriptPath(conversationId, env) : null;
    const inspectable = Boolean(conversationId && conversationId !== sessionId && CONVERSATION_ID.test(conversationId) && transcriptFile && fs.existsSync(transcriptFile));
    if (conversationId && conversationId !== sessionId && CONVERSATION_ID.test(conversationId)) workerIds.push(conversationId);

    if (!isSelf) {
      totalWorkers++;
      if (status === 'working') activeWorkers++;
      else if (status === 'killed') killedWorkers++;
    }

    members.push({
      name,
      ...(role ? { role } : {}),
      ...(model ? { model } : {}),
      status,
      ...(inspectable ? { taskId: conversationId } : {}),
      inspectable,
      ...(waitSince !== undefined ? { waitSince } : {}),
      ...(workspaceMode ? { workspaceMode } : {})
    });
  }

  const title = typeof membersData.title === 'string' && membersData.title.trim() ? membersData.title.trim() : undefined;
  const swarmId = typeof swarmMeta.swarm_id === 'string' && swarmMeta.swarm_id ? swarmMeta.swarm_id : undefined;
  const backend = typeof swarmMeta.backend === 'string' && swarmMeta.backend ? swarmMeta.backend : undefined;
  return {
    board: {
      ...(title ? { title } : {}),
      ...(swarmId ? { swarmId } : {}),
      ...(backend ? { backend } : {}),
      members,
      messages
    },
    workerIds,
    activeWorkers,
    totalWorkers,
    killedWorkers,
    messageCount: messages.length
  };
}

export function readAntigravitySwarmBoardOutput(
  sessionId: string,
  env: NodeJS.ProcessEnv = process.env,
  since?: string | null
): AntigravityTaskOutput {
  const summary = readAntigravitySwarmSummary(sessionId, env);
  if (!summary) return { format: 'missing', version: null };
  return boardTaskOutput(summary.board, since);
}
