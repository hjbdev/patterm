<template>
  <div>
    <template v-if="searchActive">
      <p v-if="history.searching.value && !history.hits.value.length" class="px-2.5 py-2 text-[13.5px] text-muted-foreground">Searching…</p>
      <p v-else-if="!history.hits.value.length" class="px-2.5 py-2 text-[13.5px] text-muted-foreground">No conversations match “{{ history.query.value.trim() }}”</p>
      <div v-else class="space-y-0.5">
        <HistoryHitRow v-for="hit in history.hits.value" :key="hit.id" :hit="hit" />
      </div>
    </template>
    <template v-else>
      <p v-if="history.error.value" class="px-2.5 py-2 text-[13px] text-destructive">{{ history.error.value }}</p>
      <p v-else-if="!history.families.value.length && !history.loading.value" class="px-2.5 py-2 text-[13.5px] text-muted-foreground">No conversations yet</p>
      <div v-for="(group, index) in groups" :key="group.label">
        <div class="flex h-7 items-center gap-2 pl-2.5 pr-1.5 text-[12.5px] font-medium text-muted-foreground" :class="index > 0 && 'mt-3'">
          <span class="flex-1">{{ group.label }}</span>
          <span class="tabular-nums opacity-60">{{ group.items.length }}</span>
        </div>
        <div class="space-y-0.5">
          <HistoryNodeRow v-for="node in group.items" :key="node.thread.id" :node="node" :rich="rich" />
        </div>
      </div>
      <div ref="sentinel" class="h-8" aria-hidden="true" />
      <p v-if="history.loading.value" class="px-2.5 pb-2 text-[12.5px] text-muted-foreground">Loading…</p>
    </template>
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue';
import HistoryHitRow from './HistoryHitRow.vue';
import HistoryNodeRow from './HistoryNodeRow.vue';
import { injectHistoryFamilies } from '../../Composables/useHistoryFamilies';
import { groupByDay, threadTime } from '../../lib/historyFamilies';

// The families under day headings, as the sidebar heads its groups, reading
// further back as the end scrolls into view. A search replaces them with hits.
// `rich` gives each family a second line of detail, for the phone list.
withDefaults(defineProps<{ rich?: boolean }>(), { rich: false });
const history = injectHistoryFamilies();
const searchActive = computed(() => history.query.value.trim().length > 0);
const groups = computed(() => groupByDay(history.families.value, (node) => threadTime(node.thread)));

const sentinel = ref<HTMLElement | null>(null);
let observer: IntersectionObserver | null = null;
watch(sentinel, (element) => {
  observer?.disconnect();
  if (!element) return;
  observer = new IntersectionObserver((entries) => {
    if (entries.some((entry) => entry.isIntersecting)) void history.loadMore();
  }, { rootMargin: '400px 0px' });
  observer.observe(element);
});
// A page that doesn't fill the list leaves the sentinel in view, so it never
// intersects again; read on until it's pushed out or nothing is left.
watch(() => [history.loading.value, history.families.value.length] as const, ([loading]) => {
  if (loading || !sentinel.value || !history.hasMore.value) return;
  const box = sentinel.value.getBoundingClientRect();
  if (box.top < window.innerHeight + 400) void history.loadMore();
}, { flush: 'post' });
onBeforeUnmount(() => observer?.disconnect());
</script>
