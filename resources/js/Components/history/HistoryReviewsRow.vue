<template>
  <!-- Codex's Guardian approval reviews fold into one line under the thread
       they judged, since each is a single verdict, not an agent of its own. -->
  <div>
    <button
      type="button"
      data-sidebar-row
      class="flex h-[34px] w-full min-w-0 items-center gap-2.5 rounded-tab pl-2 pr-1.5 text-left text-[13.5px] text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
      :class="holdsSelection && 'bg-muted/40 text-foreground'"
      :aria-expanded="isOpen"
      @click="history.toggle(key)"
    >
      <span class="flex h-4 w-4 shrink-0 items-center justify-center"><ShieldCheck class="h-3.5 w-3.5" aria-hidden="true" /></span>
      <span class="min-w-0 flex-1 truncate">{{ reviews.length }} approval {{ reviews.length === 1 ? 'review' : 'reviews' }}</span>
      <MemberCount :count="reviews.length" :open="isOpen" bare />
    </button>
    <Transition :css="false" @enter="expandIn" @leave="collapseOut">
      <div v-if="isOpen" class="sidebar-tree">
        <div v-for="review in reviews" :key="review.id">
          <button
            type="button"
            data-sidebar-row
            :aria-current="activeId === review.id ? 'page' : undefined"
            class="flex h-[30px] w-full min-w-0 items-center gap-2 rounded-tab pl-2 pr-1.5 text-left text-[13px] transition-colors hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
            :class="activeId === review.id ? 'bg-primary/10 text-foreground' : 'text-muted-foreground'"
            @click="history.select(review.id)"
          >
            <span class="min-w-0 flex-1 truncate">Approval review</span>
            <span class="text-[12px] tabular-nums text-muted-foreground/80">{{ shortTime(threadTime(review)) }}</span>
          </button>
        </div>
      </div>
    </Transition>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue';
import { useRoute } from 'vue-router';
import { ShieldCheck } from 'lucide-vue-next';
import MemberCount from '../MemberCount.vue';
import { injectHistoryFamilies } from '../../Composables/useHistoryFamilies';
import { shortTime, threadTime, type HistoryThread } from '../../lib/historyFamilies';
import { collapseOut, expandIn } from '../../lib/sidebarMotion';

const props = defineProps<{ reviews: HistoryThread[]; parentId: string }>();
const history = injectHistoryFamilies();
const route = useRoute();
const key = computed(() => `reviews:${props.parentId}`);
const isOpen = computed(() => history.open.has(key.value));
const activeId = computed(() => route.name === 'history' && typeof route.query.conversation === 'string' ? route.query.conversation : null);
const holdsSelection = computed(() => !isOpen.value && props.reviews.some((review) => review.id === activeId.value));
</script>
