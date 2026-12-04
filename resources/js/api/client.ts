// The typed client API. Request and response types come from Rust
// (crates/patterm-protocol, and crates/patterm-history for history records)
// through ./generated, which `mbx test -p patterm-protocol -p
// patterm-history --lib` rewrites.
import type { ApiError } from './generated/error';
import type { DirectoryListing, DirectoryQuery } from './generated/directories';
import type { ConversationList, ConversationPage, Families, FamilySearch, MediaData, MediaList } from './generated/history';
import type { HistoryFamiliesQuery, HistoryListQuery, HistoryPageQuery, HistorySearchQuery, MediaQuery } from './generated/historyQueries';
import type { CommandContext, CommandList, CommandResult, RunCommand } from './generated/palette';
import type { ClosedProcesses, CreateProcess, CreatedProcess, RenameProcess, StoppedProcess, UpdateProcess, UpdatedProcess } from './generated/processes';
import type { CreatedProject, LogoCandidates, NewProject, Project } from './generated/projects';
import type { AppearanceSettings, WorkspaceLayout } from './generated/settings';
import type { DiffFileContents, DiffScope, DiffSummary } from './generated/diffs';
import type { SearchQuery, SearchResponse } from './generated/search';
import type { PinnedStatusLabel, SaveStatusLabel, StatusLabelSettings } from './generated/statusLabels';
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
  layout: () => apiRequest<WorkspaceLayout>('GET', '/api/settings/layout')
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
  // Pins a status label, by id or name, on an agent, or clears it with null.
  setStatusLabel: (processId: string, label: string | null) => apiRequest<PinnedStatusLabel>('PUT', `/api/processes/${id(processId)}/status-label`, { label })
};

export const statusLabelsApi = {
  list: () => apiRequest<StatusLabelSettings>('GET', '/api/settings/status-labels'),
  // Adds a label, or edits the one `id` names.
  save: (input: SaveStatusLabel) => apiRequest<StatusLabelSettings>('POST', '/api/settings/status-labels', input),
  remove: (labelId: string) => apiRequest<StatusLabelSettings>('DELETE', `/api/settings/status-labels/${id(labelId)}`)
};

export const searchApi = {
  search: (input: SearchQuery) => apiRequest<SearchResponse>('GET', `/api/search${query(input)}`)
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

export const timersApi = {
  set: (input: SetTimer) => apiRequest<Timer>('POST', '/api/timers', input)
};

export const workbenchApi = {
  read: (since: WorkbenchSince = {}) => apiRequest<WorkbenchRead>('GET', `/api/workbench${query(since)}`),
  record: (input: WorkbenchRecordQuery) => apiRequest<WorkbenchRecord>('GET', `/api/workbench/record${query(input)}`)
};

export const commandsApi = {
  list: (context: CommandContext) => apiRequest<CommandList>('GET', `/api/commands${query(context)}`),
  run: (input: RunCommand) => apiRequest<CommandResult>('POST', '/api/commands/run', input)
};

// This host's imported conversation history. A paired host's records keep
// using its tools until pairing moves to the typed API.
export const historyApi = {
  list: (projectId: string, input: HistoryListQuery = {}) => apiRequest<ConversationList>('GET', `${project(projectId)}/history${query(input)}`),
  families: (projectId: string, input: HistoryFamiliesQuery = {}) => apiRequest<Families>('GET', `${project(projectId)}/history/families${query(input)}`),
  search: (projectId: string, input: HistorySearchQuery) => apiRequest<FamilySearch>('GET', `${project(projectId)}/history/search${query(input)}`),
  conversation: (conversationId: string, input: HistoryPageQuery = {}) => apiRequest<ConversationPage>('GET', `/api/history/conversations/${id(conversationId)}${query(input)}`),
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
