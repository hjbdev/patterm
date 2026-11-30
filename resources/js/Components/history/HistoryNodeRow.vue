<template>
  <div>
    <div class="group/row relative">
      <button
        type="button"
        data-sidebar-row
        :data-history-id="thread.id"
        :aria-current="active ? 'page' : undefined"
        :aria-expanded="count ? isOpen : undefined"
        :title="title"
        :class="cn(
          'relative flex w-full min-w-0 select-none gap-2.5 rounded-tab pl-2 pr-2 text-left text-[14px] transition-[color,background-color] hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring',
          rich ? 'items-start py-2' : level ? 'h-[34px] items-center' : 'items-center py-[7px]',
          active ? 'bg-primary/10 text-foreground' : holdsSelection ? 'bg-muted/40 text-foreground' : 'text-foreground/85'
        )"
        @click="select"
      >
        <span class="flex h-5 w-4 shrink-0 items-center justify-center"><HistoryRing :count="agents" /></span>
        <span class="min-w-0 flex-1">
          <span class="block truncate leading-5" :style="{ paddingRight: `${reserve - 8}px` }">{{ title }}</span>
          <span v-if="rich" class="mt-0.5 flex min-w-0 items-center gap-1.5 text-[12.5px] leading-[18px] text-muted-foreground">
            <span class="truncate">{{ meta }}</span>
          </span>
        </span>
      </button>
      <!-- Over the first line: the chevron that folds the family, whose count
           is in the ring, then the time, which hover swaps for Resume. -->
      <span class="absolute right-1.5 flex h-5 items-center gap-0.5" :class="rich ? 'top-2' : 'top-[7px]'">
        <button
          v-if="count"
          type="button"
          tabindex="-1"
          class="flex h-5 items-center rounded px-1 text-muted-foreground transition-colors hover:bg-white/10 hover:text-foreground"
          :aria-label="`${isOpen ? 'Hide' : 'Show'} ${countLabel}`"
          :title="countLabel"
          @click.stop="history.toggle(thread.id)"
        >
          <MemberCount :count="count" :open="isOpen" bare />
        </button>
        <span class="relative flex h-5 min-w-[38px] items-center justify-end">
          <span class="text-[12px] tabular-nums text-muted-foreground/80 transition-opacity" :class="!level && 'group-hover/row:opacity-0'">{{ time }}</span>
          <button
            v-if="!level"
            type="button"
            tabindex="-1"
            class="pointer-events-none absolute inset-y-0 right-0 flex w-6 items-center justify-center rounded text-muted-foreground opacity-0 transition-[opacity,color,background-color] hover:bg-white/10 hover:text-foreground group-hover/row:pointer-events-auto group-hover/row:opacity-100 disabled:opacity-50"
            :disabled="Boolean(history.resuming.value)"
            :title="`Resume in a new ${harnessLabel(thread.provider)} agent`"
            :aria-label="`Resume ${title}`"
            @click.stop="history.resume(thread)"
          >
            <Play class="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </span>
      </span>
    </div>
    <Transition :css="false" @enter="expandIn" @leave="collapseOut">
      <div v-if="count && isOpen" :class="level < MAX_INDENT_DEPTH ? 'sidebar-tree' : ''">
        <HistoryNodeRow v-for="child in shownChildren" :key="child.thread.id" :node="child" :depth="level + 1" />
        <button
          v-if="hiddenCount"
          type="button"
          data-sidebar-row
          class="flex h-[30px] w-full min-w-0 items-center gap-2.5 rounded-tab pl-2 pr-2 text-left text-[13px] text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
          @click="history.toggle(moreKey, true)"
        >
          <span class="flex h-4 w-4 shrink-0 items-center justify-center"><Ellipsis class="h-3.5 w-3.5" aria-hidden="true" /></span>
          <span class="min-w-0 flex-1 truncate">Show {{ hiddenCount }} more</span>
        </button>
        <HistoryReviewsRow v-if="node.reviews.length" :reviews="node.reviews" :parent-id="thread.id" />
      </div>
    </Transition>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue';
import { useRoute } from 'vue-router';
import { Ellipsis, Play } from 'lucide-vue-next';
import { cn } from '@/lib/utils';
import MemberCount from '../MemberCount.vue';
import HistoryReviewsRow from './HistoryReviewsRow.vue';
import HistoryRing from './HistoryRing.vue';
import { injectHistoryFamilies } from '../../Composables/useHistoryFamilies';
import { shortTime, subagentCount, threadDuration, threadTime, threadTitle, type HistoryNode } from '../../lib/historyFamilies';
import { harnessLabel } from '../../lib/harnesses';
import { collapseOut, expandIn } from '../../lib/sidebarMotion';
import { MAX_INDENT_DEPTH } from '../../lib/sidebarTree';

defineOptions({ name: 'HistoryNodeRow' });

// A family this big shows its first few subagents and a row for the rest.
const FAMILY_CAP = 5;

// One conversation in the history list, styled like the agent rows in the
// sidebar: a family's root at depth 0, its subagents nested below. `rich`
// gives the root a second line of detail.
const props = withDefaults(defineProps<{ node: HistoryNode; depth?: number | undefined; rich?: boolean | undefined }>(), { depth: 0, rich: false });

const history = injectHistoryFamilies();
const route = useRoute();
const level = computed(() => props.depth ?? 0);
const thread = computed(() => props.node.thread);
const title = computed(() => threadTitle(thread.value));
const time = computed(() => shortTime(threadTime(thread.value)));
const agents = computed(() => subagentCount(props.node));
const count = computed(() => agents.value + (props.node.reviews.length ? 1 : 0));
const countLabel = computed(() => [
  agents.value ? `${agents.value} ${agents.value === 1 ? 'subagent' : 'subagents'}` : '',
  props.node.reviews.length ? `${props.node.reviews.length} approval ${props.node.reviews.length === 1 ? 'review' : 'reviews'}` : ''
].filter(Boolean).join(', '));
const isOpen = computed(() => history.open.has(thread.value.id));
const activeId = computed(() => typeof route.query.conversation === 'string' ? route.query.conversation : null);
const active = computed(() => route.name === 'history' && activeId.value === thread.value.id);
// A folded family holding the selection is marked, so you can see where you are.
const holdsSelection = computed(() => !isOpen.value && route.name === 'history' && Boolean(activeId.value) && contains(props.node, activeId.value!));
const meta = computed(() => [
  harnessLabel(thread.value.provider),
  agents.value ? `${agents.value} ${agents.value === 1 ? 'subagent' : 'subagents'}` : '',
  threadDuration(thread.value),
  thread.value.messageCount ? `${thread.value.messageCount} messages` : ''
].filter(Boolean).join(' · '));
// The rest show once asked, or when one of them is selected.
const moreKey = computed(() => `more:${thread.value.id}`);
const shownChildren = computed(() => {
  const children = props.node.children;
  if (children.length <= FAMILY_CAP + 1 || history.open.has(moreKey.value)) return children;
  const id = activeId.value;
  const rest = children.slice(FAMILY_CAP);
  return id && route.name === 'history' && rest.some((child) => child.thread.id === id || contains(child, id)) ? children : children.slice(0, FAMILY_CAP);
});
const hiddenCount = computed(() => props.node.children.length - shownChildren.value.length);
// The first line keeps clear of the controls laid over it.
const reserve = computed(() => 18 + Math.max(38, Math.ceil(time.value.length * 6.6)) + (count.value ? 17 : 0));

function contains(node: HistoryNode, id: string): boolean {
  return node.children.some((child) => child.thread.id === id || contains(child, id)) || node.reviews.some((review) => review.id === id);
}

function select(): void {
  const wasActive = active.value;
  history.select(thread.value.id);
  if (!count.value) return;
  if (!isOpen.value) history.toggle(thread.value.id, true);
  else if (wasActive) history.toggle(thread.value.id, false);
}
</script>
