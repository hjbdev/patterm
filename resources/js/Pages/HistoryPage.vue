<template>
  <!-- On a phone the list fills the page until a conversation is chosen; on
       a larger screen the sidebar holds the list and this shows the thread. -->
  <div v-if="phoneLayout && !conversationId" class="flex h-full min-h-0 flex-col">
    <div class="flex shrink-0 items-center gap-1 px-1 pb-1.5 pt-2">
      <HistorySearchField v-model="history.query.value" class="min-w-0 flex-1" />
      <HistoryFilterMenu />
    </div>
    <div class="min-h-0 flex-1 overflow-y-auto px-1 pb-4">
      <HistoryTree rich />
    </div>
  </div>
  <HistoryTranscriptPane v-else :project-id="activeProjectId" :media-project-id="historyProjectId" :project-path="activeProject?.project.path ?? null" :conversation-id="conversationId" :message-id="messageId" />
</template>

<script setup lang="ts">
import { computed, watch } from 'vue';
import HistorySearchField from '../Components/history/HistorySearchField.vue';
import HistoryFilterMenu from '../Components/history/HistoryFilterMenu.vue';
import HistoryTree from '../Components/history/HistoryTree.vue';
import HistoryTranscriptPane from '../Components/history/HistoryTranscriptPane.vue';
import { provideHistoryFamilies } from '../Composables/useHistoryFamilies';
import { useWorkbench } from '../Composables/useWorkbench';
import { useWorkbenchNavigation } from '../Composables/useWorkbenchNavigation';
import { phoneLayout } from '../lib/phoneLayout';

const { route, router, activeProjectId, activeProject } = useWorkbenchNavigation();
const { projects } = useWorkbench();
const queryHost = () => (typeof route.query.host === 'string' && route.query.host.trim() ? route.query.host.trim() : null);
// An explicit host maps the local project to its linked project; a local tab
// without one stays local.
const historyProjectId = computed<string | null>(() => {
  const projectId = activeProjectId.value;
  if (!projectId) return null;
  if (projectId.includes(':')) return projectId;
  const host = queryHost();
  if (!host) return projectId;
  const project = projects.value.find(({ project }) => project.id === projectId)?.project;
  return project?.remotes?.find((remote) => remote.host === host)?.projectId ?? null;
});
const history = provideHistoryFamilies(() => activeProjectId.value, () => historyProjectId.value);
const conversationId = computed(() => typeof route.query.conversation === 'string' ? route.query.conversation : null);
const messageId = computed(() => typeof route.query.message === 'string' ? route.query.message : null);

// Opening the page shows the newest conversation beside the list.
watch(() => [conversationId.value, history.families.value[0]?.thread.id] as const, ([id, newest]) => {
  if (id || !newest || phoneLayout.value || route.name !== 'history') return;
  void router.replace({ name: 'history', params: { projectId: activeProjectId.value! }, query: { conversation: newest } });
}, { immediate: true });
// A thread opened from elsewhere, such as search, shows where it sits.
watch(() => [conversationId.value, history.threads.value.size] as const, ([id]) => { if (id) history.reveal(id); }, { immediate: true });
</script>
