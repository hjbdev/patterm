import { computed, ref } from 'vue';
import { useNow } from '@vueuse/core';
import { useRoute, useRouter } from 'vue-router';
import { useBots } from '../../Composables/useBots';
import { useWorkbench } from '../../Composables/useWorkbench';
import { focusArrivalInput } from '../../lib/arrivalFocus';
import { listedProjects } from '../../lib/allAgents';
import { projectOverviews } from '../../lib/projectOverview';
import { projectSnoozed } from '../../lib/projectSnooze';
import { sidebarLayout } from './sidebarLayout';
import { setSidebarMode } from './sidebarMode';

// The project switcher's projects: busiest and most recent first, snoozed
// ones last, narrowed by the filter. Opening one shows its home in the
// sidebar and, when it's another project, its composer beside it.
export function useSidebarProjects() {
  const route = useRoute();
  const router = useRouter();
  const { projects } = useWorkbench();
  const { uncounted } = useBots();
  const now = useNow({ interval: 60_000 });
  const query = ref('');

  const all = computed(() => {
    const overviews = projectOverviews(listedProjects(projects.value), uncounted.value.sessions);
    return [...overviews.filter((overview) => !projectSnoozed(overview.project)), ...overviews.filter((overview) => projectSnoozed(overview.project))];
  });
  const overviews = computed(() => {
    const words = query.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (!words.length) return all.value;
    return all.value.filter(({ project }) => words.every((word) => `${project.name} ${project.path} ${project.host ?? ''}`.toLowerCase().includes(word)));
  });
  const currentId = computed(() => typeof route.params.projectId === 'string' ? route.params.projectId : null);

  function open(projectId: string): void {
    setSidebarMode('projects');
    if (projectId !== currentId.value) {
      sidebarLayout.drawerOpen = false;
      void router.push({ name: 'project', params: { projectId } });
    }
  }

  function newConversation(projectId: string): void {
    setSidebarMode('projects');
    sidebarLayout.drawerOpen = false;
    if ((route.name === 'project' || route.name === 'newConversation') && currentId.value === projectId) {
      focusArrivalInput();
      return;
    }
    void router.push({ name: 'project', params: { projectId } });
  }

  return { all, overviews, query, now: computed(() => now.value.getTime()), currentId, open, newConversation };
}
