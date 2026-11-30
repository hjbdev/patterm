<template>
  <!-- A search result: the conversation, where in its family it sits, and the
       words that matched. -->
  <button
    type="button"
    data-sidebar-row
    :aria-current="active ? 'page' : undefined"
    class="flex w-full min-w-0 items-start gap-2.5 rounded-tab pl-2 pr-1.5 py-2 text-left text-[14px] transition-colors hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
    :class="active ? 'bg-primary/10 text-foreground' : 'text-foreground/85'"
    @click="history.select(hit.id, hit.match?.messageId ?? null)"
  >
    <span class="flex h-5 w-4 shrink-0 items-center justify-center"><HistoryRing /></span>
    <span class="min-w-0 flex-1">
      <span class="flex min-w-0 items-baseline gap-2">
        <span class="min-w-0 flex-1 truncate leading-5">{{ threadTitle(hit) }}</span>
        <span class="shrink-0 text-[12px] tabular-nums text-muted-foreground/80">{{ shortTime(threadTime(hit)) }}</span>
      </span>
      <span v-if="hit.root" class="mt-0.5 flex min-w-0 items-center gap-1 text-[12.5px] leading-[18px] text-muted-foreground">
        <CornerDownRight class="h-3 w-3 shrink-0" aria-hidden="true" /><span class="truncate">in {{ hit.root.title || 'an earlier conversation' }}</span>
      </span>
      <span v-if="hit.match?.preview" class="mt-0.5 line-clamp-2 text-[12.5px] leading-[18px] text-muted-foreground">
        <template v-for="(segment, index) in matchSegments(hit.match.preview)" :key="index"><mark v-if="segment.match" class="rounded-[3px] bg-amber-400/20 px-px text-foreground">{{ segment.text }}</mark><template v-else>{{ segment.text }}</template></template>
      </span>
    </span>
  </button>
</template>

<script setup lang="ts">
import { computed } from 'vue';
import { useRoute } from 'vue-router';
import { CornerDownRight } from 'lucide-vue-next';
import HistoryRing from './HistoryRing.vue';
import { injectHistoryFamilies } from '../../Composables/useHistoryFamilies';
import { shortTime, threadTime, threadTitle, type HistorySearchHit } from '../../lib/historyFamilies';
import { matchSegments } from '../../lib/format';

const props = defineProps<{ hit: HistorySearchHit }>();
const history = injectHistoryFamilies();
const route = useRoute();
const active = computed(() => route.name === 'history' && route.query.conversation === props.hit.id);
</script>
