import { onScopeDispose, ref, watch } from 'vue';
import { useWorkbench } from '../Composables/useWorkbench';
import { latestQueryData, queryClient } from './serverQuery';

import { contextApi, typedApi } from '../api/client';
import type { Page, Reference, Scratchpad, SessionContext, SessionWorktree, Todo } from '../api/generated/context';

export type { Page, Reference, Scratchpad, SessionContext, SessionWorktree, Todo };

// The operations the server's context route runs.
const CONTEXT_OPERATIONS = new Set([
  'todo_create', 'todo_list', 'todo_get', 'todo_update', 'todo_delete', 'todo_assign', 'todo_unassign',
  'todo_dependency_add', 'todo_dependency_remove', 'todo_lease_acquire', 'todo_lease_renew', 'todo_lease_release', 'todo_lease_revoke',
  'scratchpad_create', 'scratchpad_list', 'scratchpad_get', 'scratchpad_update', 'scratchpad_append', 'scratchpad_delete',
  'scratchpad_attach', 'scratchpad_detach',
  'reference_attach', 'reference_list', 'reference_update', 'reference_detach',
  'worktree_attach', 'worktree_detach', 'session_context', 'store_decision', 'list_decisions'
]);

// A context operation in a project. Paired-host projects keep generic tool
// calls only on legacy backends without typed API routing.
export function contextCall<T>(name: string, projectId: string, args: Record<string, unknown> = {}): Promise<T> {
  if (CONTEXT_OPERATIONS.has(name) && (!projectId.includes(':') || typedApi())) return contextApi.run<T>(projectId, name, args);
  return window.patterm.call(name, { project_id: projectId, ...args }) as Promise<T>;
}

// Announcements of context changes, and reconnects, after which one may have
// been missed, for projects whose revision is unknown: one the workbench
// doesn't list yet, or one on an older paired host.
const contextSignal = ref(0);
let signalling = false;

// What a project's context reads depend on: the server instance and the
// context revisions of the project and of the paired hosts linked to it. A
// paired host's project linked to a local one is found among its remotes.
// Null until the workbench first loads.
export function projectContextVersion(projectId: string): string | null {
  const { projects, epoch } = useWorkbench();
  if (!epoch.value) return null;
  const project = projects.value.find((item) => item.project.id === projectId)?.project;
  const remote = project ? undefined : projects.value.flatMap((item) => item.project.remotes ?? []).find((item) => item.projectId === projectId);
  const revisions = project ? [project.contextRevision, ...(project.remotes ?? []).map((item) => item.contextRevision)] : [remote?.contextRevision];
  if (!revisions.some((revision) => revision === undefined)) return `${epoch.value}:${revisions.join(',')}`;
  if (!signalling) {
    signalling = true;
    window.patterm.onDataChanged((topics) => { if (topics.includes('context')) contextSignal.value += 1; });
    let state = window.patterm.connectionState?.() ?? 'connected';
    let wasConnected = state === 'connected';
    window.patterm.onConnectionChanged?.((next) => {
      if (next === 'connected' && state !== 'connected' && wasConnected) contextSignal.value += 1;
      if (next === 'connected') wasConnected = true;
      state = next;
    });
  }
  return `${epoch.value}:${revisions.join(',')}:${contextSignal.value}`;
}

// A context read, cached until the project's context changes.
export function contextRead<T>(name: string, projectId: string, args: Record<string, unknown> = {}): Promise<T> {
  return queryClient.fetchQuery({
    queryKey: [name, projectId, args, projectContextVersion(projectId)],
    queryFn: () => contextCall<T>(name, projectId, args)
  });
}

// The last result of a context read, perhaps from before the latest change,
// to show while `contextRead` brings it up to date.
export function lastContextRead<T>(name: string, projectId: string, args: Record<string, unknown> = {}): T | undefined {
  return latestQueryData<T>([name, projectId, args]);
}

// Calls `refresh` when the project's context changes. The change arrives with
// the workbench, which catches up after a reconnect.
export function useContextVersion(projectId: () => string, refresh: () => void) {
  watch(() => projectContextVersion(projectId()), () => refresh());
}

const CONTEXT_CLOCK_MS = 15_000;
const contextClockNow = ref(Date.now());
let contextClockUsers = 0;
let contextClockTimer: ReturnType<typeof setInterval> | null = null;

export function useContextClock() {
  if (contextClockUsers === 0) {
    contextClockNow.value = Date.now();
    contextClockTimer = setInterval(() => { contextClockNow.value = Date.now(); }, CONTEXT_CLOCK_MS);
  }
  contextClockUsers += 1;
  onScopeDispose(() => {
    contextClockUsers = Math.max(0, contextClockUsers - 1);
    if (contextClockUsers === 0 && contextClockTimer !== null) {
      clearInterval(contextClockTimer);
      contextClockTimer = null;
    }
  });
  return contextClockNow;
}
