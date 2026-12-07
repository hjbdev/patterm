<template>
  <ProjectResourcesView v-if="activeProject" :key="activeProject.project.id" :project="activeProject" @select-terminal="openWorktreeTerminal" />
</template>

<script setup lang="ts">
import ProjectResourcesView from '../Components/ProjectResourcesView.vue';
import { openTerminalDrawer } from '../Composables/useTerminalDrawer';
import { useWorkbench } from '../Composables/useWorkbench';
import { useWorkbenchNavigation } from '../Composables/useWorkbenchNavigation';
import { phoneLayout } from '../lib/phoneLayout';

const { refresh } = useWorkbench();
const { activeProject, selectTerminal } = useWorkbenchNavigation();

async function openWorktreeTerminal(terminalId: string): Promise<void> {
  const projectId = activeProject.value?.project.id;
  if (!projectId) return;
  if (phoneLayout.value) {
    await selectTerminal(projectId, terminalId);
    return;
  }
  let process = activeProject.value?.processes.find((item) => item.ptyProcessId === terminalId && item.status === 'running');
  if (!process) {
    await refresh();
    process = activeProject.value?.processes.find((item) => item.ptyProcessId === terminalId && item.status === 'running');
  }
  if (process) {
    openTerminalDrawer(process.id);
    return;
  }
  await selectTerminal(projectId, terminalId);
}
</script>
