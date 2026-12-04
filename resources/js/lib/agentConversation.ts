// An Integrated agent's conversation for its pane. The browser runtime reads
// it over the typed API and writes over the socket (`window.patterm.agent*`).
// The desktop app's IPC still serves the TypeScript tools; that path goes
// with Electron at cutover.
//
// The pane works on the conversation envelope the TypeScript server sent, so
// the typed snapshot is mapped onto the fields it reads.
import type { AgentOperation, AgentOperations } from '../api/client';
import type { AgentConversation, ConversationEvents } from '../api/generated/agents';
import type { Controls } from '../api/generated/conversation';
import type { AgentCapabilities } from '../api/generated/harnesses';
import type { ConversationStreamEvent, IntegratedControls, IntegratedNativeCommand } from './integratedConversation';

// Patterm's own commands run in the client and never reach the agent.
const PATTERM_COMMANDS: IntegratedNativeCommand[] = [
  { name: 'new', description: 'Start a new conversation with the same agent', source: 'patterm' },
  { name: 'resume', description: 'Resume a previous conversation', source: 'patterm' },
  { name: 'restart', description: 'Restart the agent and resume this conversation, picking up MCP and settings changes', source: 'patterm' }
];

// The tools the desktop app's IPC serves for each socket operation. It
// compacts only through a native command.
const LEGACY_TOOLS: Record<Exclude<AgentOperation, 'compact'>, string> = {
  restart: 'integrated_restart',
  send: 'integrated_send',
  interrupt: 'integrated_interrupt',
  permission: 'integrated_permission_reply',
  question: 'integrated_question_reply',
  form: 'integrated_form_reply',
  configure: 'integrated_configure',
  command: 'integrated_command',
  goal: 'integrated_goal',
  queue: 'integrated_queue_update',
  'task-stop': 'integrated_task_stop'
};

// A conversation event as the pane applies it, with the epoch its revision
// belongs to.
export type AgentStreamEvent = ConversationStreamEvent & { epoch?: string };

export interface AgentEventBatch {
  processId: string;
  // Absent from the desktop app, whose events carry no epoch.
  epoch?: string;
  // Read the conversation again: events were missed, the epoch changed, or
  // Patterm's held prompts or approvals changed.
  resync: boolean;
  events: AgentStreamEvent[];
}

export function typedAgentApi(): boolean {
  return typeof window.patterm.agentConversation === 'function';
}

export function agentControls(controls: Controls, capabilities?: AgentCapabilities): IntegratedControls {
  const owned = new Set(PATTERM_COMMANDS.map((command) => command.name));
  return {
    selectors: controls.selectors,
    commands: [...PATTERM_COMMANDS, ...controls.commands.filter((command) => !owned.has(command.name))],
    ...(controls.revision ? { revision: controls.revision } : {}),
    ...(controls.goals ? { goals: controls.goals } : {}),
    ...(capabilities ? { capabilities } : {})
  };
}

// The envelope fields the pane reads, from a typed conversation.
export function conversationEnvelope(conversation: AgentConversation): Record<string, unknown> {
  const { snapshot } = conversation;
  const { statusDetail, historyCursor, controls, ...rest } = snapshot;
  return {
    ...rest,
    provider: conversation.harness,
    epoch: conversation.epoch,
    ...(statusDetail ? { status_detail: statusDetail } : {}),
    history_truncated: Boolean(historyCursor),
    ...(historyCursor ? { history_cursor: historyCursor } : {}),
    // Every harness host streams its events.
    streaming: true,
    controls: agentControls(controls, conversation.capabilities),
    ...(controls.revision ? { controls_revision: controls.revision } : {})
  };
}

// `transcriptOnly` reads an ended agent's transcript in the desktop app.
export async function readConversation(processId: string, options: { transcriptOnly?: boolean } = {}): Promise<Record<string, unknown>> {
  if (window.patterm.agentConversation) return conversationEnvelope(await window.patterm.agentConversation(processId));
  return await window.patterm.call('integrated_get', { process_id: processId, ...(options.transcriptOnly ? { transcript_only: true } : {}) }) as Record<string, unknown>;
}

export async function readOlder(processId: string, cursor: string): Promise<Record<string, unknown>> {
  if (window.patterm.agentOlder) return await window.patterm.agentOlder(processId, cursor) as unknown as Record<string, unknown>;
  return await window.patterm.call('integrated_history', { process_id: processId, cursor }) as Record<string, unknown>;
}

export async function readDelivery(processId: string, messageId: string): Promise<{ state?: string }> {
  if (window.patterm.agentDelivery) return window.patterm.agentDelivery(processId, messageId);
  return await window.patterm.call('integrated_delivery', { process_id: processId, message_id: messageId }) as { state?: string };
}

// The typed snapshot carries the controls, so they come with a read of it.
export async function readControls(processId: string): Promise<Partial<IntegratedControls>> {
  if (window.patterm.agentConversation) {
    const conversation = await window.patterm.agentConversation(processId);
    return agentControls(conversation.snapshot.controls, conversation.capabilities);
  }
  return await window.patterm.call('integrated_controls', { process_id: processId }) as Partial<IntegratedControls>;
}

export async function readTaskOutput(processId: string, taskId: string, query: { since?: string | null; cursor?: string }): Promise<Record<string, unknown>> {
  const since = query.since ?? undefined;
  if (window.patterm.agentTaskOutput) {
    return window.patterm.agentTaskOutput(processId, taskId, { ...(since ? { since } : {}), ...(query.cursor ? { cursor: query.cursor } : {}) });
  }
  return await window.patterm.call('integrated_task_output', { process_id: processId, task_id: taskId, ...(query.cursor ? { cursor: query.cursor } : { since: query.since ?? null }) }) as Record<string, unknown>;
}

export function canStream(): boolean {
  return typeof window.patterm.agentSubscribe === 'function'
    || (typeof window.patterm.conversationSubscribe === 'function' && typeof window.patterm.onConversationEvent === 'function');
}

// With `snapshot`, the reply carries the conversation as `snapshot`, or why
// it couldn't be read as `snapshot_error`.
export async function subscribeConversation(processId: string, subscribed: boolean, snapshot = false): Promise<{ snapshot?: Record<string, unknown>; snapshot_error?: string; controlling?: boolean } | undefined> {
  if (window.patterm.agentSubscribe) {
    const reply = await window.patterm.agentSubscribe({ process_id: processId, subscribed, ...(snapshot ? { snapshot: true } : {}) }, 'stream');
    return {
      controlling: reply.controlling,
      ...(reply.conversation ? { snapshot: conversationEnvelope(reply.conversation) } : {}),
      ...(reply.snapshot_error ? { snapshot_error: reply.snapshot_error } : {})
    };
  }
  return await window.patterm.conversationSubscribe?.({ process_id: processId, subscribed, ...(snapshot ? { snapshot: true } : {}) }) as { snapshot?: Record<string, unknown>; snapshot_error?: string } | undefined;
}

// Control of a browser's agent. Only the controlling client writes to it.
export async function subscribeControl(processId: string, subscribed: boolean): Promise<{ controlling?: boolean } | undefined> {
  if (window.patterm.agentSubscribe) return window.patterm.agentSubscribe({ process_id: processId, subscribed }, 'control');
  return await window.patterm.terminalSubscribe({ process_id: processId, subscribed }) as { controlling?: boolean } | undefined;
}

export function onConversationEvents(handler: (batch: AgentEventBatch) => void): (() => void) | undefined {
  if (window.patterm.onAgentEvents) {
    return window.patterm.onAgentEvents((payload: ConversationEvents) => handler({
      processId: payload.processId,
      epoch: payload.epoch,
      resync: payload.resync,
      events: payload.events.map((event) => ({ ...event, processId: payload.processId, epoch: payload.epoch }) as AgentStreamEvent)
    }));
  }
  return window.patterm.onConversationEvent?.((payload) => {
    const event = payload as ConversationStreamEvent | null;
    if (event) handler({ processId: event.processId, resync: false, events: [event] });
  });
}

// A write to the agent, which needs the controlling client.
export async function agentWrite<K extends AgentOperation>(operation: K, args: AgentOperations[K][0]): Promise<AgentOperations[K][1]> {
  if (window.patterm.agentCall) return window.patterm.agentCall(operation, args);
  if (operation === 'compact') throw new Error('Compaction is unavailable here');
  const legacy = operation === 'send' ? legacySend(args as AgentOperations['send'][0]) : { ...args } as { process_id: string } & Record<string, unknown>;
  const tool = LEGACY_TOOLS[operation as Exclude<AgentOperation, 'compact'>];
  return await (window.patterm.integratedCall ? window.patterm.integratedCall(tool, legacy) : window.patterm.call(tool, legacy)) as AgentOperations[K][1];
}

function legacySend(args: AgentOperations['send'][0]): { process_id: string } & Record<string, unknown> {
  return {
    process_id: args.process_id,
    text: args.text,
    ...(args.references.length ? { references: args.references.map((path) => ({ path })) } : {}),
    ...(args.attachments.length ? { attachments: args.attachments } : {}),
    message_id: args.message_id
  };
}

// Tools the Rust server doesn't serve yet; they go over the TypeScript
// server's RPC or the desktop app's IPC.
export async function legacyIntegratedCall(tool: 'integrated_new', args: { process_id: string } & Record<string, unknown>): Promise<unknown> {
  return window.patterm.integratedCall ? window.patterm.integratedCall(tool, args) : window.patterm.call(tool, args);
}
