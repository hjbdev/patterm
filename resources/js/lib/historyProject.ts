import type { ProjectWorkbench } from '../types';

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
