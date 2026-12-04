// The typed client API. Request and response types come from Rust
// (crates/patterm-protocol) through ./generated, which `mbx test -p
// patterm-protocol` rewrites.
import type { AgentCloseAnswer, AgentCommand, AgentConfigure, AgentRestart, AgentRestarted, AgentConversation, AgentDelivery, AgentFormReply, AgentGoal, AgentNew, AgentNewStarted, AgentPermissionReply, AgentQuestionReply, AgentQueueUpdate, AgentRequest, AgentSend, AgentSent, AgentTask, FilesQuery, TaskOutputQuery, WorktreeFile } from './generated/agents';
import type { OlderPage } from './generated/conversation';
import type { ApiError } from './generated/error';
import type { LaunchAgent, LaunchedAgent } from './generated/agents';
import type { DirectoryListing, DirectoryQuery } from './generated/directories';
import type { CloseRequestAnswer, CloseRequestAnswered, NotificationListQuery, NotificationPage, NotificationRead, NotificationResolve, NotificationState, NotificationsUpdated } from './generated/notifications';
import type { HarnessModelCatalog, HarnessPresetSettings, OpenCodeServiceRestarted, TranscriptImage } from './generated/harnesses';
import type { CommandContext, CommandList, CommandResult, RunCommand } from './generated/palette';
import type { ClosedProcesses, CreateProcess, CreatedProcess, RenameProcess, StoppedProcess, UpdateProcess, UpdatedProcess } from './generated/processes';
import type { CreatedProject, LogoCandidates, NewProject, Project } from './generated/projects';
import type { AppearanceSettings, IdleCompaction, IdleCompactionSettings, WorkspaceLayout } from './generated/settings';
import type { DiffFileContents, DiffScope, DiffSummary } from './generated/diffs';
import type { SearchQuery, SearchResponse } from './generated/search';
import type { SessionSecrets } from './generated/secrets';
import type { PinnedStatusLabel, SaveStatusLabel, StatusLabelSettings } from './generated/statusLabels';
import type { SaveTabLayout, StoredTabLayout } from './generated/tabLayouts';
import type {
  McpCallbackPaste, McpCallbackUrl, McpImportResult, McpServerDeleted, McpServerList, McpServerView, McpSignedIn, McpSignInStart,
  McpTestResult, McpToolPermissions, SaveMcpServer, SetMcpToolPermission, StartMcpSignIn
} from './generated/mcpServers';
import type { SetTimer, Timer } from './generated/timers';
import type { AbandonedWorktree, CreateWorktree, CreatedWorktree, LinkWorktree, WorktreeList } from './generated/worktrees';
import type { WorkbenchRead, WorkbenchRecord, WorkbenchRecordQuery, WorkbenchSince } from './generated/workbench';

export class ApiRequestError extends Error {
  constructor(message: string, readonly status: number) {
    super(message);
    this.name = 'ApiRequestError';
  }
}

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
  answerCloseRequest: (processId: string, input: CloseRequestAnswer) => apiRequest<CloseRequestAnswered>('POST', `/api/processes/${id(processId)}/close-request`, input)
};

export const notificationsApi = {
  state: () => apiRequest<NotificationState>('GET', '/api/notifications/state'),
  list: (input: NotificationListQuery = {}) => apiRequest<NotificationPage>('GET', `/api/notifications${query(input)}`),
  read: (input: NotificationRead) => apiRequest<NotificationsUpdated>('POST', '/api/notifications/read', input),
  resolve: (input: NotificationResolve) => apiRequest<NotificationsUpdated>('POST', '/api/notifications/resolve', input)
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
