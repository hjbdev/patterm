export interface ProjectLocation {
  name: string;
  fullPath: string;
  sessionId?: string | undefined;
  processId?: string | undefined;
}

interface RouteLike {
  name?: unknown;
  fullPath: string;
  params: Record<string, unknown>;
}

const lastLocations = new Map<string, ProjectLocation>();

export function rememberProjectLocation(route: RouteLike): void {
  if (route.name === 'launch') return;
  const { projectId, sessionId, processId } = route.params;
  if (typeof projectId !== 'string' || typeof route.name !== 'string') return;
  lastLocations.set(projectId, {
    name: route.name,
    fullPath: route.fullPath,
    sessionId: typeof sessionId === 'string' ? sessionId : undefined,
    processId: typeof processId === 'string' ? processId : undefined
  });
}

export function lastProjectLocation(projectId: string): ProjectLocation | undefined {
  return lastLocations.get(projectId);
}
