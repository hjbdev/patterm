<template>
  <!-- Variation A: on the history page the sidebar lists the project's past
       conversations instead of its agents, in the same rows. -->
  <div class="flex min-h-0 flex-1 flex-col">
    <!-- The header and search share the list's padding, so the arrow and
         search icon sit in the rows' icon column, the title and search text
         start with their titles, and the filter ends with their times. -->
    <div class="flex h-11 shrink-0 items-center gap-1 px-0.5">
      <button
        type="button"
        class="flex h-8 min-w-0 items-center gap-2.5 rounded-tab pl-2 pr-2.5 text-[15px] font-semibold text-foreground transition-colors hover:bg-white/[0.06] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
        title="Back to agents"
        @click="back"
      >
        <span class="flex w-4 shrink-0 justify-center"><ArrowLeft class="h-4 w-4 text-muted-foreground" aria-hidden="true" /></span>
        <span class="truncate">History</span>
      </button>
      <span class="flex-1" />
      <span v-if="history.total.value" class="text-[12px] tabular-nums text-muted-foreground" :title="`${history.total.value} conversations`">{{ history.total.value }}</span>
      <HistoryFilterMenu />
    </div>
    <div class="shrink-0 px-0.5 pb-1.5">
      <HistorySearchField v-model="history.query.value" />
    </div>
    <div class="min-h-0 flex-1 overflow-y-auto overflow-x-hidden px-0.5 pb-2 [scrollbar-width:thin]">
      <HistoryTree />
    </div>
  </div>
</template>

<script setup lang="ts">
import { ArrowLeft } from 'lucide-vue-next';
import { useRoute, useRouter } from 'vue-router';
import { computed } from 'vue';
import HistorySearchField from './HistorySearchField.vue';
import HistoryFilterMenu from './HistoryFilterMenu.vue';
import HistoryTree from './HistoryTree.vue';
import { provideHistoryFamilies } from '../../Composables/useHistoryFamilies';
import { useWorkbench } from '../../Composables/useWorkbench';
import { historyReadProjectId } from '../../lib/historyProject';

const props = defineProps<{ projectId: string }>();
const route = useRoute();
const router = useRouter();
const { projects } = useWorkbench();
const queryHost = () => (typeof route.query.host === 'string' && route.query.host.trim() ? route.query.host.trim() : null);
const readProjectId = computed(() => historyReadProjectId(projects.value, props.projectId, queryHost()));
const history = provideHistoryFamilies(() => props.projectId, () => readProjectId.value, queryHost);

function back(): void {
  void router.push({ name: 'project', params: { projectId: props.projectId } });
}
</script>
