// The typed client API. Request and response types come from Rust
// (crates/patterm-protocol, and crates/patterm-history for history records)
// through ./generated, which `mbx test -p patterm-protocol -p
// patterm-history --lib` rewrites.
import type { AgentCloseAnswer, AgentCommand, AgentConfigure, AgentRestart, AgentRestarted, AgentConversation, AgentDelivery, AgentFormReply, AgentGoal, AgentNew, AgentNewStarted, AgentPermissionReply, AgentQuestionReply, AgentQueueUpdate, AgentRequest, AgentSend, AgentSent, AgentTask, FilesQuery, TaskOutputQuery, WorktreeFile } from './generated/agents';
import type { OlderPage } from './generated/conversation';
import type { RemoteAccess, RemoteAccessSaved, RemoteAccessView } from './generated/remote';
import type { UpdateApplied, UpdateSettingsChange, UpdateState } from './generated/updates';
import type { BrowserFrame, BrowserState } from './generated/browser';
import type { ApiError } from './generated/error';
import type { LaunchAgent, LaunchedAgent } from './generated/agents';
import type { DirectoryListing, DirectoryQuery } from './generated/directories';
import type { CloseRequestAnswer, CloseRequestAnswered, NotificationListQuery, NotificationPage, NotificationRead, NotificationResolve, NotificationSettings, NotificationState, NotificationTested, NotificationsUpdated } from './generated/notifications';
import type { PushPublicKey, PushSubscribe, PushSubscriptionSummary, PushUnsubscribe, PushUnsubscribed } from './generated/push';
import type { HarnessModelCatalog, HarnessPresetSettings, OpenCodeServiceRestarted, TranscriptImage } from './generated/harnesses';
import type { FigureSettings, StoredFigure, TemplateHistory, TemplatePage, TemplatePageQuery } from './generated/figures';
import type { ConversationList, ConversationPage, Families, FamilySearch, MediaData, MediaList } from './generated/history';
import type { HistoryFamiliesQuery, HistoryListQuery, HistoryPageQuery, HistoryResume, HistoryResumed, HistorySearchQuery, MediaQuery } from './generated/historyQueries';
import type { CommandContext, CommandList, CommandResult, RunCommand } from './generated/palette';
import type { ClosedProcesses, CreateProcess, CreatedProcess, RenameProcess, StoppedProcess, UpdateProcess, UpdatedProcess } from './generated/processes';
import type { CreatedProject, LogoCandidates, NewProject, Project } from './generated/projects';
import type { AppearanceSettings, IdleCompaction, IdleCompactionSettings, WorkspaceLayout } from './generated/settings';
import type { DiffFileContents, DiffScope, DiffSummary } from './generated/diffs';
import type { HostOverview, HostProjects, LinkProject, PairHost, PairingCode, ProjectLink } from './generated/hosts';
import type { SearchQuery, SearchResponse } from './generated/search';
import type { SessionSecrets } from './generated/secrets';
import type { OnboardingStatus, OnboardingUpdated, UpdateOnboarding } from './generated/onboarding';
import type { AgentSnoozed, ProjectSnoozed, ProjectWoke, ReminderDismissed, SnoozeAgent } from './generated/snooze';
import type { PinnedStatusLabel, SaveStatusLabel, StatusLabelSettings } from './generated/statusLabels';
import type { SaveTabLayout, StoredTabLayout } from './generated/tabLayouts';
import type {
  McpCallbackPaste, McpCallbackUrl, McpImportResult, McpServerDeleted, McpServerList, McpServerView, McpSignedIn, McpSignInStart,
  McpTestResult, McpToolPermissions, SaveMcpServer, SetMcpToolPermission, StartMcpSignIn
} from './generated/mcpServers';
import type { RoutineChanges, RoutineDeleted, RoutineList, RoutineLogQuery, RoutineRecord, RoutineRunRecord, RoutineRuns } from './generated/routines';
import type { SetTimer, Timer } from './generated/timers';
import type { TelemetryAccepted, TelemetryFeedback, TelemetryRecord, TelemetrySettings, TelemetrySettingsUpdate } from './generated/telemetry';
import type { UsagePlanSettings, UsageSummary } from './generated/usage';
import type { AbandonedWorktree, CreateWorktree, CreatedWorktree, LinkWorktree, WorktreeList } from './generated/worktrees';
import type { WorkbenchRead, WorkbenchRecord, WorkbenchRecordQuery, WorkbenchSince } from './generated/workbench';

export class ApiRequestError extends Error {
  constructor(message: string, readonly status: number) {
    super(message);
    this.name = 'ApiRequestError';
  }
}

// The Rust server's page advertises its typed API. A TypeScript-served page
// or Electron has no marker, so its calls keep the MCP tool path.
export const typedApi = (): boolean => (window.patterm as { typedApi?: boolean }).typedApi === true;

// A failed request's message: the Rust server sends `message`, the
// TypeScript server `error`.
export function errorMessage(payload: unknown, status: number): string {
  const body = payload as Partial<ApiError> & { error?: string } | null;
  return body?.message ?? body?.error ?? `Request failed (${status})`;
}

export async function apiRequest<T>(method: 'GET' | 'PUT' | 'POST' | 'DELETE', path: string, body?: unknown): Promise<T> {
  const response = await fetch(path, {
    method,
    cache: 'no-store',
    headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
    body: body === undefined ? null : JSON.stringify(body),
    signal: AbortSignal.timeout(60_000)
  });
  const payload: unknown = await response.json().catch(() => null);
  if (!response.ok) throw new ApiRequestError(errorMessage(payload, response.status), response.status);
  return payload as T;
}

export const settingsApi = {
  appearance: () => apiRequest<AppearanceSettings>('GET', '/api/settings/appearance'),
  updateAppearance: (value: AppearanceSettings) => apiRequest<AppearanceSettings>('PUT', '/api/settings/appearance', value),
  // Each browser keeps its own layout and sidebar; the server's are fallbacks.
  layout: () => apiRequest<WorkspaceLayout>('GET', '/api/settings/layout'),
  idleCompaction: () => apiRequest<IdleCompaction>('GET', '/api/settings/idle-compaction'),
  updateIdleCompaction: (value: IdleCompactionSettings) => apiRequest<IdleCompactionSettings>('PUT', '/api/settings/idle-compaction', value)
};

const project = (id: string) => `/api/projects/${encodeURIComponent(id)}`;

export const projectsApi = {
  create: (input: NewProject) => apiRequest<CreatedProject>('POST', '/api/projects', input),
  rename: (id: string, name: string) => apiRequest<Project>('PUT', `${project(id)}/name`, { name }),
  remove: (id: string) => apiRequest<null>('DELETE', project(id)),
  logoCandidates: (id: string) => apiRequest<LogoCandidates>('GET', `${project(id)}/logo-candidates`),
  setLogo: (id: string, logo: string | null) => apiRequest<Project>('PUT', `${project(id)}/logo`, { logo }),
  // Holds its notifications until `until`, an ISO date-time in the future.
  snooze: (id: string, until: string) => apiRequest<ProjectSnoozed>('PUT', `${project(id)}/snooze`, { until }),
  wake: (id: string) => apiRequest<ProjectWoke>('DELETE', `${project(id)}/snooze`),
  directories: (query: DirectoryQuery) => {
    const params = new URLSearchParams();
    if (query.path) params.set('path', query.path);
    if (query.filter) params.set('filter', query.filter);
    if (query.showHidden) params.set('showHidden', 'true');
    return apiRequest<DirectoryListing>('GET', `/api/directories?${params}`);
  }
};

const id = encodeURIComponent;

// A query string from the fields that are set.
function query(params: object): string {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value !== undefined && value !== null) search.set(key, String(value));
  }
  const text = search.toString();
  return text ? `?${text}` : '';
}

export const processesApi = {
  create: (input: CreateProcess) => apiRequest<CreatedProcess>('POST', '/api/processes', input),
  update: (processId: string, input: UpdateProcess) => apiRequest<UpdatedProcess>('PUT', `/api/processes/${id(processId)}`, input),
  rename: (processId: string, input: RenameProcess) => apiRequest<RenameProcess>('PUT', `/api/processes/${id(processId)}/name`, input),
  restart: (processId: string) => apiRequest<CreatedProcess>('POST', `/api/processes/${id(processId)}/restart`, {}),
  stop: (processId: string) => apiRequest<StoppedProcess>('POST', `/api/processes/${id(processId)}/stop`, {}),
  close: (processId: string) => apiRequest<ClosedProcesses>('POST', `/api/processes/${id(processId)}/close`, {}),
  answerCloseRequest: (processId: string, input: CloseRequestAnswer) => apiRequest<CloseRequestAnswered>('POST', `/api/processes/${id(processId)}/close-request`, input),
  // Pins a status label, by id or name, on an agent, or clears it with null.
  setStatusLabel: (processId: string, label: string | null) => apiRequest<PinnedStatusLabel>('PUT', `/api/processes/${id(processId)}/status-label`, { label }),
  // Sleeps until the agent's next message; the reminder shows when it wakes.
  snooze: (processId: string, input: SnoozeAgent) => apiRequest<AgentSnoozed>('POST', `/api/processes/${id(processId)}/snooze`, input),
  unsnooze: (processId: string) => apiRequest<AgentSnoozed>('DELETE', `/api/processes/${id(processId)}/snooze`),
  dismissReminder: (processId: string) => apiRequest<ReminderDismissed>('DELETE', `/api/processes/${id(processId)}/snooze/reminder`)
};

export const notificationsApi = {
  state: () => apiRequest<NotificationState>('GET', '/api/notifications/state'),
  list: (input: NotificationListQuery = {}) => apiRequest<NotificationPage>('GET', `/api/notifications${query(input)}`),
  read: (input: NotificationRead) => apiRequest<NotificationsUpdated>('POST', '/api/notifications/read', input),
  resolve: (input: NotificationResolve) => apiRequest<NotificationsUpdated>('POST', '/api/notifications/resolve', input),
  test: () => apiRequest<NotificationTested>('POST', '/api/notifications/test'),
  settings: () => apiRequest<NotificationSettings>('GET', '/api/settings/notifications'),
  // Saved whole, as Settings edits them.
  updateSettings: (value: NotificationSettings) => apiRequest<NotificationSettings>('PUT', '/api/settings/notifications', value)
};

// Web Push to the owner's devices.
export const pushApi = {
  key: () => apiRequest<PushPublicKey>('GET', '/api/push/key'),
  subscriptions: () => apiRequest<PushSubscriptionSummary[]>('GET', '/api/push/subscriptions'),
  subscribe: (input: PushSubscribe) => apiRequest<PushSubscriptionSummary>('POST', '/api/push/subscriptions', input),
  // By endpoint or ID.
  unsubscribe: (input: PushUnsubscribe) => apiRequest<PushUnsubscribed>('DELETE', '/api/push/subscriptions', input)
};

export const statusLabelsApi = {
  list: () => apiRequest<StatusLabelSettings>('GET', '/api/settings/status-labels'),
  // Adds a label, or edits the one `id` names.
  save: (input: SaveStatusLabel) => apiRequest<StatusLabelSettings>('POST', '/api/settings/status-labels', input),
  remove: (labelId: string) => apiRequest<StatusLabelSettings>('DELETE', `/api/settings/status-labels/${id(labelId)}`)
};

// The Get started checklist. A refresh reads the shell's environment again
// and scans for agent CLIs first.
export const onboardingApi = {
  status: (refresh = false) => apiRequest<OnboardingStatus>('GET', `/api/settings/onboarding${refresh ? '?refresh=true' : ''}`),
  update: (input: UpdateOnboarding) => apiRequest<OnboardingUpdated>('PUT', '/api/settings/onboarding', input)
};

// The owner's tab layouts, one per scope. A save names the revision it
// edited and is refused (409) if another client saved since.
export const tabLayoutsApi = {
  get: (scope: string) => apiRequest<StoredTabLayout>('GET', `/api/settings/tab-layouts/${id(scope)}`),
  save: (scope: string, input: SaveTabLayout) => apiRequest<StoredTabLayout>('PUT', `/api/settings/tab-layouts/${id(scope)}`, input)
};

// Settings → MCP servers.
export const mcpServersApi = {
  list: () => apiRequest<McpServerList>('GET', '/api/mcp-servers'),
  // Adds a server, or edits the one `id` names.
  save: (input: SaveMcpServer) => apiRequest<McpServerView>('POST', '/api/mcp-servers', input),
  remove: (serverId: string) => apiRequest<McpServerDeleted>('DELETE', `/api/mcp-servers/${id(serverId)}`),
  importAll: () => apiRequest<McpImportResult>('POST', '/api/mcp-servers/import', {}),
  test: (serverId: string) => apiRequest<McpTestResult>('POST', `/api/mcp-servers/${id(serverId)}/test`, {}),
  startSignIn: (serverId: string, input: StartMcpSignIn) => apiRequest<McpSignInStart>('POST', `/api/mcp-servers/${id(serverId)}/sign-in`, input),
  cancelSignIn: (serverId: string) => apiRequest<Record<string, never>>('DELETE', `/api/mcp-servers/${id(serverId)}/sign-in`),
  signOut: (serverId: string) => apiRequest<Record<string, never>>('POST', `/api/mcp-servers/${id(serverId)}/sign-out`, {}),
  // A redirect address the browser could not deliver, pasted back.
  completeSignIn: (input: McpCallbackUrl) => apiRequest<McpSignedIn>('POST', '/api/mcp-sign-in/complete', input),
  // Any pasted address: finished only when it is a Patterm sign-in's.
  pasteCallback: (input: McpCallbackUrl) => apiRequest<McpCallbackPaste>('POST', '/api/mcp-sign-in/paste', input),
  // `patterm` names Patterm's own tools.
  toolPermissions: (serverKey: string, refresh = false) =>
    apiRequest<McpToolPermissions>('GET', `/api/mcp-servers/${id(serverKey)}/tools${refresh ? '?refresh=true' : ''}`),
  setToolPermission: (serverKey: string, input: SetMcpToolPermission) =>
    apiRequest<Record<string, never>>('PUT', `/api/mcp-servers/${id(serverKey)}/tools`, input)
};

export const searchApi = {
  search: (input: SearchQuery) => apiRequest<SearchResponse>('GET', `/api/search${query(input)}`)
};

// An agent's secrets, without values. The owner answers them over the
// socket (`patterm:secrets:save` and `patterm:secrets:remove`).
export const secretsApi = {
  list: (processId: string) => apiRequest<SessionSecrets>('GET', `/api/processes/${id(processId)}/secrets`)
};

export const worktreesApi = {
  list: (projectId: string) => apiRequest<WorktreeList>('GET', `/api/projects/${id(projectId)}/worktrees`),
  create: (projectId: string, input: CreateWorktree) => apiRequest<CreatedWorktree>('POST', `/api/projects/${id(projectId)}/worktrees`, input),
  link: (projectId: string, input: LinkWorktree) => apiRequest<CreatedWorktree>('POST', `/api/projects/${id(projectId)}/worktrees/link`, input),
  abandon: (worktreeId: string) => apiRequest<AbandonedWorktree>('DELETE', `/api/worktrees/${id(worktreeId)}`),
  diff: (worktreeId: string, scope: DiffScope) => apiRequest<DiffSummary>('GET', `/api/worktrees/${id(worktreeId)}/diff${query({ scope })}`),
  diffFile: (worktreeId: string, scope: DiffScope, path: string) => apiRequest<DiffFileContents>('GET', `/api/worktrees/${id(worktreeId)}/diff/file${query({ path, scope })}`)
};

// The project context operations, such as `todo_create` or
// `session_context`, run as the owner. Their arguments and replies are the
// MCP tools' (see ./generated/context).
export const contextApi = {
  run: <T>(projectId: string, operation: string, args: Record<string, unknown> = {}) =>
    apiRequest<T>('POST', `/api/projects/${id(projectId)}/context/${id(operation)}`, args)
};

// The Scheduled page's routines, in every project.
export const routinesApi = {
  list: () => apiRequest<RoutineList>('GET', '/api/routines'),
  create: (input: RoutineChanges) => apiRequest<RoutineRecord>('POST', '/api/routines', input),
  update: (routineId: string, changes: RoutineChanges) => apiRequest<RoutineRecord>('PUT', `/api/routines/${id(routineId)}`, changes),
  delete: (routineId: string) => apiRequest<RoutineDeleted>('DELETE', `/api/routines/${id(routineId)}`),
  runNow: (routineId: string) => apiRequest<RoutineRunRecord>('POST', `/api/routines/${id(routineId)}/run`),
  runs: (routineId: string, limit?: number) => apiRequest<RoutineRuns>('GET', `/api/routines/${id(routineId)}/runs${query({ limit })}`),
  log: (input: RoutineLogQuery = {}) => apiRequest<RoutineRuns>('GET', `/api/routine-runs${query(input)}`),
  run: (runId: string) => apiRequest<RoutineRunRecord>('GET', `/api/routine-runs/${id(runId)}`)
};

const peer = (hostId: string) => `/api/hosts/peers/${id(hostId)}`;

// Settings › Hosts. Pairing changes this host only, so it is never relayed.
export const hostsApi = {
  read: () => apiRequest<HostOverview>('GET', '/api/hosts'),
  rename: (name: string) => apiRequest<HostOverview>('PUT', '/api/hosts/name', { name }),
  pair: (input: PairHost) => apiRequest<HostOverview>('POST', '/api/hosts/pair', input),
  createCode: () => apiRequest<PairingCode>('POST', '/api/hosts/pairing-code'),
  cancelCode: () => apiRequest<{ ok: true }>('DELETE', '/api/hosts/pairing-code'),
  unpair: (hostId: string) => apiRequest<HostOverview>('DELETE', peer(hostId)),
  showAgents: (hostId: string, show: boolean) => apiRequest<HostOverview>('PUT', `${peer(hostId)}/show-agents`, { show_agents: show }),
  projects: (hostId: string) => apiRequest<HostProjects>('GET', `${peer(hostId)}/projects`),
  link: (hostId: string, input: LinkProject) => apiRequest<ProjectLink[]>('POST', `${peer(hostId)}/links`, input),
  unlink: (hostId: string, projectId: string) => apiRequest<ProjectLink[]>('DELETE', `${peer(hostId)}/links/${id(projectId)}`)
};

export const timersApi = {
  set: (input: SetTimer) => apiRequest<Timer>('POST', '/api/timers', input)
};

export const harnessApi = {
  // Launches an agent for the user; its first message goes once it's ready.
  launch: (input: LaunchAgent) => apiRequest<LaunchedAgent>('POST', '/api/agents', input),
  presets: () => apiRequest<HarnessPresetSettings>('GET', '/api/settings/harness-presets'),
  updatePresets: (value: HarnessPresetSettings) => apiRequest<HarnessPresetSettings>('PUT', '/api/settings/harness-presets', value),
  models: () => apiRequest<HarnessModelCatalog>('GET', '/api/harnesses/models'),
  refreshModels: () => apiRequest<HarnessModelCatalog>('POST', '/api/harnesses/models/refresh'),
  // Restarts OpenCode's shared server with the installed CLI, interrupting
  // every running OpenCode turn.
  restartOpenCode: () => apiRequest<OpenCodeServiceRestarted>('POST', '/api/harnesses/opencode/restart'),
  // A stored Integrated transcript image by its hash.
  transcriptImage: (sha256: string) => apiRequest<TranscriptImage>('GET', `/api/transcript-images/${id(sha256)}`)
};

const agent = (processId: string) => `/api/agents/${id(processId)}`;

// Reads of an Integrated agent's conversation. Writes go over the socket
// (`AgentOperations`), where only the controlling client may send them.
export const agentsApi = {
  // The snapshot includes Patterm's held prompts and code-mode approvals.
  conversation: (processId: string) => apiRequest<AgentConversation>('GET', `${agent(processId)}/conversation`),
  older: (processId: string, cursor: string) => apiRequest<OlderPage>('GET', `${agent(processId)}/older${query({ cursor })}`),
  delivery: (processId: string, messageId: string) => apiRequest<AgentDelivery>('GET', `${agent(processId)}/delivery${query({ message_id: messageId })}`),
  // The harness's own task output: a page of messages, text, a workflow or
  // a board, or `unchanged` since `since`.
  taskOutput: (processId: string, taskId: string, input: TaskOutputQuery = {}) => apiRequest<Record<string, unknown>>('GET', `${agent(processId)}/tasks/${id(taskId)}/output${query(input)}`),
  files: (processId: string, input: FilesQuery = {}) => apiRequest<WorktreeFile[]>('GET', `${agent(processId)}/files${query(input)}`)
};

// `patterm:agent:<operation>` on the socket: [request, reply].
export interface AgentOperations {
  send: [AgentSend, AgentSent];
  interrupt: [AgentRequest, unknown];
  permission: [AgentPermissionReply, unknown];
  question: [AgentQuestionReply, unknown];
  form: [AgentFormReply, unknown];
  configure: [AgentConfigure, unknown];
  command: [AgentCommand, unknown];
  goal: [AgentGoal, unknown];
  compact: [AgentRequest, unknown];
  queue: [AgentQueueUpdate, unknown];
  'task-stop': [AgentTask, unknown];
  // Answers a close request; feedback becomes the agent's next prompt.
  'close-answer': [AgentCloseAnswer, unknown];
  // Resumes the conversation in a new process, which replaces this one.
  restart: [AgentRestart, AgentRestarted];
  // Starts a fresh conversation, which replaces this one when it was idle.
  new: [AgentNew, AgentNewStarted];
}
export type AgentOperation = keyof AgentOperations;

export const workbenchApi = {
  read: (since: WorkbenchSince = {}) => apiRequest<WorkbenchRead>('GET', `/api/workbench${query(since)}`),
  record: (input: WorkbenchRecordQuery) => apiRequest<WorkbenchRecord>('GET', `/api/workbench/record${query(input)}`)
};

export const commandsApi = {
  list: (context: CommandContext) => apiRequest<CommandList>('GET', `/api/commands${query(context)}`),
  run: (input: RunCommand) => apiRequest<CommandResult>('POST', '/api/commands/run', input)
};

// HTML figures: the switch, saved template versions, and the stored pages
// and template pages the renderer draws.
export const figuresApi = {
  settings: () => apiRequest<FigureSettings>('GET', '/api/settings/figures'),
  updateSettings: (value: FigureSettings) => apiRequest<FigureSettings>('PUT', '/api/settings/figures', value),
  templates: () => apiRequest<TemplateHistory>('GET', '/api/settings/figure-templates'),
  stored: (sha256: string) => apiRequest<StoredFigure>('GET', `/api/figures/${id(sha256)}`),
  templatePage: (input: TemplatePageQuery) => apiRequest<TemplatePage>('GET', `/api/figure-templates/page${query(input)}`)
};

// Settings › Remote access. A saved change applies when the server restarts.
export const accessApi = {
  remote: () => apiRequest<RemoteAccessView>('GET', '/api/access/remote'),
  updateRemote: (input: RemoteAccess) => apiRequest<RemoteAccessSaved>('POST', '/api/access/remote', input)
};

// Settings › About's updates on this server.
export const updatesApi = {
  state: () => apiRequest<UpdateState>('GET', '/api/settings/updates'),
  updateSettings: (change: UpdateSettingsChange) => apiRequest<UpdateState>('PUT', '/api/settings/updates', change),
  check: () => apiRequest<UpdateState>('POST', '/api/updates/check'),
  apply: (version: string) => apiRequest<UpdateApplied>('POST', '/api/updates/apply', { confirmed: true, version })
};

// An agent's browser. Acting in it goes over the socket (lib/browser.ts).
export const browserApi = {
  state: (processId: string) => apiRequest<BrowserState>('GET', `/api/browser/${id(processId)}/state`),
  frame: (processId: string, after: number) => apiRequest<BrowserFrame>('GET', `/api/browser/${id(processId)}/frame?after=${after}`)

};

// This host's imported conversation history. A paired host's records keep
// using its tools until pairing moves to the typed API.
export const historyApi = {
  list: (projectId: string, input: HistoryListQuery = {}) => apiRequest<ConversationList>('GET', `${project(projectId)}/history${query(input)}`),
  families: (projectId: string, input: HistoryFamiliesQuery = {}) => apiRequest<Families>('GET', `${project(projectId)}/history/families${query(input)}`),
  search: (projectId: string, input: HistorySearchQuery) => apiRequest<FamilySearch>('GET', `${project(projectId)}/history/search${query(input)}`),
  conversation: (conversationId: string, input: HistoryPageQuery = {}) => apiRequest<ConversationPage>('GET', `/api/history/conversations/${id(conversationId)}${query(input)}`),
  // Continues a conversation as a live agent, replacing an empty tab.
  resume: (input: HistoryResume) => apiRequest<HistoryResumed>('POST', '/api/history/resume', input),
  media: (projectId: string, input: MediaQuery = {}) => apiRequest<MediaList>('GET', `${project(projectId)}/media${query(input)}`),
  mediaData: (projectId: string, sha256: string) => apiRequest<MediaData>('GET', `${project(projectId)}/media/${id(sha256)}`)
};

export const usageApi = {
  summary: (days: number) => apiRequest<UsageSummary>('GET', `/api/usage${query({ days })}`),
  plans: () => apiRequest<UsagePlanSettings>('GET', '/api/settings/usage-plans'),
  updatePlans: (settings: UsagePlanSettings) => apiRequest<UsagePlanSettings>('PUT', '/api/settings/usage-plans', settings)
};

export const telemetryApi = {
  settings: () => apiRequest<TelemetrySettings>('GET', '/api/settings/telemetry'),
  update: (settings: TelemetrySettingsUpdate) => apiRequest<TelemetrySettings>('PUT', '/api/settings/telemetry', settings),
  record: (report: TelemetryRecord) => apiRequest<TelemetryAccepted>('POST', '/api/telemetry/record', report),
  feedback: (feedback: TelemetryFeedback) => apiRequest<TelemetryAccepted>('POST', '/api/telemetry/feedback', feedback)
};
