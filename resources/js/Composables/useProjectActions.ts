import { reactive } from 'vue';
import type { ProjectSummary } from '../types';

// The project dialogs every project menu opens: the sidebar's right-click
// menu, its ⋯ button, and the projects page's. One set, mounted once in the
// workbench layout, so a menu can close before its dialog opens.
export const projectActions = reactive<{
  rename: ProjectSummary | null;
  remove: { project: ProjectSummary; liveAgents: number } | null;
  logoProjectId: string | null;
}>({ rename: null, remove: null, logoProjectId: null });

export function openProjectRename(project: ProjectSummary): void {
  projectActions.rename = project;
}

export function openProjectRemove(project: ProjectSummary, liveAgents = 0): void {
  projectActions.remove = { project, liveAgents };
}

export function openProjectLogo(project: ProjectSummary): void {
  projectActions.logoProjectId = project.id;
}
