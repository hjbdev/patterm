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
import type { HarnessList, HarnessModelCatalog, HarnessPresetSettings, OpenCodeServiceRestarted, TranscriptImage } from './generated/harnesses';
import type { FigureSettings, StoredFigure, TemplateHistory, TemplatePage, TemplatePageQuery } from './generated/figures';
import type { ConversationList, ConversationPage, Families, FamilySearch, ImportStatus, MediaData, MediaList } from './generated/history';
import type { HistoryFamiliesQuery, HistoryImport, HistoryImportEnqueued, HistoryImportQueueSnapshot, HistoryListQuery, HistoryPageQuery, HistoryResetImports, HistoryResume, HistoryResumed, HistorySearchQuery, MediaQuery } from './generated/historyQueries';
import type { CommandContext, CommandList, CommandResult, RunCommand } from './generated/palette';
import type { ClosedProcesses, CreateProcess, CreatedProcess, RenameProcess, StoppedProcess, UpdateProcess, UpdatedProcess } from './generated/processes';
import type { CreatedProject, LogoCandidates, NewProject, Project } from './generated/projects';
import type { AppearanceSettings, IdleCompaction, IdleCompactionSettings, WorkspaceLayout } from './generated/settings';
import type { SemanticSearchStatus, SemanticSearchUpdate } from './generated/semantic';
import type { AutoSummarySettings, AutoSummaryStatus } from './generated/autoSummaries';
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
import type { BotMessage, BotMessagesPage, BotMessagesQuery, BotPresence, BotRelayState, BotSettings, BotStart, BotState, BotStates, BotsOverview, DiscordBotStatus, SavedBots } from './generated/bots';
import type { AutomationCreate, AutomationDeleted, AutomationList, AutomationLogQuery, AutomationRecord, AutomationRunRecord, AutomationRuns, AutomationUpdate } from './generated/automations';
import type { RoutineChanges, RoutineDeleted, RoutineList, RoutineLogQuery, RoutineRecord, RoutineRunRecord, RoutineRuns } from './generated/routines';
import type { SetTimer, Timer } from './generated/timers';
import type { TelemetryAccepted, TelemetryFeedback, TelemetryRecord, TelemetrySettings, TelemetrySettingsUpdate } from './generated/telemetry';
import type { UsagePlanSettings, UsageSummary } from './generated/usage';
import type { AbandonedWorktree, CreateWorktree, CreatedWorktree, LinkWorktree, WorktreeList } from './generated/worktrees';
import type { WorkbenchRead, WorkbenchRecord, WorkbenchRecordQuery, WorkbenchSince } from './generated/workbench';

export type FieldErrors = Record<string, string[]>;

export class ApiRequestError extends Error {
  constructor(message: string, readonly status: number, readonly errors: FieldErrors = {}) {
    super(message);
    this.name = 'ApiRequestError';
  }
}

// Validation responses may carry a message per field. Other errors
// carry only their message.
function fieldErrors(payload: unknown): FieldErrors {
  const errors = (payload as { errors?: unknown } | null)?.errors;
  if (!errors || typeof errors !== 'object' || Array.isArray(errors)) return {};
  const parsed: FieldErrors = {};
  for (const [field, messages] of Object.entries(errors)) {
    if (Array.isArray(messages)) parsed[field] = messages.filter((message): message is string => typeof message === 'string');
  }
  return parsed;
}

// The Rust server's page advertises its typed API. A TypeScript-served page
// or Electron has no marker, so its calls keep the MCP tool path.
export const typedApi = (): boolean => window.patterm?.typedApi === true;

let unauthorizedHandler: (() => void) | null = null;

export function setUnauthorizedHandler(handler: () => void): void {
  unauthorizedHandler = handler;
}

// One transport per backend: the typed route on a Rust page, the legacy MCP
// tool elsewhere. A failed call is never retried on the other transport.
const legacy = <T>(tool: string, args: unknown = {}, host?: Host): Promise<T> =>
  window.patterm.call(tool, args, host ?? undefined) as Promise<T>;

// A failed request's message: the Rust server sends `message`, the
// TypeScript server `error`.
export function errorMessage(payload: unknown, status: number): string {
  const body = payload as Partial<ApiError> & { error?: string } | null;
  return body?.message ?? body?.error ?? `Request failed (${status})`;
}

// Ordinary requests are bounded. A launch waits for the harness host to start
// the CLI; the Rust server allows 120s for that and another 120s to reconcile
// a lost start reply, so the client allows enough room for both.
const REQUEST_TIMEOUT_MS = 60_000;
const LAUNCH_TIMEOUT_MS = 300_000;

export async function apiRequest<T>(method: 'GET' | 'PUT' | 'POST' | 'DELETE', path: string, body?: unknown, background?: AbortSignal, timeoutMs = REQUEST_TIMEOUT_MS): Promise<T> {
  const timeout = AbortSignal.timeout(timeoutMs);
  const response = await fetch(path, {
    method,
    cache: 'no-store',
    headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
    body: body === undefined ? null : JSON.stringify(body),
    priority: background ? 'low' : 'auto',
    signal: background ? AbortSignal.any([background, timeout]) : timeout
  });
  const payload: unknown = await response.json().catch(() => null);
  if (!response.ok) {
    if (response.status === 401) unauthorizedHandler?.();
    throw new ApiRequestError(errorMessage(payload, response.status), response.status, fieldErrors(payload));
  }
  return payload as T;
}

// Any of the setting's fields; within models and reasoning, any provider's.
export type AutoSummarySettingsPatch = {
  [Key in keyof AutoSummarySettings]?: AutoSummarySettings[Key] extends object ? Partial<AutoSummarySettings[Key]> : AutoSummarySettings[Key];
};

export const settingsApi = {
  appearance: () => apiRequest<AppearanceSettings>('GET', '/api/settings/appearance'),
  updateAppearance: (value: AppearanceSettings) => apiRequest<AppearanceSettings>('PUT', '/api/settings/appearance', value),
  // Each browser keeps its own layout and sidebar; the server's are fallbacks.
  layout: () => apiRequest<WorkspaceLayout>('GET', '/api/settings/layout'),
  idleCompaction: (host?: Host) => apiRequest<IdleCompaction>('GET', on('/api/settings/idle-compaction', host)),
  updateIdleCompaction: (value: IdleCompactionSettings, host?: Host) => apiRequest<IdleCompactionSettings>('PUT', on('/api/settings/idle-compaction', host), value),
  autoSummaries: (host?: Host) => apiRequest<AutoSummaryStatus>('GET', on('/api/settings/auto-summaries', host)),
  // Changes only the fields it names, keeping the rest as stored.
  updateAutoSummaries: (changed: AutoSummarySettingsPatch, host?: Host) => apiRequest<AutoSummarySettings>('PUT', on('/api/settings/auto-summaries', host), changed),
  testAutoSummaries: (value: AutoSummarySettingsPatch, host?: Host) => apiRequest<{ ok: true }>('POST', on('/api/settings/auto-summaries/test', host), value),
  controlAutoSummaries: (sessionId: string, projectId: string, operation: 'inspect' | 'rebuild' | 'cancel' | 'resume', host?: Host) =>
    apiRequest<{ coverage: string; processedMessages: number; totalMessages: number; estimatedCalls: number; rebuilding: boolean; paused: boolean; enabled: boolean }>(
      'POST',
      on('/api/settings/auto-summaries/control', host),
      { session_id: sessionId, project_id: projectId, operation }
    )
};

// Owner-local semantic search: the model and index never leave this host, so
// these never take a host or relay.
export const semanticApi = {
  status: () => apiRequest<SemanticSearchStatus>('GET', '/api/settings/semantic-search'),
  update: (input: SemanticSearchUpdate) => apiRequest<SemanticSearchStatus>('PUT', '/api/settings/semantic-search', input),
  install: () => apiRequest<SemanticSearchStatus>('POST', '/api/settings/semantic-search/install', {}),
  cancel: () => apiRequest<SemanticSearchStatus>('POST', '/api/settings/semantic-search/cancel', {}),
  rebuild: () => apiRequest<SemanticSearchStatus>('POST', '/api/settings/semantic-search/rebuild', {}),
  remove: () => apiRequest<SemanticSearchStatus>('POST', '/api/settings/semantic-search/remove', { confirmed: true })
};

const project = (id: string) => `/api/projects/${encodeURIComponent(id)}`;

export const projectsApi = {
  list: (host?: Host) => apiRequest<Project[]>('GET', on('/api/projects', host)),
  create: (input: NewProject, host?: Host) => apiRequest<CreatedProject>('POST', on('/api/projects', host), input),
  rename: (id: string, name: string) => apiRequest<Project>('PUT', `${project(id)}/name`, { name }),
  remove: (id: string) => apiRequest<null>('DELETE', project(id)),
  logoCandidates: (id: string) => apiRequest<LogoCandidates>('GET', `${project(id)}/logo-candidates`),
  setLogo: (id: string, logo: string | null) => apiRequest<Project>('PUT', `${project(id)}/logo`, { logo }),
  // Holds its notifications until `until`, an ISO date-time in the future.
  snooze: (id: string, until: string) => apiRequest<ProjectSnoozed>('PUT', `${project(id)}/snooze`, { until }),
  wake: (id: string) => apiRequest<ProjectWoke>('DELETE', `${project(id)}/snooze`),
  directories: (query: DirectoryQuery, host?: Host) => {
    const params = new URLSearchParams();
    if (query.path) params.set('path', query.path);
    if (query.filter) params.set('filter', query.filter);
    if (query.showHidden) params.set('showHidden', 'true');
    const suffix = params.toString();
    return apiRequest<DirectoryListing>('GET', on(suffix ? `/api/directories?${suffix}` : '/api/directories', host));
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

// A paired host's settings: the server relays a request naming `host` to
// that host. Records name their host by their qualified IDs instead.
export type Host = string | null | undefined;
function on(path: string, host: Host): string {
  if (!host) return path;
  return `${path}${path.includes('?') ? '&' : '?'}host=${encodeURIComponent(host)}`;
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
  test: (host?: Host) => apiRequest<NotificationTested>('POST', on('/api/notifications/test', host)),
  settings: (host?: Host) => apiRequest<NotificationSettings>('GET', on('/api/settings/notifications', host)),
  // Saved whole, as Settings edits them.
  updateSettings: (value: NotificationSettings, host?: Host) => apiRequest<NotificationSettings>('PUT', on('/api/settings/notifications', host), value)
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
  list: (host?: Host) => apiRequest<StatusLabelSettings>('GET', on('/api/settings/status-labels', host)),
  // Adds a label, or edits the one `id` names.
  save: (input: SaveStatusLabel, host?: Host) => apiRequest<StatusLabelSettings>('POST', on('/api/settings/status-labels', host), input),
  remove: (labelId: string, host?: Host) => apiRequest<StatusLabelSettings>('DELETE', on(`/api/settings/status-labels/${id(labelId)}`, host))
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

// The TypeScript server's hidden callback action also names what handled the
// paste; the Rust route reports the same handled flag and server name.
export type LegacyMcpCallbackPaste = { handled: false } | { handled: true; kind: 'patterm'; name?: string };
export type McpCallbackPasteResult = McpCallbackPaste | LegacyMcpCallbackPaste;

// Settings → MCP servers.
export const mcpServersApi = {
  list: (host?: Host) => apiRequest<McpServerList>('GET', on('/api/mcp-servers', host)),
  // Adds a server, or edits the one `id` names.
  save: (input: SaveMcpServer, host?: Host) => apiRequest<McpServerView>('POST', on('/api/mcp-servers', host), input),
  remove: (serverId: string, host?: Host) => apiRequest<McpServerDeleted>('DELETE', on(`/api/mcp-servers/${id(serverId)}`, host)),
  importAll: (host?: Host) => apiRequest<McpImportResult>('POST', on('/api/mcp-servers/import', host), {}),
  test: (serverId: string, host?: Host) => apiRequest<McpTestResult>('POST', on(`/api/mcp-servers/${id(serverId)}/test`, host), {}),
  startSignIn: (serverId: string, input: StartMcpSignIn, host?: Host) => apiRequest<McpSignInStart>('POST', on(`/api/mcp-servers/${id(serverId)}/sign-in`, host), input),
  cancelSignIn: (serverId: string, host?: Host) => apiRequest<Record<string, never>>('DELETE', on(`/api/mcp-servers/${id(serverId)}/sign-in`, host)),
  signOut: (serverId: string, host?: Host) => apiRequest<Record<string, never>>('POST', on(`/api/mcp-servers/${id(serverId)}/sign-out`, host), {}),
  // A redirect address the browser could not deliver, pasted back.
  completeSignIn: (input: McpCallbackUrl, host?: Host) => apiRequest<McpSignedIn>('POST', on('/api/mcp-sign-in/complete', host), input),
  // Any pasted address: finished only when it is a Patterm sign-in's.
  pasteCallback: (input: McpCallbackUrl): Promise<McpCallbackPasteResult> => typedApi()
    ? apiRequest<McpCallbackPaste>('POST', '/api/mcp-sign-in/paste', input)
    : legacy<LegacyMcpCallbackPaste>('mcp_callback_paste', input),
  // `patterm` names Patterm's own tools.
  toolPermissions: (serverKey: string, refresh = false, host?: Host) =>
    apiRequest<McpToolPermissions>('GET', on(`/api/mcp-servers/${id(serverKey)}/tools${refresh ? '?refresh=true' : ''}`, host)),
  setToolPermission: (serverKey: string, input: SetMcpToolPermission, host?: Host) =>
    apiRequest<Record<string, never>>('PUT', on(`/api/mcp-servers/${id(serverKey)}/tools`, host), input)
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
export const botsApi = {
  settings: (host?: Host) => apiRequest<BotsOverview>('GET', on('/api/settings/bots', host)),
  saveSettings: (settings: BotSettings & { revision?: string }, host?: Host) => apiRequest<SavedBots>('PUT', on('/api/settings/bots', host), settings),
  states: () => apiRequest<BotStates>('GET', '/api/bots/state'),
  state: (botId: string) => apiRequest<BotRelayState>('GET', `/api/bots/${id(botId)}/state`),
  messages: (botId: string, input: BotMessagesQuery = {}) => apiRequest<BotMessagesPage>('GET', `/api/bots/${id(botId)}/messages${query(input)}`),
  start: (botId: string, input: BotStart) => apiRequest<BotState>('POST', `/api/bots/${id(botId)}/start`, input),
  setFocus: (botId: string, enabled: boolean) => apiRequest<BotRelayState>('PUT', `/api/bots/${id(botId)}/focus`, { enabled }),
  discordStatus: (botId: string) => apiRequest<DiscordBotStatus>('GET', `/api/bots/${id(botId)}/discord`),
  setDiscordToken: (botId: string, token: string | null) => apiRequest<DiscordBotStatus>('PUT', `/api/bots/${id(botId)}/discord/token`, { token }),
  voiceStop: (callId: string, host?: Host) => apiRequest<{ ok: true }>('POST', on('/api/bots/voice/stop', host), { call_id: callId })
};

export const routinesApi = {
  list: (host?: Host) => apiRequest<RoutineList>('GET', on('/api/routines', host)),
  create: (input: RoutineChanges, host?: Host) => apiRequest<RoutineRecord>('POST', on('/api/routines', host), input),
  update: (routineId: string, changes: RoutineChanges, host?: Host) => apiRequest<RoutineRecord>('PUT', on(`/api/routines/${id(routineId)}`, host), changes),
  delete: (routineId: string, host?: Host) => apiRequest<RoutineDeleted>('DELETE', on(`/api/routines/${id(routineId)}`, host)),
  runNow: (routineId: string, host?: Host) => apiRequest<RoutineRunRecord>('POST', on(`/api/routines/${id(routineId)}/run`, host)),
  runs: (routineId: string, limit?: number, host?: Host) => apiRequest<RoutineRuns>('GET', on(`/api/routines/${id(routineId)}/runs${query({ limit })}`, host)),
  log: (input: RoutineLogQuery = {}, host?: Host) => apiRequest<RoutineRuns>('GET', on(`/api/routine-runs${query(input)}`, host)),
  run: (runId: string, host?: Host) => apiRequest<RoutineRunRecord>('GET', on(`/api/routine-runs/${id(runId)}`, host))
};

export const automationsApi = {
  list: (host?: Host) => apiRequest<AutomationList>('GET', on('/api/automations', host)),
  get: (automationId: string, host?: Host) => apiRequest<AutomationRecord>('GET', on(`/api/automations/${id(automationId)}`, host)),
  create: (input: AutomationCreate, host?: Host) => apiRequest<AutomationRecord>('POST', on('/api/automations', host), input),
  update: (automationId: string, patch: AutomationUpdate, host?: Host) => apiRequest<AutomationRecord>('PUT', on(`/api/automations/${id(automationId)}`, host), patch),
  delete: (automationId: string, host?: Host) => apiRequest<AutomationDeleted>('DELETE', on(`/api/automations/${id(automationId)}`, host)),
  runNow: (automationId: string, host?: Host) => apiRequest<AutomationRunRecord>('POST', on(`/api/automations/${id(automationId)}/run`, host)),
  runs: (automationId: string, limit?: number, host?: Host) => apiRequest<AutomationRuns>('GET', on(`/api/automations/${id(automationId)}/runs${query({ limit })}`, host)),
  log: (input: AutomationLogQuery = {}, host?: Host) => apiRequest<AutomationRuns>('GET', on(`/api/automation-runs${query(input)}`, host)),
  run: (runId: string, host?: Host) => apiRequest<AutomationRunRecord>('GET', on(`/api/automation-runs/${id(runId)}`, host))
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
  // A linked peer is named explicitly; records in the body keep their
  // qualified IDs for the relay's own check.
  launch: (input: LaunchAgent, host?: Host) => apiRequest<LaunchedAgent>('POST', on('/api/agents', host), input, undefined, LAUNCH_TIMEOUT_MS),
  // Installed harnesses; the shell scan runs where the host is.
  list: (host?: Host) => apiRequest<HarnessList>('GET', on('/api/harnesses', host)),
  presets: (host?: Host) => apiRequest<HarnessPresetSettings>('GET', on('/api/settings/harness-presets', host)),
  updatePresets: (value: HarnessPresetSettings, host?: Host) => apiRequest<HarnessPresetSettings>('PUT', on('/api/settings/harness-presets', host), value),
  models: (host?: Host) => apiRequest<HarnessModelCatalog>('GET', on('/api/harnesses/models', host)),
  refreshModels: (host?: Host) => apiRequest<HarnessModelCatalog>('POST', on('/api/harnesses/models/refresh', host)),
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
  conversation: (processId: string, background?: AbortSignal) => apiRequest<AgentConversation>('GET', `${agent(processId)}/conversation`, undefined, background),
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
  settings: (host?: Host) => apiRequest<FigureSettings>('GET', on('/api/settings/figures', host)),
  updateSettings: (value: FigureSettings, host?: Host) => apiRequest<FigureSettings>('PUT', on('/api/settings/figures', host), value),
  templates: (host?: Host) => apiRequest<TemplateHistory>('GET', on('/api/settings/figure-templates', host)),
  stored: (sha256: string, host?: Host) => apiRequest<StoredFigure>('GET', on(`/api/figures/${id(sha256)}`, host)),
  templatePage: (input: TemplatePageQuery, host?: Host) => apiRequest<TemplatePage>('GET', on(`/api/figure-templates/page${query(input)}`, host))
};

// Settings › Remote access. A saved change applies when the server restarts.
export const accessApi = {
  remote: () => apiRequest<RemoteAccessView>('GET', '/api/access/remote'),
  updateRemote: (input: RemoteAccess) => apiRequest<RemoteAccessSaved>('POST', '/api/access/remote', input)
};

// Settings › About's updates on this server.
export const updatesApi = {
  state: (host?: Host) => apiRequest<UpdateState>('GET', on('/api/settings/updates', host)),
  updateSettings: (change: UpdateSettingsChange, host?: Host) => apiRequest<UpdateState>('PUT', on('/api/settings/updates', host), change),
  check: (host?: Host) => apiRequest<UpdateState>('POST', on('/api/updates/check', host)),
  apply: (version: string, sha256: string, host?: Host) => apiRequest<UpdateApplied>('POST', on('/api/updates/apply', host), { confirmed: true, version, sha256 })
};

// An agent's browser. Acting in it goes over the socket (lib/browser.ts).
export const browserApi = {
  state: (processId: string) => apiRequest<BrowserState>('GET', `/api/browser/${id(processId)}/state`),
  frame: (processId: string, after: number) => apiRequest<BrowserFrame>('GET', `/api/browser/${id(processId)}/frame?after=${after}`)

};

// This host's imported conversation history. A paired host's records keep
// using its tools until pairing moves to the typed API; a TypeScript-served
// page keeps the tool path for this host too.
export type HistoryImportStatus = ImportStatus & { queue?: HistoryImportQueueSnapshot };

export const historyApi = {
  importStatus: (host?: Host) => !host && typedApi()
    ? apiRequest<HistoryImportStatus>('GET', '/api/history/import-status')
    : legacy<HistoryImportStatus>('history_import_status', {}, host),
  import: (input: HistoryImport = {}, host?: Host) => !host && typedApi()
    ? apiRequest<HistoryImportEnqueued>('POST', '/api/history/import', input)
    : legacy<HistoryImportEnqueued>('history_import', input, host),
  resetImports: (input: HistoryResetImports = { reimport: true }, host?: Host) => !host && typedApi()
    ? apiRequest<HistoryImportEnqueued>('POST', '/api/history/reset-imports', input)
    : legacy<HistoryImportEnqueued>('history_reset_imports', input, host),
  list: (projectId: string, input: HistoryListQuery = {}) => typedApi()
    ? apiRequest<ConversationList>('GET', `${project(projectId)}/history${query(input)}`)
    : legacy<ConversationList>('history_list', { project_id: projectId, ...input }),
  families: (projectId: string, input: HistoryFamiliesQuery = {}) => typedApi()
    ? apiRequest<Families>('GET', `${project(projectId)}/history/families${query(input)}`)
    : legacy<Families>('history_families', { project_id: projectId, ...input }),
  search: (projectId: string, input: HistorySearchQuery) => typedApi()
    ? apiRequest<FamilySearch>('GET', `${project(projectId)}/history/search${query(input)}`)
    : legacy<FamilySearch>('history_search', { project_id: projectId, ...input }),
  conversation: (conversationId: string, input: HistoryPageQuery = {}) => typedApi()
    ? apiRequest<ConversationPage>('GET', `/api/history/conversations/${id(conversationId)}${query(input)}`)
    : legacy<ConversationPage>('history_get', { conversation_id: conversationId, ...input }),
  // Continues a conversation as a live agent, replacing an empty tab.
  resume: (input: HistoryResume) => typedApi()
    ? apiRequest<HistoryResumed>('POST', '/api/history/resume', input, undefined, LAUNCH_TIMEOUT_MS)
    : legacy<HistoryResumed>('history_resume', input),
  media: (projectId: string, input: MediaQuery = {}) => typedApi()
    ? apiRequest<MediaList>('GET', `${project(projectId)}/media${query(input)}`)
    : legacy<MediaList>('media_list', { project_id: projectId, ...input }),
  mediaData: (projectId: string, sha256: string) => typedApi()
    ? apiRequest<MediaData>('GET', `${project(projectId)}/media/${id(sha256)}`)
    : legacy<MediaData>('media_get', { project_id: projectId, sha256 })
};

export const usageApi = {
  summary: (days: number, host?: Host) => typedApi()
    ? apiRequest<UsageSummary>('GET', on(`/api/usage${query({ days })}`, host))
    : legacy<UsageSummary>('usage_summary', { days }, host),
  plans: (host?: Host) => typedApi()
    ? apiRequest<UsagePlanSettings>('GET', on('/api/settings/usage-plans', host))
    : legacy<UsagePlanSettings>('settings_usage_plans_get', {}, host),
  updatePlans: (settings: UsagePlanSettings, host?: Host) => typedApi()
    ? apiRequest<UsagePlanSettings>('PUT', on('/api/settings/usage-plans', host), settings)
    : legacy<UsagePlanSettings>('settings_usage_plans_update', settings, host)
};

export const telemetryApi = {
  settings: (host?: Host) => typedApi()
    ? apiRequest<TelemetrySettings>('GET', on('/api/settings/telemetry', host))
    : legacy<TelemetrySettings>('settings_telemetry_get', {}, host),
  update: (settings: TelemetrySettingsUpdate, host?: Host) => typedApi()
    ? apiRequest<TelemetrySettings>('PUT', on('/api/settings/telemetry', host), settings)
    : legacy<TelemetrySettings>('settings_telemetry_update', settings, host),
  record: (report: TelemetryRecord) => typedApi()
    ? apiRequest<TelemetryAccepted>('POST', '/api/telemetry/record', report)
    : legacy<TelemetryAccepted>('telemetry_record', report),
  feedback: (feedback: TelemetryFeedback, host?: Host) => typedApi()
    ? apiRequest<TelemetryAccepted>('POST', on('/api/telemetry/feedback', host), feedback)
    : legacy<TelemetryAccepted>('telemetry_feedback', feedback, host)
};
