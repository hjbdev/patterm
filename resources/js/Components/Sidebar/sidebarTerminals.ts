import { useRoute, useRouter } from 'vue-router';
import { toast } from 'vue-sonner';
import { closeTerminalDrawer, openTerminalDrawer, spawnDrawerShell, terminalDrawer } from '../../Composables/useTerminalDrawer';
import { useWorkbench } from '../../Composables/useWorkbench';
import { allAgents } from '../../lib/allAgents';
import { useSidebar } from './sidebarContext';

// The sidebar footer's Terminals button: the project's terminal drawer, or a
// new shell in it when there's none. From a full-screen process, it goes back
// to the project with that process in the drawer.
export function useSidebarTerminals(): () => void {
  const route = useRoute();
  const router = useRouter();
  const sidebar = useSidebar();
  const { refresh } = useWorkbench();
  return () => {
    if (route.name === 'process') {
      const projectId = typeof route.params.projectId === 'string' ? route.params.projectId : sidebar.projectId.value;
      const processId = typeof route.params.processId === 'string' ? route.params.processId : undefined;
      if (projectId) {
        if (sidebar.allAgents.value && !sidebar.shownProjectIds.value.includes(projectId)) allAgents.active = false;
        void router.push({ name: 'project', params: { projectId } }).then(() => openTerminalDrawer(processId));
        return;
      }
    }
    if (terminalDrawer.open) {
      closeTerminalDrawer();
      return;
    }
    if (sidebar.processes.value.length > 0 || !sidebar.projectId.value) {
      openTerminalDrawer();
      return;
    }
    void spawnDrawerShell(sidebar.projectId.value, refresh).catch((caught) => {
      toast.error(caught instanceof Error ? caught.message : 'Could not open terminal');
    });
  };
}
