import type { ProjectWorkbench } from '../types';

// The host named by a qualified record or project ID, such as `workstation`
// in `workstation:project_7`.
export function historyHostOf(id: string | null | undefined): string | null {
  if (!id) return null;
  const separator = id.indexOf(':');
  return separator > 0 ? id.slice(0, separator) : null;
}

// A history page reads a linked project on its explicit host; a directly
// qualified project is already explicit, and a local page stays local.
export function historyReadProjectId(
  projects: readonly ProjectWorkbench[],
  projectId: string | null | undefined,
  host: string | null | undefined
): string | null {
  if (!projectId) return null;
  if (projectId.includes(':')) return projectId;
  if (!host) return projectId;
  const project = projects.find(({ project }) => project.id === projectId)?.project;
  return project?.remotes?.find((remote) => remote.host === host)?.projectId ?? null;
}

// An empty tab may be replaced only by a resume that runs on its own host.
// A local conversation is on this host, so its empty local tab is replaceable;
// a paired host's conversation never replaces a tab on another host.
export function historyReplaceProcessId(
  readProjectId: string | null | undefined,
  processId: string | null | undefined
): string | null {
  return processId && historyHostOf(processId) === historyHostOf(readProjectId) ? processId : null;
}

export interface HistoryRead {
  // The project the page or palette is about, as the workbench names it.
  projectId: string;
  // The linked project the read uses, or null when an explicit host is not linked.
  readProjectId: string | null;
  // The paired host the read names, if any.
  host: string | null;
}

// The read a page or the command palette makes. A directly qualified project
// names its own host, then an explicit page host, then the current tab's
// process ID. A local page with no explicit host stays local; the links alone
// never choose a peer.
export function historyRead(
  projects: readonly ProjectWorkbench[],
  projectId: string | null | undefined,
  host: string | null | undefined,
  processId?: string | null | undefined
): HistoryRead | null {
  if (!projectId) return null;
  const explicit = host?.trim() || historyHostOf(processId);
  const resolved = historyHostOf(projectId) ?? explicit ?? null;
  return { projectId, readProjectId: historyReadProjectId(projects, projectId, resolved), host: resolved };
}
