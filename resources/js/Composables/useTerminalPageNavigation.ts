import { computed, watch } from 'vue';
import { useWorkbenchNavigation } from './useWorkbenchNavigation';

export function useTerminalPageNavigation() {
  const navigation = useWorkbenchNavigation();
  const { route, router, activeProject } = navigation;
  const activeAgentId = computed(() => navigation.selectedAgent.value && navigation.selectedAgent.value.processStatus !== 'closed'
    ? navigation.selectedAgent.value.id : null);
  watch([() => route.fullPath, navigation.activeTerminalId, activeAgentId], ([path, terminalId, agentId], [previousPath, previousTerminalId, previousAgentId]) => {
    // Only follow an exit on the page being viewed, not an invalid saved link.
    const selectedAgentEnded = route.name === 'agent' && previousAgentId && !agentId;
    const selectedTerminalEnded = previousTerminalId && !terminalId;
    if (path === previousPath && (selectedAgentEnded || selectedTerminalEnded) && activeProject.value
      && (route.name === 'agent' || route.name === 'process')) {
      void router.replace({ name: 'project', params: { projectId: activeProject.value.project.id } });
    }
  });
  return navigation;
}
