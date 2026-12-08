// Pure presentation model for first-party Patterm MCP tool calls. Turns raw
// harness tool inputs and JSON replies into quiet row headers and calm,
// scannable expanded blocks that match Patterm's native tool rows.

import { unwrapMcpCall, type TranscriptTool } from './integratedConversation';
import { bareToolName } from './assistantFocus';
import { formatToolDuration, isUnifiedPatch } from './toolDetail';

export type PattermTone = 'muted' | 'accent' | 'success' | 'warning' | 'destructive';

export interface PattermMetaItem {
  text: string;
  tone?: PattermTone | undefined;
}

export interface PattermMemoryNote {
  id?: string | undefined;
  text: string;
  importance?: 'low' | 'medium' | 'high' | undefined;
  projectId?: string | null | undefined;
  date?: string | undefined;
  author?: string | undefined;
  status?: 'active' | 'replaced' | 'forgotten' | undefined;
  replacedBy?: string | undefined;
}

export interface PattermMetaPart {
  label?: string | undefined;
  value?: string | undefined;
  projectId?: string | null | undefined;
  processId?: string | undefined;
  href?: string | undefined;
  mono?: boolean | undefined;
  tone?: PattermTone | undefined;
}

export interface PattermFieldItem {
  label: string;
  value?: string | undefined;
  projectId?: string | null | undefined;
  processId?: string | undefined;
  href?: string | undefined;
  tone?: PattermTone | undefined;
  mono?: boolean | undefined;
}

export interface PattermListItem {
  title: string;
  subtitle?: string | undefined;
  meta?: string | undefined;
  projectId?: string | null | undefined;
  processId?: string | undefined;
  href?: string | undefined;
  status?: 'pending' | 'in_progress' | 'completed' | 'failed' | 'running' | 'archived' | undefined;
}

export interface PattermConversationTurn {
  role: string;
  title?: string | undefined;
  text: string;
}

export type PattermSection =
  | { kind: 'memory-notes'; notes: PattermMemoryNote[]; empty?: string | undefined; footer?: string | undefined }
  | { kind: 'prose'; label?: string | undefined; text: string; markdown?: boolean | undefined; mono?: boolean | undefined; muted?: boolean | undefined; tone?: PattermTone | undefined }
  | { kind: 'meta-strip'; label?: string | undefined; parts: PattermMetaPart[] }
  | { kind: 'fields'; label?: string | undefined; items: PattermFieldItem[] }
  | { kind: 'list'; label?: string | undefined; items: PattermListItem[]; empty?: string | undefined; footer?: string | undefined }
  | { kind: 'messages'; label?: string | undefined; items: PattermConversationTurn[]; footer?: string | undefined }
  | { kind: 'notice'; text: string; tone?: PattermTone | undefined };

export interface PattermToolView {
  toolName: string;
  title: string;
  target?: string | undefined;
  meta: PattermMetaItem[];
  sections: PattermSection[];
  copyText?: string | undefined;
  rawInput?: string | undefined;
  rawOutput?: string | undefined;
  command?: string | undefined;
  patch?: string | undefined;
}

const PATTERM_TARGET = /^patterm[\w-]*:\s*(.+)$/i;
const TIMESTAMPS_HEADER = /^(?:Created At:[^\n]*\r?\n)?(?:Completed At:[^\n]*\r?\n)?/;
const MEMORY_LINE = /^-\s+(memory_[^\s\]]+)\s+\[(low|medium|high);\s*([^;\]]+);\s*(\d{4}-\d{2}-\d{2});\s*by\s+([^\]]+)\]\s+("(?:\\.|[^"\\])*")(?:\s+\[(active|replaced|forgotten)\])?$/;
const MEMORY_RETIRED_LINE = /^-\s+(memory_[^\s:]+):\s+(replaced|forgotten)(?:\s+by\s+(memory_\S+))?$/;
const MEMORY_OMITTED_LINE = /^\[(\d+)\s+older or larger notes not loaded[^\]]*\]$/;
const MEMORY_PRESSURE_LINE = /^\[Memory is about (\d+) tokens over its target/;

// Returns a structured display model for first-party Patterm MCP calls, or null
// for non-Patterm and third-party MCP tools.
export function buildPattermToolView(tool: TranscriptTool): PattermToolView | null {
  if (tool.family !== 'mcp') return null;
  const unwrapped = unwrapMcpCall(tool.name, tool.input);
  const targetMatch = tool.target ? PATTERM_TARGET.exec(tool.target) : null;
  const isPatterm = unwrapped.patterm || Boolean(targetMatch);
  if (!isPatterm) return null;
  const rawName = unwrapped.tool ?? targetMatch?.[1];
  if (!rawName) return null;
  const toolName = bareToolName(rawName);
  const args = unwrapped.args;
  const output = parseToolOutput(tool);
  const rawInput = Object.keys(args).length
    ? prettyJson(args)
    : typeof tool.input === 'string' && tool.input.trim()
      ? tool.input
      : tool.input && typeof tool.input === 'object' && Object.keys(tool.input as Record<string, unknown>).length
        ? prettyJson(tool.input)
        : undefined;
  const rawOutput = output.text || undefined;

  const built = formatKnownTool(toolName, args, output);
  return {
    toolName,
    title: built.title,
    target: built.target ? clip(built.target, 140) : undefined,
    meta: built.meta ?? [],
    sections: built.sections ?? [],
    copyText: built.copyText ?? rawOutput ?? rawInput,
    rawInput,
    rawOutput,
    ...(built.command ? { command: built.command } : {}),
    ...(built.patch ? { patch: built.patch } : {})
  };
}

interface ParsedOutput {
  json: Record<string, unknown> | unknown[] | null;
  text: string;
}

export interface NotifyUserRequest {
  title: string;
  message: string;
  urgency: 'low' | 'normal' | 'high';
  routedToParent: boolean;
}

// What a notify_user call asked the user, for its card in the conversation.
export function notifyUserRequest(tool: TranscriptTool): NotifyUserRequest {
  const args = unwrapMcpCall(tool.name, tool.input).args;
  const out = objectOf(parseToolOutput(tool).json);
  const urgency = str(args.urgency);
  return {
    title: str(args.title) ?? 'Needs your input',
    message: str(args.message) ?? '',
    urgency: urgency === 'low' || urgency === 'high' ? urgency : 'normal',
    routedToParent: str(out.status) === 'routed_to_parent'
  };
}

function parseToolOutput(tool: TranscriptTool): ParsedOutput {
  const raw = extractOutputText(tool);
  if (!raw) return { json: null, text: '' };
  const stripped = raw.replace(TIMESTAMPS_HEADER, '').trim();
  const parsed = tryParseJson(stripped);
  if (parsed && typeof parsed === 'object') {
    const wrappedText = unwrapMcpContentText(parsed);
    if (wrappedText !== null) {
      const inner = tryParseJson(wrappedText.trim());
      return { json: inner && typeof inner === 'object' ? inner as Record<string, unknown> | unknown[] : null, text: wrappedText };
    }
    return { json: parsed as Record<string, unknown> | unknown[], text: stripped };
  }
  return { json: null, text: stripped };
}

function extractOutputText(tool: TranscriptTool): string {
  if (typeof tool.output === 'string' && tool.output.trim()) return tool.output;
  const stateOutput = record(tool.state).output;
  if (typeof stateOutput === 'string' && stateOutput.trim()) return stateOutput;
  const fromState = unwrapMcpContentText(stateOutput);
  if (fromState) return fromState;
  if (typeof tool.result === 'string' && tool.result.trim()) return tool.result;
  const fromResult = unwrapMcpContentText(tool.result);
  if (fromResult) return fromResult;
  if (tool.result && typeof tool.result === 'object') return prettyJson(tool.result);
  return '';
}

function unwrapMcpContentText(value: unknown): string | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const content = (value as Record<string, unknown>).content;
  if (!Array.isArray(content)) return null;
  const parts = content
    .map((entry) => record(entry))
    .filter((entry) => typeof entry.text === 'string')
    .map((entry) => String(entry.text));
  return parts.length ? parts.join('\n') : null;
}

export interface ParsedMemoryText {
  notes: PattermMemoryNote[];
  omitted: number;
  pressureTokens: number | null;
  isDelta: boolean;
  deltaFrom?: number | undefined;
  deltaTo?: number | undefined;
  revision?: number | undefined;
  notice?: string | undefined;
}

export function parseMemoryText(text: string): ParsedMemoryText {
  const notes: PattermMemoryNote[] = [];
  let omitted = 0;
  let pressureTokens: number | null = null;
  let isDelta = false;
  let deltaFrom: number | undefined;
  let deltaTo: number | undefined;
  let revision: number | undefined;
  let notice: string | undefined;

  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    const noteMatch = MEMORY_LINE.exec(line);
    if (noteMatch) {
      let decoded = noteMatch[6]!;
      try { decoded = String(JSON.parse(decoded)); } catch { decoded = decoded.slice(1, -1); }
      const rawScope = noteMatch[3]!.trim();
      notes.push({
        id: noteMatch[1],
        importance: noteMatch[2] as 'low' | 'medium' | 'high',
        projectId: rawScope === 'workspace' ? null : rawScope,
        date: noteMatch[4],
        author: noteMatch[5]!.trim(),
        text: decoded,
        status: noteMatch[7] as 'active' | 'replaced' | 'forgotten' | undefined
      });
      continue;
    }
    const retiredMatch = MEMORY_RETIRED_LINE.exec(line);
    if (retiredMatch) {
      const status = retiredMatch[2] as 'replaced' | 'forgotten';
      notes.push({
        id: retiredMatch[1],
        text: '',
        status,
        replacedBy: retiredMatch[3]
      });
      continue;
    }
    const omittedMatch = MEMORY_OMITTED_LINE.exec(line);
    if (omittedMatch) { omitted = Number(omittedMatch[1]); continue; }
    const pressureMatch = MEMORY_PRESSURE_LINE.exec(line);
    if (pressureMatch) { pressureTokens = Number(pressureMatch[1]); continue; }
    const deltaHeader = /^\[Memory changes (\d+)\s*→\s*(\d+)\./.exec(line);
    if (deltaHeader) {
      isDelta = true;
      deltaFrom = Number(deltaHeader[1]);
      deltaTo = Number(deltaHeader[2]);
      revision = deltaTo;
      continue;
    }
    const snapshotHeader = /^\[Shared memory, revision (\d+)\./.exec(line);
    if (snapshotHeader) { revision = Number(snapshotHeader[1]); continue; }
    if (/^\[Changes from revision \d+ do not fit/.test(line)) {
      notice = line.replace(/^\[|\]$/g, '');
    }
  }
  return { notes, omitted, pressureTokens, isDelta, deltaFrom, deltaTo, revision, notice };
}

interface PartialView {
  title: string;
  target?: string | undefined;
  meta?: PattermMetaItem[] | undefined;
  sections?: PattermSection[] | undefined;
  copyText?: string | undefined;
  command?: string | undefined;
  patch?: string | undefined;
}

function formatKnownTool(name: string, args: Record<string, unknown>, output: ParsedOutput): PartialView {
  const out = objectOf(output.json);

  // --- Shared memory ---
  if (name === 'assistant_memory_write') return formatMemoryWrite(args, out);
  if (name === 'assistant_memory_search') return formatMemorySearch(args, out, output.text);
  if (name === 'assistant_memory_read') return formatMemoryRead(args, out, output.text);
  if (name === 'memory_review_activity') return formatMemoryReviewActivity(args, out);
  if (name === 'memory_review_checkpoint') {
    const rev = num(out.checkpointed_conversations ?? out.conversations);
    return {
      title: 'Memory checkpoint',
      target: str(out.message) ?? (rev !== undefined ? `${rev} conversations` : undefined),
      sections: compactFieldsSection(out)
    };
  }

  // --- Coordination & messaging ---
  if (name === 'send_message') return formatSendMessage(args, out, output.text);
  if (name === 'report_to_parent') return formatReportToParent(args, out);
  if (name === 'notify_user') return formatNotifyUser(args, out);
  if (name === 'request_close') return formatRequestClose(args, out);
  if (name === 'stay_quiet') {
    const reason = str(args.reason);
    return { title: 'Stay quiet', target: reason, sections: reason ? [{ kind: 'prose', text: reason }] : [] };
  }
  if (name === 'parent_request_reply' || name === 'agent_request_reply') return formatRequestReply(args, out);
  if (name === 'discord_reply') return formatDiscordReply(args, out);

  // --- Processes & sub-agents ---
  if (name === 'spawn_agent') return formatSpawnAgent(args, out);
  if (name === 'spawn_process') return formatSpawnProcess(args, out);
  if (name === 'list_processes') return formatListProcesses(args, out);
  if (name === 'get_project_status') return formatProjectStatus(out);
  if (name === 'get_conversation_output') return formatConversationOutput(args, out);
  if (name === 'get_process_output') return formatProcessOutput(args, out, output.text);
  if (name === 'get_process_status') return formatProcessStatus(args, out);
  if (name === 'get_process_ports') return formatProcessPorts(args, out);
  if (name === 'search_output') return formatSearchOutput(args, out);
  if (name === 'wait_for_pattern') return formatWaitForPattern(args, out);
  if (name === 'send_input') return formatSendInput(args, out);
  if (name === 'restart_process') return formatSimpleProcessAction('Restart process', args, out);
  if (name === 'stop_process') return formatSimpleProcessAction('Stop process', args, out);
  if (name === 'close_process') return formatSimpleProcessAction('Close process', args, out);
  if (name === 'rename_process' || name === 'session_rename') {
    const next = str(args.name, out.name);
    const pid = str(args.process_id, out.process_id);
    return {
      title: name === 'session_rename' ? 'Rename session' : 'Rename process',
      target: next,
      sections: metaStrip([
        ...(pid && isProcessId(pid) ? [{ processId: pid }] : []),
        ...(next ? [{ value: next }] : [])
      ])
    };
  }

  // --- Todos ---
  if (name === 'todo_create' || name === 'todo_update' || name === 'todo_get') return formatTodoSingle(name, args, out);
  if (name === 'todo_list') return formatTodoList(args, out);
  if (name === 'todo_delete') {
    return {
      title: 'Delete todo',
      target: shortId(str(args.todo_id)),
      meta: out.deleted ? [{ text: 'deleted' }] : [],
      sections: metaStrip([{ value: str(args.todo_id), mono: true }])
    };
  }
  if (name === 'todo_assign' || name === 'todo_unassign' || name === 'todo_dependency_add' || name === 'todo_dependency_remove' || name.startsWith('todo_lease_')) {
    return formatTodoRelation(name, args, out);
  }

  // --- Scratchpads ---
  if (name === 'scratchpad_create' || name === 'scratchpad_update' || name === 'scratchpad_append' || name === 'scratchpad_get') {
    return formatScratchpadSingle(name, args, out);
  }
  if (name === 'scratchpad_list') return formatScratchpadList(args, out);
  if (name === 'scratchpad_delete' || name === 'scratchpad_attach' || name === 'scratchpad_detach') {
    const titles: Record<string, string> = {
      scratchpad_delete: 'Delete scratchpad',
      scratchpad_attach: 'Attach scratchpad',
      scratchpad_detach: 'Detach scratchpad'
    };
    return {
      title: titles[name]!,
      target: shortId(str(args.scratchpad_id)),
      sections: metaStrip([
        { value: str(args.scratchpad_id), mono: true },
        ...(str(args.session_id) ? [{ value: str(args.session_id), mono: true }] : [])
      ])
    };
  }

  // --- References ---
  if (name === 'reference_attach' || name === 'reference_update') return formatReferenceSingle(name, args, out);
  if (name === 'reference_list') return formatReferenceList(args, out);
  if (name === 'reference_detach') {
    return {
      title: 'Detach link',
      target: shortId(str(args.reference_id)),
      sections: metaStrip([{ value: str(args.reference_id), mono: true }])
    };
  }

  // --- Session context & decisions ---
  if (name === 'session_context') return formatSessionContext(out);
  if (name === 'store_decision') return formatStoreDecision(args, out);
  if (name === 'list_decisions') return formatListDecisions(out);

  // --- Worktrees & diffs ---
  if (name.startsWith('worktree_')) return formatWorktree(name, args, out);
  if (name === 'diff_current') return formatDiffCurrent(out);
  if (name === 'diff_file') return formatDiffFile(args, out, output.text);

  // --- Timers ---
  if (name.startsWith('timer_')) return formatTimer(name, args, out, output.json);

  // --- Routines ---
  if (name.startsWith('routine_')) return formatRoutine(name, args, out);

  // --- Status labels ---
  if (name === 'status_set') {
    const label = args.label === null ? null : str(args.label, out.status_label, objectOf(out.label).name);
    return {
      title: label === null ? 'Clear status' : 'Set status',
      target: label ?? undefined,
      sections: []
    };
  }
  if (name === 'status_label_list') {
    const labels = arr(out.labels).map(record);
    return {
      title: 'Status labels',
      meta: labels.length ? [{ text: `${labels.length} ${plural(labels.length, 'label')}` }] : [],
      sections: [{
        kind: 'list',
        items: labels.map((item) => ({
          title: str(item.name) ?? 'Label',
          subtitle: str(item.description),
          meta: str(item.color)
        })),
        empty: 'No status labels configured.'
      }]
    };
  }
  if (name === 'status_label_create') {
    return {
      title: 'Create status label',
      target: str(args.name, out.name),
      sections: metaStrip([{ value: str(args.name, out.name) }, { value: str(args.color, out.color) }])
    };
  }

  // --- History & search ---
  if (name === 'history_list') return formatHistoryList(args, out);
  if (name === 'history_get') return formatHistoryGet(args, out);
  if (name === 'search_conversation_history' || name === 'search') return formatSearch(name, args, out);

  // --- Browser & secrets ---
  if (name === 'browser_open') {
    const cdp = str(out.cdp_url, out.cdpUrl);
    return {
      title: 'Open browser',
      target: cdp ? 'Chrome ready' : undefined,
      sections: metaStrip([{ label: 'CDP', value: cdp, mono: true }])
    };
  }
  if (name === 'browser_request_help') {
    const reason = str(args.reason);
    return {
      title: 'Request browser help',
      target: reason,
      sections: reason ? [{ kind: 'prose', text: reason }] : []
    };
  }
  if (name === 'browser_fill_secret') {
    const secret = str(args.secret);
    const selector = str(args.selector);
    return {
      title: 'Fill secret',
      target: secret ? `${secret}${selector ? ` → ${selector}` : ''}` : selector,
      meta: str(args.field) ? [{ text: str(args.field)! }] : [],
      sections: metaStrip([
        { value: secret, mono: true },
        { value: str(args.field) },
        { value: selector, mono: true }
      ])
    };
  }
  if (name === 'secret_request') return formatSecretRequest(args, out);
  if (name === 'secret_list') return formatSecretList(out);
  if (name === 'secret_run') return formatSecretRun(args, out, output.text);
  if (name === 'secret_write') return formatSecretWrite(args, out);

  // --- Assistant, harnesses, notifications, figures, hosts, meta ---
  if (name === 'assistant_overview') return formatAssistantOverview(out);
  if (name === 'assistant_focus_set') {
    const enabled = typeof args.enabled === 'boolean' ? args.enabled : typeof out.enabled === 'boolean' ? out.enabled : undefined;
    return {
      title: 'Focus mode',
      target: enabled === undefined ? undefined : enabled ? 'On' : 'Off',
      sections: []
    };
  }
  if (name === 'assistant_focus') return formatAssistantFocus(out);
  if (name === 'assistant_project_list') return formatAssistantProjectList(out);
  if (name === 'assistant_project_create' || name === 'assistant_project_rename') {
    return {
      title: name === 'assistant_project_create' ? 'Register project' : 'Rename project',
      target: str(args.name, out.name, args.path),
      sections: metaStrip([
        { value: str(args.path, out.path), mono: true },
        ...(str(args.project_id, out.id) ? [{ projectId: str(args.project_id, out.id) }] : [])
      ])
    };
  }
  if (name === 'harness_list' || name === 'harness_presets' || name === 'harness_models') return formatHarnessTool(name, args, out);
  if (name === 'notification_list') return formatNotificationList(out);
  if (name === 'template_list' || name === 'template_get' || name === 'template_publish' || name === 'html_preview' || name === 'html_render') {
    return formatFigureTools(name, args, out);
  }
  if (name === 'host_read') {
    const host = str(args.host);
    const remoteTool = str(args.tool);
    return {
      title: 'Host read',
      target: [host, remoteTool].filter(Boolean).join(': ') || undefined,
      sections: output.text ? [{ kind: 'prose', text: output.text, mono: true }] : []
    };
  }
  if (name === 'help') return formatHelp(args, out, output.text);
  if (name === 'execute') return formatExecute(args, out, output.text);
  if (name === 'whoami') return formatWhoami(out);

  return formatGenericPattermTool(name, args, out, output.text);
}

// ============================================================================
// Memory tools
// ============================================================================

function formatMemoryWrite(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const mode = str(args.mode) ?? 'note';
  const rawLines = arr(args.lines).map(record);
  const replaces = strArray(args.replaces);
  const retired = strArray(out.retired).length ? strArray(out.retired) : replaces;
  const ids = strArray(out.ids);
  const evidence = str(args.evidence);
  const pressure = objectOf(out.pressure);
  const isForget = (mode === 'supersede' || mode === 'compress') && rawLines.length === 0;

  const title = isForget ? 'Forget memory'
    : mode === 'supersede' ? 'Supersede memory'
      : mode === 'compress' ? 'Compress memory'
        : 'Memory write';

  const notes: PattermMemoryNote[] = rawLines.flatMap((line, index): PattermMemoryNote[] => {
    const text = str(line.text);
    if (!text) return [];
    const importance = importanceOf(line.importance);
    const projectId = line.project_id === null ? null : str(line.project_id) ?? null;
    return [{ id: ids[index], text, importance, projectId }];
  });

  const target = notes[0]?.text
    ?? (retired.length === 1 ? shortId(retired[0]) : retired.length > 1 ? `${retired.length} notes` : undefined);

  const meta: PattermMetaItem[] = [];
  if (notes.length > 1) meta.push({ text: `${notes.length} notes` });
  else if (notes.length === 1 && notes[0]!.importance) meta.push({ text: notes[0]!.importance });
  if (retired.length && notes.length) meta.push({ text: `replaces ${retired.length}` });
  else if (retired.length && !notes.length) meta.push({ text: `${retired.length} forgotten` });

  const footerParts: string[] = [];
  if (retired.length) {
    footerParts.push(`${notes.length ? 'Replaces' : 'Forgets'} ${retired.map(shortId).join(', ')}`);
  }
  if (evidence) footerParts.push(`Evidence: ${evidence}`);

  const sections: PattermSection[] = [];
  if (notes.length) {
    sections.push({
      kind: 'memory-notes',
      notes,
      footer: footerParts.length ? footerParts.join(' · ') : undefined
    });
  } else if (footerParts.length) {
    sections.push({ kind: 'notice', text: footerParts.join(' · '), tone: 'muted' });
  }
  const overTokens = num(pressure.overTargetApproxTokens);
  if (overTokens && overTokens > 0) {
    sections.push({ kind: 'notice', text: `Memory is ~${overTokens} tokens over its target budget.`, tone: 'warning' });
  }

  return {
    title,
    target,
    meta,
    sections,
    copyText: notes.map((note) => note.text).join('\n') || undefined
  };
}

function formatMemorySearch(args: Record<string, unknown>, out: Record<string, unknown>, rawText: string): PartialView {
  const query = str(args.query);
  const ids = strArray(args.ids);
  const history = args.history === true;
  const hasProjectFilter = 'project_id' in args && args.project_id !== undefined;
  const projectFilter = args.project_id === null ? null : str(args.project_id);
  const truncatedText = !str(out.text) && !Object.keys(out).length ? extractTruncatedJsonString(rawText, 'text') : null;
  const text = str(out.text) ?? truncatedText ?? '';
  const truncated = truncatedText !== null;
  const parsed = parseMemoryText(text);
  const omitted = num(out.omitted) ?? parsed.omitted;

  const target = query ?? (ids.length === 1 ? shortId(ids[0]) : ids.length > 1 ? `${ids.length} IDs` : undefined);
  const meta: PattermMetaItem[] = [];
  if (text) meta.push({ text: `${parsed.notes.length}${truncated ? '+' : ''} ${plural(parsed.notes.length, 'match', 'matches')}` });
  if (history) meta.push({ text: 'with history' });

  const scopeParts: PattermMetaPart[] = [];
  if (hasProjectFilter) scopeParts.push({ projectId: projectFilter ?? null });
  if (history) scopeParts.push({ value: 'including history' });

  const footerParts: string[] = [];
  if (omitted > 0) footerParts.push(`${omitted} older or larger ${plural(omitted, 'note')} not loaded.`);
  if (truncated) footerParts.push('Output was truncated.');

  const sections: PattermSection[] = [];
  if (scopeParts.length) sections.push({ kind: 'meta-strip', parts: scopeParts });
  if (truncated && !parsed.notes.length) {
    sections.push({ kind: 'notice', text: 'Output was truncated before any complete notes.', tone: 'muted' });
  } else if (text || Object.keys(out).length) {
    sections.push({
      kind: 'memory-notes',
      notes: parsed.notes,
      empty: 'No matching memory notes.',
      footer: footerParts.length ? footerParts.join(' ') : undefined
    });
  }

  return {
    title: 'Memory search',
    target,
    meta,
    sections,
    copyText: parsed.notes.map(formatNotePlain).join('\n') || undefined
  };
}

function formatMemoryRead(args: Record<string, unknown>, out: Record<string, unknown>, rawText: string): PartialView {
  const since = num(args.since_revision);
  const enabled = typeof out.enabled === 'boolean' ? out.enabled : undefined;
  const revision = num(out.revision);
  const requiresRefresh = out.requiresRefresh === true;
  const pressure = objectOf(out.pressure);
  const truncatedText = !str(out.text) && !Object.keys(out).length ? extractTruncatedJsonString(rawText, 'text') : null;
  const text = str(out.text) ?? truncatedText ?? '';
  const truncated = truncatedText !== null;
  const parsed = parseMemoryText(text);

  const target = enabled === false
    ? 'Disabled'
    : since !== undefined
      ? (revision !== undefined ? `Changes ${since} → ${revision}` : `Since rev ${since}`)
      : (revision !== undefined ? `Snapshot · rev ${revision}` : 'Snapshot');

  const meta: PattermMetaItem[] = [];
  if (enabled === false) {
    meta.push({ text: 'off' });
  } else if (requiresRefresh) {
    meta.push({ text: 'refresh needed', tone: 'warning' });
  } else if (text) {
    const count = parsed.notes.length;
    meta.push({ text: `${count}${truncated ? '+' : ''} ${parsed.isDelta || since !== undefined ? plural(count, 'change') : plural(count, 'note')}` });
  }

  const footerParts: string[] = [];
  if (parsed.omitted > 0) footerParts.push(`${parsed.omitted} older or larger ${plural(parsed.omitted, 'note')} not loaded.`);
  if (truncated) footerParts.push('Output was truncated.');

  const sections: PattermSection[] = [];
  if (enabled === false) {
    sections.push({ kind: 'notice', text: 'Saved memory is disabled.', tone: 'muted' });
  } else if (requiresRefresh) {
    sections.push({ kind: 'notice', text: parsed.notice ?? 'Changes did not fit; full snapshot refresh required.', tone: 'warning' });
  } else if (truncated && !parsed.notes.length) {
    sections.push({ kind: 'notice', text: 'Output was truncated before any complete notes.', tone: 'muted' });
  } else if (text) {
    sections.push({
      kind: 'memory-notes',
      notes: parsed.notes,
      empty: parsed.isDelta || since !== undefined ? 'No memory changes.' : 'No saved memory notes.',
      footer: footerParts.length ? footerParts.join(' ') : undefined
    });
  }
  const overTokens = num(pressure.overTargetApproxTokens) ?? parsed.pressureTokens;
  if (overTokens && overTokens > 0) {
    sections.push({ kind: 'notice', text: `Memory is ~${overTokens} tokens over its target budget.`, tone: 'warning' });
  }

  return {
    title: 'Memory read',
    target,
    meta,
    sections,
    copyText: parsed.notes.map(formatNotePlain).join('\n') || undefined
  };
}

function formatMemoryReviewActivity(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const conversations = arr(out.conversations).map(record);
  const coverage = str(out.coverage);
  const meta: PattermMetaItem[] = [];
  if (conversations.length) meta.push({ text: `${conversations.length} ${plural(conversations.length, 'conversation')}` });
  if (coverage) meta.push({ text: coverage });
  return {
    title: 'Memory review',
    target: str(args.project_id),
    meta,
    sections: conversations.length ? [{
      kind: 'list',
      items: conversations.map((conv) => {
        const msgs = arr(conv.messages);
        return {
          title: str(conv.title, conv.conversation_id) ?? 'Conversation',
          projectId: str(conv.project_id),
          meta: msgs.length ? `${msgs.length} ${plural(msgs.length, 'message')}` : undefined
        };
      })
    }] : compactFieldsSection(out)
  };
}

// ============================================================================
// Coordination & messaging
// ============================================================================

function formatSendMessage(args: Record<string, unknown>, out: Record<string, unknown>, rawText: string): PartialView {
  const recipient = str(args.target_process_id);
  const body = str(args.message) ?? '';
  const delivery = str(out.delivery, out.status);
  const detail = str(out.detail);
  const ok = out.ok === true || rawText === 'ok' || rawText === '"ok"';

  const meta: PattermMetaItem[] = [];
  if (delivery === 'uncertain' || delivery === 'bounced') meta.push({ text: delivery, tone: 'warning' });
  else if (delivery === 'queued') meta.push({ text: 'queued' });
  else if (delivery === 'delivered' || ok) meta.push({ text: 'sent' });

  const sections: PattermSection[] = [];
  // ProcessMention already sits beside the row for process_N; only show To for aliases like "assistant"/"parent".
  if (recipient && !isProcessId(recipient)) {
    sections.push({ kind: 'meta-strip', parts: [{ label: 'To', value: recipient }] });
  }
  if (body) sections.push({ kind: 'prose', text: body, markdown: true });
  if (detail) {
    sections.push({ kind: 'notice', text: detail, tone: delivery === 'uncertain' || delivery === 'bounced' ? 'warning' : 'muted' });
  }

  return {
    title: 'Send message',
    target: firstLine(body) ?? (!isProcessId(recipient) ? recipient : undefined),
    meta,
    sections,
    copyText: body || undefined
  };
}

function formatReportToParent(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const status = str(args.status, out.status) ?? 'completed';
  const title = str(args.title);
  const body = str(args.body) ?? '';
  const tone: PattermTone | undefined = status === 'failed' ? 'destructive' : status === 'blocked' ? 'warning' : undefined;
  const sections: PattermSection[] = [];
  if (body) sections.push({ kind: 'prose', text: body, markdown: true });
  return {
    title: 'Report',
    target: title ?? firstLine(body),
    meta: [{ text: status.replaceAll('_', ' '), tone }],
    sections,
    copyText: body || title
  };
}

function formatNotifyUser(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const title = str(args.title);
  const message = str(args.message);
  const urgency = str(args.urgency);
  const status = str(out.status);
  const meta: PattermMetaItem[] = [];
  if (urgency && urgency !== 'normal') meta.push({ text: urgency, tone: urgency === 'high' ? 'warning' : undefined });
  if (status === 'routed_to_parent') meta.push({ text: 'routed to parent' });
  return {
    title: 'Notify user',
    target: title ?? firstLine(message),
    meta,
    sections: message ? [{ kind: 'prose', text: message, markdown: true }] : [],
    copyText: [title, message].filter(Boolean).join('\n\n') || undefined
  };
}

function formatRequestClose(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const summary = str(args.summary);
  const status = str(out.status);
  return {
    title: 'Request close',
    target: firstLine(summary),
    meta: status ? [{ text: status.replaceAll('_', ' ') }] : [],
    sections: summary ? [{ kind: 'prose', text: summary, markdown: true }] : [],
    copyText: summary
  };
}

function formatRequestReply(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const decision = str(args.decision);
  const pid = str(args.process_id);
  const answers = Array.isArray(args.answers) ? args.answers.flatMap((group) => Array.isArray(group) ? [group.map(String).join(', ')] : []) : [];
  const sections: PattermSection[] = [
    ...metaStrip([
      ...(pid && isProcessId(pid) ? [{ processId: pid }] : []),
      { value: decision, tone: decision === 'reject' ? 'destructive' : decision === 'escalate' ? 'warning' : undefined }
    ]),
    ...(answers.length ? [{ kind: 'prose' as const, text: answers.join('\n') }] : []),
    ...(str(out.message) ? [{ kind: 'notice' as const, text: str(out.message)! }] : [])
  ];
  return { title: 'Reply to request', target: decision, sections };
}

function formatDiscordReply(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const text = str(args.text) ?? '';
  const messageId = str(args.message_id);
  return {
    title: 'Discord reply',
    target: firstLine(text),
    meta: text ? [{ text: `${text.length} chars` }] : [],
    sections: [
      ...(text ? [{ kind: 'prose' as const, text }] : []),
      ...(messageId ? [{ kind: 'notice' as const, text: `Replying to ${messageId}${str(out.status) ? ` · ${str(out.status)}` : ''}`, tone: 'muted' as const }] : [])
    ],
    copyText: text || undefined
  };
}

// ============================================================================
// Processes & sub-agents
// ============================================================================

function formatSpawnAgent(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const name = str(args.name, out.name);
  const preset = str(args.preset);
  const agent = str(args.agent);
  const model = str(args.model);
  const reasoning = str(args.reasoning);
  const tier = str(args.service_tier);
  const convId = str(args.conversation_id);
  const worktreeId = str(args.worktree_id);
  const detached = args.detached === true;
  const prompt = str(args.prompt);
  const instructions = str(args.agent_instructions);
  const spawnedId = str(out.process_id);

  const meta: PattermMetaItem[] = [];
  if (preset) meta.push({ text: preset });
  else if (agent) meta.push({ text: agent });
  if (detached) meta.push({ text: 'detached' });

  const specParts: PattermMetaPart[] = [
    ...(preset ? [{ value: preset }] : []),
    ...(agent ? [{ value: agent }] : []),
    ...(model ? [{ value: model }] : []),
    ...(reasoning ? [{ value: `${reasoning} reasoning` }] : []),
    ...(tier ? [{ value: tier }] : []),
    ...(convId ? [{ label: 'resuming', value: shortId(convId), mono: true }] : []),
    ...(worktreeId ? [{ value: shortId(worktreeId), mono: true }] : []),
    ...(str(args.project_id) ? [{ projectId: str(args.project_id) }] : []),
    ...(detached ? [{ value: 'detached' }] : [])
  ];

  const sections: PattermSection[] = [];
  if (specParts.length) sections.push({ kind: 'meta-strip', parts: specParts });
  if (prompt) sections.push({ kind: 'prose', label: instructions ? 'Prompt' : undefined, text: prompt, markdown: true });
  if (instructions) sections.push({ kind: 'prose', label: prompt ? 'Instructions' : undefined, text: instructions, markdown: true });

  return {
    title: convId ? 'Resume agent' : 'Spawn agent',
    target: (spawnedId ? firstLine(prompt) : undefined) ?? name ?? preset ?? agent ?? shortId(convId),
    meta,
    sections,
    copyText: prompt ?? instructions ?? name
  };
}

function formatSpawnProcess(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const argv = strArray(args.argv);
  const command = args.shell === true ? argv.join(' ') : argv.map(shellQuoteArg).join(' ');
  const name = str(args.name, out.name);
  const kind = str(args.kind, out.kind);
  const cwd = str(args.working_dir);
  const pid = str(out.process_id);
  return {
    title: kind === 'terminal' ? 'Spawn terminal' : 'Spawn process',
    target: name ?? (command || undefined),
    meta: kind ? [{ text: kind }] : [],
    command: command || undefined,
    sections: metaStrip([
      ...(pid && isProcessId(pid) ? [{ processId: pid }] : []),
      ...(cwd ? [{ value: cwd, mono: true }] : []),
      ...(args.detached === true ? [{ value: 'detached' }] : [])
    ]),
    copyText: command || name
  };
}

function formatListProcesses(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const items = arr(out.processes).map(record);
  const omitted = num(out.omitted) ?? 0;
  const unavailable = strArray(out.unavailable_hosts);
  const filter = [str(args.kind), str(args.status) === 'all' ? 'all' : undefined].filter(Boolean).join(' · ') || undefined;
  const sections: PattermSection[] = [];
  if (out.processes) {
    sections.push({
      kind: 'list',
      items: items.map(processListItem),
      empty: 'No matching processes.',
      footer: omitted > 0 ? `${omitted} more not shown.` : undefined
    });
  }
  if (unavailable.length) {
    sections.push({ kind: 'notice', text: `Unavailable hosts: ${unavailable.join(', ')}`, tone: 'warning' });
  }
  return {
    title: 'List processes',
    target: filter,
    meta: out.processes ? [{ text: `${items.length} ${plural(items.length, 'process', 'processes')}` }] : [],
    sections
  };
}

function formatProjectStatus(out: Record<string, unknown>): PartialView {
  const project = objectOf(out.project);
  const processes = arr(out.processes).map(record);
  const running = processes.filter((item) => str(item.status) === 'running');
  const shown = running.length ? running : processes.slice(0, 12);
  const hidden = processes.length - shown.length;
  const projectPath = str(project.path);

  const sections: PattermSection[] = [];
  if (shown.length) {
    sections.push({
      kind: 'list',
      items: shown.map(processListItem),
      footer: hidden > 0 ? `${hidden} closed or exited not shown.` : undefined
    });
  }
  const unavailable = strArray(out.unavailable_hosts);
  if (unavailable.length) sections.push({ kind: 'notice', text: `Unavailable hosts: ${unavailable.join(', ')}`, tone: 'warning' });

  return {
    title: 'Project status',
    target: projectPath ? basename(projectPath) : undefined,
    meta: out.processes ? [{ text: `${running.length} running` }] : [],
    sections
  };
}

function processListItem(item: Record<string, unknown>): PattermListItem {
  const status = str(item.status);
  const activity = str(item.activity);
  const label = str(item.status_label);
  const host = str(item.host);
  const pid = str(item.process_id);
  const meta = [label ?? (activity === 'working' ? 'working' : status !== 'running' ? status : undefined), host ? `on ${host}` : undefined].filter(Boolean).join(' · ') || undefined;
  return {
    title: str(item.name, item.process_id) ?? 'Process',
    meta,
    processId: pid && isProcessId(pid) ? pid : undefined,
    status: activity === 'working' ? 'running' : status === 'failed' ? 'failed' : status === 'closed' || status === 'exited' ? 'archived' : undefined
  };
}

function formatConversationOutput(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const turn = objectOf(out.turn);
  const turnState = str(turn.state);
  const messages = arr(out.messages).map(record);
  const latest = str(out.latest_answer);
  const lastReport = objectOf(out.last_report);
  const reportBody = str(lastReport.body);
  const hasMore = out.has_more === true;

  const meta: PattermMetaItem[] = [];
  if (turnState) meta.push({ text: turnState });
  if (messages.length) meta.push({ text: `${messages.length} ${plural(messages.length, 'message')}` });

  const sections: PattermSection[] = [];
  if (reportBody) {
    sections.push({
      kind: 'prose',
      label: `Last report${str(lastReport.status) ? ` · ${str(lastReport.status)}` : ''}`,
      text: reportBody,
      markdown: true
    });
  }
  const turns: PattermConversationTurn[] = messages.flatMap((msg): PattermConversationTurn[] => {
    const text = str(msg.text, msg.content);
    if (!text) return [];
    return [{ role: str(msg.role, msg.kind) ?? 'message', title: str(msg.title), text }];
  });
  if (turns.length) {
    sections.push({ kind: 'messages', items: turns, footer: hasMore ? 'Earlier messages available.' : undefined });
  } else if (latest) {
    sections.push({ kind: 'prose', text: latest, markdown: true });
  }
  if (out.stale === true) sections.push({ kind: 'notice', text: 'Read from imported history; may lag behind the live session.', tone: 'muted' });

  return {
    title: 'Read conversation',
    target: !isProcessId(str(args.process_id)) ? str(args.process_id) : undefined,
    meta,
    sections,
    copyText: latest ?? reportBody ?? turns.map((t) => `${t.role}: ${t.text}`).join('\n\n')
  };
}

function formatProcessOutput(args: Record<string, unknown>, out: Record<string, unknown>, rawText: string): PartialView {
  const raw = [out.content, out.output, out.text].find((value): value is string => typeof value === 'string' && value.trim().length > 0);
  const text = raw ?? (Object.keys(out).length ? '' : rawText);
  const mode = str(out.mode, args.mode);
  const lines = text ? text.replace(/\n$/, '').split('\n').length : 0;
  const sections: PattermSection[] = text
    ? [{ kind: 'prose', text: text.replace(/\n$/, ''), mono: true }]
    : [{ kind: 'notice', text: 'No output captured.' }];
  if (out.truncated === true) sections.push({ kind: 'notice', text: 'Output truncated.', tone: 'muted' });
  return {
    title: 'Process output',
    target: mode,
    meta: lines ? [{ text: `${lines} ${plural(lines, 'line')}` }] : [],
    sections,
    copyText: text || undefined
  };
}

function formatProcessStatus(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const status = str(out.status);
  const activity = str(out.activity);
  return {
    title: 'Process status',
    target: str(out.name) ?? (!isProcessId(str(args.process_id)) ? str(args.process_id) : undefined),
    meta: [
      ...(status ? [{ text: status, tone: status === 'failed' ? 'destructive' as const : undefined }] : []),
      ...(activity ? [{ text: activity }] : [])
    ],
    sections: compactFieldsSection(out)
  };
}

function formatProcessPorts(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const ports = arr(out.ports).map(record);
  return {
    title: 'Process ports',
    target: !isProcessId(str(args.process_id)) ? str(args.process_id) : undefined,
    meta: out.ports ? [{ text: `${ports.length} ${plural(ports.length, 'port')}` }] : [],
    sections: [{
      kind: 'list',
      items: ports.map((item) => ({
        title: `:${String(item.port ?? '?')}`,
        subtitle: str(item.address, item.url, item.protocol),
        href: str(item.url)
      })),
      empty: 'No listening ports found.'
    }]
  };
}

function formatSearchOutput(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const pattern = str(args.pattern);
  const matches = arr(out.matches);
  return {
    title: 'Search output',
    target: pattern,
    meta: out.matches ? [{ text: `${matches.length} ${plural(matches.length, 'match', 'matches')}` }] : [],
    sections: matches.length
      ? [{ kind: 'prose', text: matches.map((m) => typeof m === 'string' ? m : str(record(m).line, record(m).text) ?? JSON.stringify(m)).join('\n'), mono: true }]
      : [{ kind: 'notice', text: 'No matching lines.' }]
  };
}

function formatWaitForPattern(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const pattern = str(args.pattern);
  const body = str(args.body);
  return {
    title: 'Wait for output',
    target: pattern,
    meta: str(out.status) ? [{ text: str(out.status)! }] : [],
    sections: [
      ...metaStrip([
        ...(num(args.timeout_seconds) !== undefined ? [{ label: 'timeout', value: formatToolDuration(num(args.timeout_seconds)! * 1000) }] : []),
        ...(str(args.label) ? [{ value: str(args.label) }] : [])
      ]),
      ...(body ? [{ kind: 'prose' as const, text: body }] : [])
    ]
  };
}

function formatSendInput(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const kind = str(args.kind);
  const text = str(args.text);
  const key = str(args.key);
  const tail = str(out.output, out.tail);
  return {
    title: 'Send input',
    target: key ? `key ${key}` : firstLine(text),
    meta: kind ? [{ text: kind }] : [],
    sections: [
      ...(text ? [{ kind: 'prose' as const, text, mono: true }] : []),
      ...(tail ? [{ kind: 'prose' as const, label: 'Output', text: tail, mono: true }] : [])
    ],
    copyText: text ?? key
  };
}

function formatSimpleProcessAction(title: string, args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const pid = str(args.process_id, out.process_id);
  const status = str(out.status);
  return {
    title,
    target: str(out.name) ?? (!isProcessId(pid) ? pid : undefined),
    meta: status ? [{ text: status }] : [],
    sections: metaStrip([
      ...(pid && isProcessId(pid) ? [{ processId: pid }] : []),
      ...(status ? [{ value: status }] : [])
    ])
  };
}

// ============================================================================
// Todos, scratchpads, references, decisions, session context
// ============================================================================

function formatTodoSingle(name: string, args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const titles: Record<string, string> = { todo_create: 'Create todo', todo_update: 'Update todo', todo_get: 'Read todo' };
  const title = str(args.title, out.title);
  const status = str(args.status, out.status);
  const priority = str(args.priority, out.priority);
  const notes = str(args.notes, out.notes);

  const meta: PattermMetaItem[] = [];
  if (priority && priority !== 'medium') meta.push({ text: priority });
  if (status) meta.push({ text: status.replaceAll('_', ' ') });

  const sections: PattermSection[] = [];
  if (out.blocked === true) sections.push({ kind: 'notice', text: 'Blocked by an open dependency.', tone: 'warning' });
  if (notes) sections.push({ kind: 'prose', text: notes, markdown: true });

  return { title: titles[name]!, target: title ?? shortId(str(args.todo_id)), meta, sections, copyText: [title, notes].filter(Boolean).join('\n\n') };
}

function formatTodoList(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const items = arr(out.items).map(record);
  const total = num(out.total) ?? items.length;
  const filter = [str(args.query), str(args.status)?.replaceAll('_', ' '), str(args.priority)].filter(Boolean).join(' · ') || undefined;
  return {
    title: 'List todos',
    target: filter,
    meta: out.items ? [{ text: `${total} ${plural(total, 'todo')}` }] : [],
    sections: [{
      kind: 'list',
      items: items.map((item) => ({
        title: str(item.title) ?? 'Untitled todo',
        meta: str(item.priority) && str(item.priority) !== 'medium' ? str(item.priority) : undefined,
        status: mapTodoStatus(str(item.status))
      })),
      empty: 'No matching todos.',
      footer: total > items.length ? `Showing ${items.length} of ${total}.` : undefined
    }]
  };
}

function formatTodoRelation(name: string, args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const map: Record<string, string> = {
    todo_assign: 'Assign todo',
    todo_unassign: 'Unassign todo',
    todo_dependency_add: 'Add todo blocker',
    todo_dependency_remove: 'Remove todo blocker',
    todo_lease_acquire: 'Acquire todo lease',
    todo_lease_renew: 'Renew todo lease',
    todo_lease_release: 'Release todo lease'
  };
  return {
    title: map[name] ?? humanizeToolName(name),
    target: str(out.title) ?? shortId(str(args.todo_id)),
    sections: metaStrip([
      ...(str(args.assignee_id) ? [{ label: 'assignee', value: str(args.assignee_id) }] : []),
      ...(str(args.blocker_id) ? [{ label: 'blocker', value: shortId(str(args.blocker_id)), mono: true }] : []),
      ...(num(args.ttl_seconds) !== undefined ? [{ label: 'TTL', value: formatToolDuration(num(args.ttl_seconds)! * 1000) }] : [])
    ])
  };
}

function formatScratchpadSingle(name: string, args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const titles: Record<string, string> = {
    scratchpad_create: 'Create scratchpad',
    scratchpad_update: 'Update scratchpad',
    scratchpad_append: 'Append scratchpad',
    scratchpad_get: 'Read scratchpad'
  };
  const title = str(args.title, out.title);
  const body = name === 'scratchpad_append' ? str(args.body) : str(out.body, args.body);
  const status = str(out.status, args.status);
  const totalLines = num(out.total_lines);

  const meta: PattermMetaItem[] = [];
  if (status === 'archived') meta.push({ text: 'archived' });
  if (totalLines !== undefined) meta.push({ text: `${totalLines} ${plural(totalLines, 'line')}` });

  const sections: PattermSection[] = [];
  if (body) sections.push({ kind: 'prose', text: body, markdown: true });
  if (out.truncated === true) sections.push({ kind: 'notice', text: `Truncated at ${totalLines ?? 'limit'} lines.`, tone: 'muted' });

  return { title: titles[name]!, target: title ?? shortId(str(args.scratchpad_id)), meta, sections, copyText: body ?? title };
}

function formatScratchpadList(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const items = arr(out.items).map(record);
  const total = num(out.total) ?? items.length;
  return {
    title: 'List scratchpads',
    target: [str(args.query), str(args.status)].filter(Boolean).join(' · ') || undefined,
    meta: out.items ? [{ text: `${total} ${plural(total, 'scratchpad')}` }] : [],
    sections: [{
      kind: 'list',
      items: items.map((item) => ({
        title: str(item.title) ?? 'Untitled scratchpad',
        meta: str(item.status) === 'archived' ? 'archived' : undefined,
        status: str(item.status) === 'archived' ? 'archived' : undefined
      })),
      empty: 'No matching scratchpads.'
    }]
  };
}

function formatReferenceSingle(name: string, args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const url = str(args.url, out.url);
  const title = str(args.title, out.title);
  const identifier = str(args.identifier, out.identifier);
  const type = str(args.resource_type, out.resource_type);
  const provider = str(args.provider, out.provider);
  const rightMeta = [provider && provider !== 'generic' ? provider : undefined, type && type !== 'generic' ? type.replaceAll('_', ' ') : undefined].filter(Boolean).join(' · ') || undefined;
  return {
    title: name === 'reference_attach' ? 'Attach link' : 'Update link',
    target: title ?? identifier ?? url,
    meta: type && type !== 'generic' ? [{ text: type.replaceAll('_', ' ') }] : [],
    sections: url ? [{
      kind: 'list',
      items: [{
        title: title ?? identifier ?? url,
        subtitle: url,
        href: safeUrl(url),
        meta: rightMeta
      }]
    }] : [],
    copyText: url ?? title
  };
}

function formatReferenceList(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const items = arr(out.items).map(record);
  const total = num(out.total) ?? items.length;
  return {
    title: 'List links',
    target: str(args.target_type),
    meta: out.items ? [{ text: `${total} ${plural(total, 'link')}` }] : [],
    sections: [{
      kind: 'list',
      items: items.map((item) => ({
        title: str(item.title, item.identifier, item.url) ?? 'Link',
        subtitle: str(item.url),
        href: safeUrl(str(item.url)),
        meta: str(item.resource_type) !== 'generic' ? str(item.resource_type)?.replaceAll('_', ' ') : undefined
      })),
      empty: 'No links attached.'
    }]
  };
}

function formatSessionContext(out: Record<string, unknown>): PartialView {
  const worktrees = arr(objectOf(out.worktrees).items).map(record);
  const todos = arr(objectOf(out.todos).items).map(record);
  const scratchpads = arr(objectOf(out.scratchpads).items).map(record);
  const refs = arr(objectOf(out.references).items).map(record);
  const parts: string[] = [];
  if (worktrees.length) parts.push(`${worktrees.length} ${plural(worktrees.length, 'worktree')}`);
  if (todos.length) parts.push(`${todos.length} ${plural(todos.length, 'todo')}`);
  if (scratchpads.length) parts.push(`${scratchpads.length} ${plural(scratchpads.length, 'scratchpad')}`);
  if (refs.length) parts.push(`${refs.length} ${plural(refs.length, 'link')}`);

  const sections: PattermSection[] = [];
  if (worktrees.length) {
    sections.push({
      kind: 'list',
      label: 'Worktrees',
      items: worktrees.map((w) => ({
        title: str(w.branch) ?? basename(str(w.worktree_path) ?? 'worktree'),
        subtitle: str(w.worktree_path),
        meta: w.own === true ? 'own' : undefined
      }))
    });
  }
  if (todos.length) {
    sections.push({
      kind: 'list',
      label: 'Todos',
      items: todos.map((t) => ({
        title: str(t.title) ?? 'Todo',
        status: mapTodoStatus(str(t.status))
      }))
    });
  }
  if (scratchpads.length) {
    sections.push({
      kind: 'list',
      label: 'Scratchpads',
      items: scratchpads.map((s) => ({ title: str(s.title) ?? 'Scratchpad' }))
    });
  }
  if (refs.length) {
    sections.push({
      kind: 'list',
      label: 'Links',
      items: refs.map((r) => ({
        title: str(r.title, r.identifier, r.url) ?? 'Link',
        href: safeUrl(str(r.url)),
        meta: str(r.resource_type) !== 'generic' ? str(r.resource_type)?.replaceAll('_', ' ') : undefined
      }))
    });
  }
  if (!sections.length && Object.keys(out).length) {
    sections.push({ kind: 'notice', text: 'No linked worktrees, todos, scratchpads, or links.' });
  }
  return { title: 'Session context', meta: parts.length ? [{ text: parts.join(' · ') }] : [], sections };
}

function formatStoreDecision(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const decision = str(args.decision, out.decision);
  const phase = str(args.phase, out.phase);
  const result = str(args.result, out.result);
  const why = str(args.why, out.why);
  const evidence = str(args.evidence, out.evidence);
  return {
    title: 'Store decision',
    target: decision ?? phase,
    meta: [phase, result].filter(Boolean).map((text) => ({ text: text! })),
    sections: [
      ...(decision ? [{ kind: 'prose' as const, text: decision }] : []),
      ...(why ? [{ kind: 'prose' as const, label: 'Why', text: why, muted: true }] : []),
      ...(evidence ? [{ kind: 'notice' as const, text: `Evidence: ${evidence}`, tone: 'muted' as const }] : [])
    ],
    copyText: decision
  };
}

function formatListDecisions(out: Record<string, unknown>): PartialView {
  const items = arr(out.items).map(record);
  return {
    title: 'List decisions',
    meta: out.items ? [{ text: `${items.length} ${plural(items.length, 'decision')}` }] : [],
    sections: [{
      kind: 'list',
      items: items.map((d) => ({
        title: str(d.decision) ?? 'Decision',
        subtitle: str(d.why),
        meta: [str(d.phase), str(d.result)].filter(Boolean).join(' · ') || undefined
      })),
      empty: 'No recorded decisions.'
    }]
  };
}

// ============================================================================
// Worktrees & diffs
// ============================================================================

function formatWorktree(name: string, args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  if (name === 'worktree_list') {
    const items = arr(out.worktrees ?? out.items).map(record);
    return {
      title: 'List worktrees',
      meta: (out.worktrees || out.items) ? [{ text: `${items.length} ${plural(items.length, 'worktree')}` }] : [],
      sections: [{
        kind: 'list',
        items: items.map((w) => ({
          title: str(w.branch, w.name) ?? basename(str(w.worktree_path) ?? 'worktree'),
          subtitle: str(w.worktree_path)
        })),
        empty: 'No worktrees registered.'
      }]
    };
  }
  const titles: Record<string, string> = {
    worktree_create: 'Create worktree',
    worktree_link: 'Link worktree',
    worktree_attach: 'Attach worktree',
    worktree_detach: 'Detach worktree',
    worktree_abandon: 'Abandon worktree'
  };
  const wt = objectOf(out.worktree);
  const branch = str(wt.branch, args.branch, out.branch);
  const path = str(wt.worktree_path, args.worktree_path, args.path, out.worktree_path);
  return {
    title: titles[name] ?? humanizeToolName(name),
    target: branch ?? str(args.name) ?? (path ? basename(path) : shortId(str(args.worktree_id))),
    meta: out.attached === true ? [{ text: 'linked' }] : [],
    sections: metaStrip([
      ...(path ? [{ value: path, mono: true }] : []),
      ...(str(args.base_ref) ? [{ label: 'from', value: str(args.base_ref), mono: true }] : [])
    ]),
    copyText: path ?? branch
  };
}

function formatDiffCurrent(out: Record<string, unknown>): PartialView {
  const files = arr(out.files).map(record);
  const branch = str(out.branch);
  const additions = files.reduce((sum, f) => sum + (num(f.additions) ?? 0), 0);
  const deletions = files.reduce((sum, f) => sum + (num(f.deletions) ?? 0), 0);
  const meta: PattermMetaItem[] = [];
  if (files.length) meta.push({ text: `${files.length} ${plural(files.length, 'file')}` });
  if (additions) meta.push({ text: `+${additions}`, tone: 'success' });
  if (deletions) meta.push({ text: `−${deletions}`, tone: 'destructive' });
  return {
    title: 'Current diff',
    target: branch,
    meta,
    sections: [{
      kind: 'list',
      items: files.map((f) => ({
        title: str(f.path, f.name) ?? 'file',
        meta: [num(f.additions) ? `+${f.additions}` : '', num(f.deletions) ? `−${f.deletions}` : ''].filter(Boolean).join(' ') || str(f.status)
      })),
      empty: 'Working tree is clean.'
    }]
  };
}

function formatDiffFile(args: Record<string, unknown>, out: Record<string, unknown>, rawText: string): PartialView {
  const filePath = str(args.file_path, args.path, out.path);
  const patchText = str(out.patch, out.diff) ?? (isUnifiedPatch(rawText) ? rawText : undefined);
  return {
    title: 'Diff file',
    target: filePath ? basename(filePath) : undefined,
    patch: patchText && isUnifiedPatch(patchText) ? patchText : undefined,
    sections: patchText && isUnifiedPatch(patchText) ? [] : patchText ? [{ kind: 'prose', text: patchText, mono: true }] : [],
    copyText: patchText
  };
}

// ============================================================================
// Timers & routines
// ============================================================================

function formatTimer(name: string, args: Record<string, unknown>, out: Record<string, unknown>, rawJson: Record<string, unknown> | unknown[] | null): PartialView {
  if (name === 'timer_list') {
    const hasList = Array.isArray(rawJson) || Array.isArray(out.timers);
    const timers = (Array.isArray(rawJson) ? rawJson : arr(out.timers)).map(record);
    return {
      title: 'List timers',
      meta: hasList ? [{ text: `${timers.length} ${plural(timers.length, 'timer')}` }] : [],
      sections: [{
        kind: 'list',
        items: timers.map((t) => ({
          title: str(t.label, t.body, t.timer_id, t.id) ?? 'Timer',
          subtitle: str(t.kind, t.condition),
          meta: str(t.status)
        })),
        empty: 'No active timers.'
      }]
    };
  }
  if (name === 'timer_cancel' || name === 'timer_pause' || name === 'timer_resume') {
    const titles: Record<string, string> = { timer_cancel: 'Cancel timer', timer_pause: 'Pause timer', timer_resume: 'Resume timer' };
    return {
      title: titles[name]!,
      target: str(out.label) ?? shortId(str(args.timer_id)),
      sections: metaStrip([{ value: str(args.timer_id), mono: true }, { value: str(out.status) }])
    };
  }
  const seconds = num(args.seconds);
  const watched = strArray(args.watched);
  const label = str(args.label);
  const body = str(args.body);
  const maxWait = num(args.max_wait_seconds);
  const status = str(out.status);

  const titles: Record<string, string> = {
    timer_set: 'Set timer',
    timer_fire_when_reported_any: 'Wait for report',
    timer_fire_when_reported_all: 'Wait for reports',
    timer_fire_when_idle_any: 'Wait for idle',
    timer_fire_when_idle_all: 'Wait for all idle'
  };
  const meta: PattermMetaItem[] = [];
  if (seconds !== undefined) meta.push({ text: formatToolDuration(seconds * 1000) });
  if (watched.length) meta.push({ text: `${watched.length} watched` });
  if (status === 'already_satisfied') meta.push({ text: 'already satisfied' });

  const parts: PattermMetaPart[] = [
    ...watched.map((id) => isProcessId(id) ? { processId: id } : { value: id, mono: true }),
    ...(maxWait !== undefined ? [{ label: 'timeout', value: formatToolDuration(maxWait * 1000) }] : [])
  ];

  const sections: PattermSection[] = [];
  if (parts.length) sections.push({ kind: 'meta-strip', label: watched.length ? 'Watching' : undefined, parts });
  if (body) sections.push({ kind: 'prose', text: body });
  if (str(out.callback)) sections.push({ kind: 'prose', label: 'Result', text: str(out.callback)! });

  return {
    title: titles[name] ?? humanizeToolName(name),
    target: label ?? firstLine(body) ?? (seconds !== undefined ? formatToolDuration(seconds * 1000) : undefined),
    meta,
    sections
  };
}

function formatRoutine(name: string, args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  if (name === 'routine_list') {
    const items = arr(out.routines).map(record);
    return {
      title: 'List routines',
      meta: out.routines ? [{ text: `${items.length} ${plural(items.length, 'routine')}` }] : [],
      sections: [{
        kind: 'list',
        items: items.map((r) => ({
          title: str(r.name) ?? 'Routine',
          subtitle: routineScheduleLabel(r),
          meta: r.enabled === false ? 'paused' : undefined,
          projectId: str(r.project_id)
        })),
        empty: 'No routines scheduled.'
      }]
    };
  }
  if (name === 'routine_runs' || name === 'routine_log') {
    const runs = arr(out.runs).map(record);
    return {
      title: name === 'routine_log' ? 'Routine log' : 'Routine runs',
      meta: out.runs ? [{ text: `${runs.length} ${plural(runs.length, 'run')}` }] : [],
      sections: [{
        kind: 'list',
        items: runs.map((run) => ({
          title: str(run.routine_name, run.title, run.run_id) ?? 'Run',
          subtitle: firstLine(str(run.report_excerpt, run.report, run.summary)),
          meta: [str(run.status), str(run.started_at)?.slice(0, 10)].filter(Boolean).join(' · ') || undefined
        })),
        empty: 'No routine runs recorded.'
      }]
    };
  }
  if (name === 'routine_run') {
    const report = str(out.report, out.body);
    return {
      title: 'Routine run',
      target: str(out.routine_name) ?? shortId(str(args.run_id)),
      meta: str(out.status) ? [{ text: str(out.status)! }] : [],
      sections: report ? [{ kind: 'prose', text: report, markdown: true }] : [],
      copyText: report
    };
  }
  const titles: Record<string, string> = {
    routine_get: 'Read routine',
    routine_create: 'Create routine',
    routine_schedule_once: 'Schedule once',
    routine_update: 'Update routine',
    routine_delete: 'Delete routine',
    routine_run_now: 'Run routine'
  };
  const routineName = str(args.name, out.name);
  const schedule = routineScheduleLabel(Object.keys(out).length ? out : args);
  const prompt = str(args.prompt, out.prompt);
  return {
    title: titles[name] ?? humanizeToolName(name),
    target: routineName ?? shortId(str(args.routine_id)),
    meta: [
      ...(schedule ? [{ text: schedule }] : []),
      ...(args.enabled === false || out.enabled === false ? [{ text: 'paused' }] : [])
    ],
    sections: [
      ...metaStrip([
        ...(str(args.preset, out.preset) ? [{ value: str(args.preset, out.preset) }] : []),
        ...(str(args.harness, out.harness) ? [{ value: str(args.harness, out.harness) }] : []),
        ...(str(args.project_id, out.project_id) ? [{ projectId: str(args.project_id, out.project_id) }] : []),
        ...(str(args.host) ? [{ value: `on ${str(args.host)}` }] : [])
      ]),
      ...(prompt ? [{ kind: 'prose' as const, text: prompt, markdown: true }] : [])
    ],
    copyText: prompt ?? routineName
  };
}

function routineScheduleLabel(row: Record<string, unknown>): string | undefined {
  const inMin = num(row.in_minutes);
  if (inMin !== undefined) return `in ${inMin}m`;
  const runAt = str(row.run_at);
  if (runAt) return runAt.replace('T', ' ').slice(0, 16);
  const days = strArray(row.days);
  const time = str(row.time);
  if (days.length || time) return [days.join(', '), time].filter(Boolean).join(' at ');
  return undefined;
}

// ============================================================================
// History, search, secrets, assistant, harnesses, notifications, figures, meta
// ============================================================================

function formatHistoryList(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const items = arr(out.conversations ?? out.items).map(record);
  return {
    title: 'List history',
    target: str(args.provider),
    meta: (out.conversations || out.items) ? [{ text: `${items.length} ${plural(items.length, 'conversation')}` }] : [],
    sections: [{
      kind: 'list',
      items: items.map((c) => ({
        title: str(c.title, c.summary, c.id) ?? 'Conversation',
        meta: [str(c.provider), str(c.updated_at, c.last_message_at)?.slice(0, 10)].filter(Boolean).join(' · ') || undefined
      })),
      empty: 'No conversations found.'
    }]
  };
}

function formatHistoryGet(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const msgs = arr(out.messages).map(record);
  const turns: PattermConversationTurn[] = msgs.flatMap((m): PattermConversationTurn[] => {
    const text = str(m.text, m.content);
    if (!text) return [];
    return [{ role: str(m.role, m.kind) ?? 'message', text }];
  });
  return {
    title: 'Read history',
    target: str(out.title) ?? shortId(str(args.conversation_id)),
    meta: turns.length ? [{ text: `${turns.length} ${plural(turns.length, 'message')}` }] : [],
    sections: turns.length ? [{ kind: 'messages', items: turns }] : compactFieldsSection(out)
  };
}

function formatSearch(name: string, args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const query = str(args.query);
  const hits = arr(out.results ?? out.matches ?? out.items ?? out.conversations).map(record);
  return {
    title: name === 'search_conversation_history' ? 'Search history' : 'Search workspace',
    target: query,
    meta: (out.results || out.matches || out.items || out.conversations) ? [{ text: `${hits.length} ${plural(hits.length, 'result')}` }] : [],
    sections: [{
      kind: 'list',
      items: hits.map((h) => ({
        title: str(h.title, h.conversation_title, h.name, h.id) ?? 'Match',
        subtitle: firstLine(str(h.snippet, h.text, h.excerpt)?.replace(/[\u0002\u0003]/g, '')),
        meta: str(h.provider, h.kind, h.type)
      })),
      empty: 'No results found.'
    }]
  };
}

function formatSecretRequest(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const name = str(args.name);
  const kind = str(args.kind);
  const purpose = str(args.purpose);
  const hosts = strArray(args.hosts);
  const uses = strArray(args.uses);
  return {
    title: 'Request secret',
    target: name,
    meta: kind ? [{ text: kind.replaceAll('_', ' ') }] : [],
    sections: [
      ...metaStrip([
        ...(hosts.length ? [{ value: hosts.join(', '), mono: true }] : []),
        ...(uses.length ? [{ value: uses.join(', ') }] : [])
      ]),
      ...(purpose ? [{ kind: 'prose' as const, text: purpose }] : []),
      ...(str(out.message) ? [{ kind: 'notice' as const, text: str(out.message)! }] : [])
    ]
  };
}

function formatSecretList(out: Record<string, unknown>): PartialView {
  const secrets = arr(out.secrets).map(record);
  return {
    title: 'List secrets',
    meta: out.secrets ? [{ text: `${secrets.length} ${plural(secrets.length, 'secret')}` }] : [],
    sections: [{
      kind: 'list',
      items: secrets.map((s) => ({
        title: str(s.name) ?? 'Secret',
        subtitle: strArray(s.allowed_hosts).join(', ') || undefined,
        meta: [str(s.status), strArray(s.uses).join(', ')].filter(Boolean).join(' · ') || undefined
      })),
      empty: 'No secrets in this session.'
    }]
  };
}

function formatSecretRun(args: Record<string, unknown>, out: Record<string, unknown>, rawText: string): PartialView {
  const command = str(args.command);
  const envKeys = Object.keys(objectOf(args.env));
  const urlKeys = Object.keys(objectOf(args.urls));
  const exitCode = num(out.exit_code, out.exitCode);
  const stdout = str(out.stdout, out.output) ?? (Object.keys(out).length ? '' : rawText);
  const stderr = str(out.stderr);
  const combined = [stdout, stderr].filter(Boolean).join('\n');
  const meta: PattermMetaItem[] = [];
  if (envKeys.length + urlKeys.length) meta.push({ text: `${envKeys.length + urlKeys.length} ${plural(envKeys.length + urlKeys.length, 'secret')}` });
  if (exitCode && exitCode !== 0) meta.push({ text: `exit ${exitCode}`, tone: 'destructive' });
  const secretsUsed = [...envKeys, ...urlKeys];
  return {
    title: 'Run with secret',
    target: firstLine(command),
    meta,
    command,
    sections: [
      ...(combined ? [{ kind: 'prose' as const, text: combined, mono: true }] : []),
      ...metaStrip([
        ...(secretsUsed.length ? [{ value: secretsUsed.join(', '), mono: true }] : []),
        ...(str(args.cwd) ? [{ value: str(args.cwd), mono: true }] : [])
      ])
    ],
    copyText: combined || command
  };
}

function formatSecretWrite(args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const filePath = str(args.path, out.path);
  const written = strArray(out.written).length ? strArray(out.written) : Object.keys(objectOf(args.env));
  const warning = str(out.warning);
  return {
    title: 'Write secret',
    target: filePath ? basename(filePath) : undefined,
    meta: written.length ? [{ text: `${written.length} ${plural(written.length, 'key')}` }] : [],
    sections: [
      ...metaStrip([
        ...(filePath ? [{ value: filePath, mono: true }] : []),
        ...(written.length ? [{ value: written.join(', '), mono: true }] : [])
      ]),
      ...(warning ? [{ kind: 'notice' as const, text: warning, tone: 'warning' as const }] : [])
    ]
  };
}

function formatAssistantOverview(out: Record<string, unknown>): PartialView {
  const projects = arr(out.projects).map(record);
  return {
    title: 'Workspace overview',
    meta: out.projects ? [{ text: `${projects.length} ${plural(projects.length, 'project')}` }] : [],
    sections: projects.length ? [{
      kind: 'list',
      items: projects.map((p) => {
        const procs = arr(p.processes);
        return {
          title: str(p.name, p.id) ?? 'Project',
          subtitle: str(p.path),
          meta: procs.length ? `${procs.length} active` : undefined
        };
      })
    }] : compactFieldsSection(out)
  };
}

function formatAssistantFocus(out: Record<string, unknown>): PartialView {
  const items = arr(out.items).map(record);
  return {
    title: 'Focus items',
    meta: out.items ? [{ text: `${items.length} ${plural(items.length, 'item')}` }] : [],
    sections: [{
      kind: 'list',
      items: items.map((item) => ({
        title: str(item.title, item.summary, item.id) ?? 'Item',
        subtitle: firstLine(str(item.body)),
        meta: str(item.kind)
      })),
      empty: 'No held focus items.'
    }]
  };
}

function formatAssistantProjectList(out: Record<string, unknown>): PartialView {
  const projects = arr(out.projects).map(record);
  return {
    title: 'List projects',
    meta: out.projects ? [{ text: `${projects.length} ${plural(projects.length, 'project')}` }] : [],
    sections: [{
      kind: 'list',
      items: projects.map((p) => ({
        title: str(p.name, p.id) ?? 'Project',
        subtitle: str(p.path)
      })),
      empty: 'No projects registered.'
    }]
  };
}

function formatHarnessTool(name: string, args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  const listKey = name === 'harness_list' ? 'harnesses' : name === 'harness_presets' ? 'presets' : 'models';
  const items = arr(out[listKey] ?? out.items).map(record);
  const titles: Record<string, string> = {
    harness_list: 'List harnesses',
    harness_presets: 'List presets',
    harness_models: 'List models'
  };
  return {
    title: titles[name]!,
    target: str(args.agent, args.harness),
    meta: items.length ? [{ text: `${items.length}` }] : [],
    sections: [{
      kind: 'list',
      items: items.map((item) => ({
        title: str(item.name, item.id, item.harness) ?? 'Item',
        subtitle: [str(item.harness), str(item.model), str(item.reasoning)].filter(Boolean).join(' · ') || undefined,
        meta: item.installed === false ? 'not installed' : item.default === true ? 'default' : undefined
      })),
      empty: `No ${listKey} found.`
    }]
  };
}

function formatNotificationList(out: Record<string, unknown>): PartialView {
  const items = arr(out.notifications ?? out.items).map(record);
  return {
    title: 'Notifications',
    meta: (out.notifications || out.items) ? [{ text: `${items.length}` }] : [],
    sections: [{
      kind: 'list',
      items: items.map((n) => ({
        title: str(n.title, n.message) ?? 'Notification',
        subtitle: str(n.title) ? str(n.message) : undefined,
        meta: str(n.urgency) !== 'normal' ? str(n.urgency) : undefined,
        processId: isProcessId(str(n.process_id)) ? str(n.process_id) : undefined
      })),
      empty: 'No notifications.'
    }]
  };
}

function formatFigureTools(name: string, args: Record<string, unknown>, out: Record<string, unknown>): PartialView {
  if (name === 'template_list') {
    const items = arr(out.templates).map(record);
    return {
      title: 'List templates',
      meta: out.templates ? [{ text: `${items.length}` }] : [],
      sections: [{
        kind: 'list',
        items: items.map((t) => ({
          title: str(t.name) ?? 'Template',
          subtitle: str(t.description),
          meta: num(t.version) !== undefined ? `v${t.version}` : undefined
        })),
        empty: 'No figure templates saved.'
      }]
    };
  }
  const titles: Record<string, string> = {
    template_get: 'Read template',
    template_publish: 'Publish template',
    html_preview: 'Preview figure',
    html_render: 'Render figure'
  };
  return {
    title: titles[name] ?? humanizeToolName(name),
    target: str(args.title, args.name, args.template, args.id),
    sections: metaStrip([
      ...(str(args.template, args.name) ? [{ value: str(args.template, args.name), mono: true }] : []),
      ...(str(out.ref) ? [{ value: str(out.ref), mono: true }] : [])
    ])
  };
}

function formatHelp(args: Record<string, unknown>, out: Record<string, unknown>, rawText: string): PartialView {
  const toolArg = str(args.tool);
  const query = str(args.query);
  const tools = arr(out.tools).map(record);
  const desc = str(out.description);
  const notes = strArray(out.usageNotes);
  const sections: PattermSection[] = [];
  if (desc) sections.push({ kind: 'prose', text: desc });
  if (notes.length) sections.push({ kind: 'list', items: notes.map((note) => ({ title: note })) });
  if (tools.length) {
    sections.push({
      kind: 'list',
      items: tools.map((t) => ({ title: str(t.name) ?? 'tool', subtitle: str(t.description) }))
    });
  }
  if (!sections.length && rawText) sections.push({ kind: 'prose', text: rawText, mono: true });
  return {
    title: 'Tool help',
    target: toolArg ?? query ?? (tools.length ? `${tools.length} tools` : undefined),
    meta: tools.length ? [{ text: `${tools.length} tools` }] : [],
    sections
  };
}

function formatExecute(args: Record<string, unknown>, out: Record<string, unknown>, rawText: string): PartialView {
  const code = str(args.code);
  const calls = Array.isArray(out.calls) ? out.calls.filter((item): item is Record<string, unknown> => Boolean(item && typeof item === 'object')) : [];
  const logs = strArray(out.logs);
  const errObj = out.error && typeof out.error === 'object' ? out.error as Record<string, unknown> : null;
  const errMessage = errObj ? str(errObj.message) : undefined;
  const callNames = calls.map((c) => `${str(c.server) ?? 'mcp'}.${str(c.tool) ?? 'tool'}`);
  const uniqueCalls = [...new Set(callNames)];
  const target = uniqueCalls.length
    ? uniqueCalls.slice(0, 3).join(', ') + (uniqueCalls.length > 3 ? ` +${uniqueCalls.length - 3}` : '')
    : code ? firstLine(code) : undefined;
  const meta: PattermMetaItem[] = [];
  if (calls.length) meta.push({ text: `${calls.length} ${calls.length === 1 ? 'call' : 'calls'}` });
  if (out.ok === false) meta.push({ text: 'failed', tone: 'destructive' });

  const sections: PattermSection[] = [];
  if (errMessage) sections.push({ kind: 'notice', text: errMessage, tone: 'destructive' });
  if (calls.length) {
    sections.push({
      kind: 'list',
      label: 'Tool calls',
      items: calls.map((c) => ({
        title: `${str(c.server) ?? 'mcp'}.${str(c.tool) ?? 'tool'}`,
        subtitle: str(c.error),
        meta: typeof c.ms === 'number' ? formatToolDuration(c.ms) : undefined,
        status: c.ok === false ? 'failed' : 'completed'
      }))
    });
  }
  if (code) sections.push({ kind: 'prose', label: 'Code', text: code, mono: true });
  if (logs.length) sections.push({ kind: 'prose', label: 'Logs', text: logs.join('\n'), mono: true, muted: true });
  if (out.value !== undefined) {
    const rendered = typeof out.value === 'string' ? out.value : prettyJson(out.value);
    if (rendered) sections.push({ kind: 'prose', label: 'Result', text: rendered, mono: true });
  } else if (!sections.length && rawText) {
    sections.push({ kind: 'prose', text: rawText, mono: true });
  }
  return {
    title: 'Code mode',
    target,
    meta,
    sections
  };
}

function formatWhoami(out: Record<string, unknown>): PartialView {
  const name = str(out.name, out.caller_name);
  const role = str(out.role, out.session_role);
  return {
    title: 'Identity',
    target: name ?? role,
    meta: name && role ? [{ text: role }] : [],
    sections: compactFieldsSection(out)
  };
}

function formatGenericPattermTool(name: string, args: Record<string, unknown>, out: Record<string, unknown>, rawText: string): PartialView {
  const target = firstStringValue(args, ['title', 'name', 'query', 'reason', 'message', 'text', 'url', 'path', 'label', 'pattern', 'process_id']);
  const sections: PattermSection[] = [];
  const argFields = objectToFields(args);
  if (argFields.length) sections.push({ kind: 'fields', label: 'Input', items: argFields });
  const outFields = objectToFields(out);
  if (outFields.length) sections.push({ kind: 'fields', label: 'Output', items: outFields });
  else if (rawText) sections.push({ kind: 'prose', label: argFields.length ? 'Output' : undefined, text: rawText, mono: true });
  return {
    title: humanizeToolName(name),
    target: target ? firstLine(target) : undefined,
    sections
  };
}

// ============================================================================
// Small helpers
// ============================================================================

function formatNotePlain(note: PattermMemoryNote): string {
  if (!note.text && note.id) {
    return `- ${note.id}: ${note.status ?? 'retired'}${note.replacedBy ? ` by ${note.replacedBy}` : ''}`;
  }
  const meta = [note.importance, note.projectId ?? 'workspace', note.date, note.author ? `by ${note.author}` : undefined].filter(Boolean).join('; ');
  return meta ? `- [${meta}] ${note.text}` : `- ${note.text}`;
}

function humanizeToolName(name: string): string {
  const words = name.replace(/^assistant_/, '').split('_').filter(Boolean);
  if (!words.length) return name;
  return words.map((word, index) => index === 0 ? word[0]!.toUpperCase() + word.slice(1) : word).join(' ');
}

function metaStrip(parts: PattermMetaPart[], label?: string): PattermSection[] {
  const valid = parts.filter((part) => part.value !== undefined || part.processId !== undefined || part.projectId !== undefined);
  return valid.length ? [{ kind: 'meta-strip', ...(label ? { label } : {}), parts: valid }] : [];
}

function compactFieldsSection(obj: Record<string, unknown>): PattermSection[] {
  const items = objectToFields(obj);
  return items.length ? [{ kind: 'fields', items }] : [];
}

function objectToFields(obj: Record<string, unknown>): PattermFieldItem[] {
  const items: PattermFieldItem[] = [];
  for (const [key, value] of Object.entries(obj)) {
    if (value === undefined || value === null || value === '') continue;
    const label = key.replaceAll('_', ' ');
    const prettyLabel = label[0]!.toUpperCase() + label.slice(1);
    if (key === 'project_id' && typeof value === 'string') {
      items.push({ label: 'Project', projectId: value });
    } else if ((key === 'process_id' || key === 'target_process_id') && typeof value === 'string' && isProcessId(value)) {
      items.push({ label: prettyLabel, processId: value });
    } else if (typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean') {
      const s = String(value);
      items.push({ label: prettyLabel, value: clip(s, 300), href: key === 'url' ? safeUrl(s) : undefined, mono: key.endsWith('_id') || key === 'path' });
    } else if (Array.isArray(value) && value.every((v) => typeof v === 'string' || typeof v === 'number')) {
      if (value.length) items.push({ label: prettyLabel, value: value.map(String).join(', ') });
    }
    if (items.length >= 12) break;
  }
  return items;
}

function importanceOf(value: unknown): 'low' | 'medium' | 'high' | undefined {
  return value === 'low' || value === 'medium' || value === 'high' ? value : undefined;
}

function mapTodoStatus(status: string | undefined): PattermListItem['status'] {
  if (status === 'completed') return 'completed';
  if (status === 'in_progress') return 'in_progress';
  return 'pending';
}

function isProcessId(value: string | undefined): value is string {
  return Boolean(value && /^(?:[\w-]+:)?process_\d+$/.test(value));
}

function safeUrl(value: string | undefined): string | undefined {
  return value && /^https?:\/\//i.test(value) ? value : undefined;
}

function shortId(value: string | undefined): string | undefined {
  if (!value) return undefined;
  return value.length > 18 ? `${value.slice(0, 15)}…` : value;
}

function basename(path: string): string {
  return path.replace(/[\\/]+$/, '').split(/[\\/]/).at(-1) || path;
}

function plural(count: number, singular: string, pluralForm = `${singular}s`): string {
  return count === 1 ? singular : pluralForm;
}

function firstLine(value: string | undefined): string | undefined {
  if (!value) return undefined;
  const line = value.split(/\r?\n/).find((item) => item.trim());
  return line?.trim() || undefined;
}

function clip(value: string, max: number): string {
  const single = value.replace(/\s+/g, ' ').trim();
  return single.length > max ? `${single.slice(0, max - 1)}…` : single;
}

function str(...values: unknown[]): string | undefined {
  for (const value of values) if (typeof value === 'string' && value.trim()) return value.trim();
  return undefined;
}

function firstStringValue(obj: Record<string, unknown>, keys: string[]): string | undefined {
  for (const key of keys) {
    const value = obj[key];
    if (typeof value === 'string' && value.trim()) return value.trim();
  }
  return undefined;
}

function num(...values: unknown[]): number | undefined {
  for (const value of values) if (typeof value === 'number' && Number.isFinite(value)) return value;
  return undefined;
}

function strArray(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string' && Boolean(item.trim())) : [];
}

function arr(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

function objectOf(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

function tryParseJson(text: string): unknown {
  if (!text || (text[0] !== '{' && text[0] !== '[' && text[0] !== '"')) return null;
  try { return JSON.parse(text); } catch { return null; }
}

// Recovers complete text from a truncated JSON object string field (such as a
// native Antigravity transcript that cut a large memory search/read reply).
function extractTruncatedJsonString(raw: string, key: string): string | null {
  const match = new RegExp(`"${key}"\\s*:\\s*"`).exec(raw);
  if (!match) return null;
  let out = '';
  for (let i = match.index + match[0].length; i < raw.length; i++) {
    const ch = raw[i]!;
    if (ch === '"') return out;
    if (ch === '\\') {
      if (i + 1 >= raw.length) break;
      const next = raw[++i]!;
      if (next === 'n') out += '\n';
      else if (next === 'r') out += '\r';
      else if (next === 't') out += '\t';
      else if (next === '"' || next === '\\' || next === '/') out += next;
      else if (next === 'u' && i + 4 < raw.length) {
        const hex = raw.slice(i + 1, i + 5);
        if (/^[0-9a-fA-F]{4}$/.test(hex)) { out += String.fromCharCode(parseInt(hex, 16)); i += 4; }
      }
      continue;
    }
    out += ch;
  }
  return out || null;
}

const SAFE_SHELL_ARG = /^[A-Za-z0-9_./:@%+=,-]+$/;
function shellQuoteArg(arg: string): string {
  if (!arg) return "''";
  return SAFE_SHELL_ARG.test(arg) ? arg : `'${arg.replace(/'/g, "'\\''")}'`;
}

function prettyJson(value: unknown): string {
  try { return JSON.stringify(value, null, 2) ?? String(value); } catch { return String(value); }
}
