<template>
  <MessageScrollerProvider ref="scrollerRef" auto-scroll default-scroll-position="end">
    <MessageScroller>
      <!-- Overlays the top of the transcript and only shows once the reader
           reaches the start, where there is nothing left above to scroll to. -->
      <div
        v-if="showHeader"
        class="pointer-events-none absolute inset-x-0 top-0 z-10 flex flex-col items-center gap-1 bg-gradient-to-b from-background from-40% to-transparent px-4 pb-6 pt-1 text-center text-xs text-muted-foreground transition-[opacity,visibility] duration-200 group-data-[scrollable~=start]/message-scroller:invisible group-data-[scrollable~=start]/message-scroller:opacity-0"
      >
        <button v-if="hasOlder" type="button" class="pointer-events-auto rounded-md px-3 py-1.5 text-foreground hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/50" :disabled="loadingOlder" @click="emit('load-older')">
          {{ loadingOlder ? 'Loading earlier messages…' : 'Load earlier messages' }}
        </button>
        <p v-else-if="truncated">Showing the most recent messages.</p>
        <p v-if="historyError" role="alert" class="text-destructive">{{ historyError }}</p>
        <p v-if="historyUnavailable" role="status">This agent version cannot load earlier messages. New messages appear here live.</p>
      </div>
      <MessageScrollerViewport ref="viewportRef" class="conversation-transcript-viewport [container-type:inline-size] overflow-x-hidden">
        <MessageScrollerContent class="mx-auto w-full max-w-[var(--patterm-conversation-max-width,50rem)] px-4">
          <div ref="sizerRef" class="relative w-full">
            <div
            v-for="item in renderedRows"
            :key="String(item.virtualItem.key)"
            v-measure-row="item.virtualItem.index"
            :data-index="item.virtualItem.index"
            :data-row-id="item.row.id"
            :id="`conversation-message-${item.row.id}`"
            class="group/row absolute left-0 top-0 w-full"
            :class="[activeMessageId === item.row.id ? 'rounded-lg bg-primary/10' : '', item.hasFooter ? 'pb-[calc(var(--patterm-conversation-font-size,0.875rem)*0.85)]' : 'pb-[calc(var(--patterm-conversation-font-size,0.875rem)*1.45)]']"
            :style="{ transform: `translateY(${item.virtualItem.start}px)` }"
            :data-tapped="tappedRowId === item.row.id || undefined"
            @click="tapRow(item.row.id, $event)"
            >
              <MessageScrollerItem
            :message-id="item.row.id"
            :class="rowFresh(item.row) ? ENTER_CLASS : ''"
          >
            <Message :align="item.row.kind === 'message' && item.row.message.role === 'user' && !item.row.origin ? 'end' : 'start'">
              <MessageContent>
                <ConversationAgentMessage v-if="item.row.kind === 'message' && item.row.origin" :message="item.row.message" :origin="item.row.origin" :open="item.open" @toggle="toggleRow(item.row.id)" />
                <template v-else-if="item.row.kind === 'message' && item.row.message.role === 'user'">
                  <div class="flex w-full flex-col items-end gap-2" :data-delivery="item.row.message.delivery?.state">
                    <div class="flex w-full flex-col items-end gap-2 transition-opacity duration-200 motion-reduce:transition-none" :class="item.row.message.delivery?.state === 'sending' || item.row.message.delivery?.state === 'queued' || item.row.message.delivery?.state === 'uncertain' || item.row.message.delivery?.state === 'undelivered' ? 'opacity-50' : ''">
                    <div v-if="item.attachments.length" class="flex max-w-[min(82%,64ch)] flex-wrap justify-end gap-2">
                      <template v-for="(attachment, index) in item.attachments" :key="`${item.row.id}:attachment:${index}`">
                      <TranscriptImage v-if="attachment.image && attachment.sha256" :image="{ sha256: attachment.sha256, name: attachment.name }" :project-id="item.row.message.archived ? (projectId || undefined) : undefined" :gallery="item.attachmentImages" :max-height="200" :max-width="320" />
                      <div
                        v-else
                        class="flex max-w-56 items-center gap-2 rounded-md border border-border/60 bg-muted/30 px-2 py-1 text-xs"
                      >
                        <img v-if="attachment.image && attachment.url" :src="attachment.url" :alt="attachment.name" class="h-9 w-11 shrink-0 rounded object-cover">
                        <FileText v-else class="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />
                        <div class="min-w-0">
                          <p class="truncate">{{ attachment.name }}</p>
                          <p v-if="attachment.detail" class="truncate text-[10px] text-muted-foreground">{{ attachment.detail }}</p>
                        </div>
                      </div>
                      </template>
                    </div>
                    <Bubble v-if="item.row.message.text || item.row.message.approval || item.row.message.redactionCount" variant="muted" align="end" class="max-w-[min(82%,64ch)]">
                      <BubbleContent class="px-[0.95em] py-[0.65em] text-[length:var(--patterm-conversation-font-size,0.875rem)]">
                        <p v-if="item.row.message.redactionCount" class="text-xs text-muted-foreground">{{ item.row.message.redactionCount }} redacted</p>
                        <ApprovalDetails v-if="item.row.message.approval" :details="item.row.message.approval" />
                        <!-- Process IDs, such as agent mentions, show as chips. -->
                        <p v-else class="whitespace-pre-wrap break-words"><MentionPart v-for="(part, index) in splitProcessMentions(item.row.message.text)" :key="index" :part="part" /></p>
                      </BubbleContent>
                    </Bubble>
                    <div v-if="item.row.message.fileReferences?.length" class="flex max-w-[min(82%,64ch)] flex-wrap justify-end gap-1">
                      <span v-for="file in item.row.message.fileReferences" :key="file" class="max-w-full truncate rounded-md border border-border/70 bg-background/60 px-2 py-1 font-mono text-[11px] text-muted-foreground">{{ file }}</span>
                    </div>
                    </div>
                    <div v-if="item.row.message.delivery?.state === 'queued'" class="flex max-w-[min(82%,64ch)] items-center justify-end gap-2 text-xs text-muted-foreground">
                      <span role="status" :title="item.row.message.delivery.steering ? 'Joins the running turn at its next step.' : 'Sent when the running turn ends.'">{{ item.row.message.delivery.steering ? 'Steering' : 'Queued' }}</span>
                      <button type="button" class="rounded-sm font-medium underline underline-offset-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50" title="Take it back to the composer to edit" :disabled="!canCancel" @click="emit('edit-message', item.row.message.delivery.messageId)">Edit</button>
                    </div>
                    <div v-else-if="item.row.message.delivery?.state === 'undelivered'" class="flex max-w-[min(82%,64ch)] flex-wrap items-center justify-end gap-x-2 gap-y-1 text-xs text-destructive">
                      <span role="status" class="inline-flex items-center gap-1.5" title="The agent accepted this message, but it left the queue without reaching the agent.">
                        <AlertTriangle class="h-3 w-3" aria-hidden="true" />
                        Not delivered
                      </span>
                      <span v-if="item.row.message.delivery.error" class="break-words">{{ item.row.message.delivery.error }}</span>
                      <button type="button" class="rounded-sm font-medium underline underline-offset-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50" :disabled="!canRetry" @click="emit('resend-message', item.row.message.delivery.messageId)">Send again</button>
                      <button type="button" class="rounded-sm font-medium underline underline-offset-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50" :disabled="!canCancel" @click="emit('cancel-message', item.row.message.delivery.messageId)">Dismiss</button>
                    </div>
                    <div v-else-if="item.row.message.delivery && item.row.message.delivery.state !== 'accepted'" class="flex max-w-[min(82%,64ch)] flex-wrap items-center justify-end gap-x-2 gap-y-1 text-xs" :class="item.row.message.delivery.state === 'failed' ? 'text-destructive' : 'text-muted-foreground'">
                      <span role="status" class="inline-flex items-center gap-1.5">
                        <Loader2 v-if="item.row.message.delivery.state === 'sending'" class="h-3 w-3 animate-spin motion-reduce:animate-none" aria-hidden="true" />
                        <AlertTriangle v-else class="h-3 w-3" aria-hidden="true" />
                        {{ item.row.message.delivery.state === 'sending' ? 'Sending…' : item.row.message.delivery.state === 'uncertain' ? 'Delivery uncertain' : 'Not sent' }}
                      </span>
                      <template v-if="item.row.message.delivery.state === 'failed'">
                        <span class="break-words">{{ item.row.message.delivery.error }}</span>
                        <button type="button" class="rounded-sm font-medium underline underline-offset-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50" :disabled="!canRetry" @click="emit('retry-message', item.row.message.delivery.messageId)">Retry</button>
                      </template>
                    </div>
                    <ConversationMessageFooter v-if="item.hasFooter" :text="item.row.message.text" :created-at="item.row.message.createdAt" align="end" class="-mt-1 max-w-[min(82%,64ch)]" />
                  </div>
                </template>
                <div v-else-if="item.row.kind === 'tools'" class="transcript-tool-text w-full min-w-0" data-component="transcript-tool-group">
                  <button
                    type="button"
                    class="group/tools flex max-w-full min-w-0 items-center gap-1 rounded-md py-1 pr-2 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
                    :class="item.open ? '' : 'transcript-quiet'"
                    :aria-expanded="item.open"
                    @click="toggleRow(item.row.id)"
                  >
                    <template v-if="item.groupSummary?.count">
                      <span class="shrink-0 text-muted-foreground"><ShimmerText v-if="item.groupRunning" text="Using" /><template v-else>Used</template></span>
                      <span class="min-w-0 truncate font-[440] text-foreground" :title="item.groupSummary.label"><template v-for="(tool, index) in item.groupSummary.tools" :key="tool.title">{{ index ? ', ' : '' }}<template v-if="tool.count > 1"><OdometerNumber :value="tool.count" />{{ ' ' }}</template>{{ tool.base }}<span v-if="tool.names" class="transcript-tool-names">{{ ' ' }}{{ tool.names }}</span></template></span>
                      <span v-if="item.groupSummary.failed" class="shrink-0 text-destructive">· <OdometerNumber :value="item.groupSummary.failed" /> failed</span>
                    </template>
                    <template v-else>
                      <span class="shrink-0 font-[440] text-foreground"><ShimmerText v-if="item.groupRunning" text="Thinking" /><template v-else>Thought</template></span>
                      <span v-if="!item.groupRunning && item.groupThoughtTime" class="shrink-0 text-muted-foreground">{{ item.groupThoughtTime }}</span>
                    </template>
                    <ChevronDown
                      class="size-[1.1em] shrink-0 text-muted-foreground transition-transform duration-150 motion-reduce:transition-none"
                      :class="item.open ? 'rotate-180' : ''"
                      aria-hidden="true"
                    />
                  </button>
                  <div v-if="!item.open && item.groupImages.length" class="conversation-breakout-images mt-1 flex flex-wrap gap-2">
                    <TranscriptImage v-for="image in item.groupImages" :key="image.sha256" :image="image" :project-id="item.row.messages.some((message) => message.archived) ? (projectId || undefined) : undefined" :gallery="item.groupImages" breakout />
                  </div>
                  <!-- Calls sit indented by the same amount on both sides. -->
                  <ToolCollapse :open="item.open">
                    <div class="mt-0.5 px-[1.375rem] pb-1">
                      <template v-for="message in item.row.messages" :key="message.id">
                        <ConversationThoughtRow v-if="message.kind === 'reasoning'" :message="message" :process-id="processId" :duration-ms="thoughtDurations.get(message.id)" :thinking="isThinking(message)" :active="activeMessageId === message.id" :class="freshIds.has(message.id) ? ENTER_CLASS : ''" />
                        <ConversationToolRow v-else :message="message" :process-id="processId" :project-id="projectId" :active="activeMessageId === message.id" :class="freshIds.has(message.id) ? ENTER_CLASS : ''" />
                      </template>
                    </div>
                  </ToolCollapse>
                </div>
                <NotifyUserCard v-else-if="item.row.message.kind === 'tool' && isNotifyUserTool(item.row.message.tool)" :message="item.row.message" />
                <ConversationToolRow v-else-if="item.row.message.kind === 'tool'" :message="item.row.message" :process-id="processId" :project-id="projectId" :active="activeMessageId === item.row.message.id" breakout />
                <div
                  v-else-if="item.row.message.kind === 'notice'"
                  class="flex w-full min-w-0 items-start gap-1.5 py-0.5 text-xs"
                  :class="item.row.message.level === 'error' ? 'text-destructive' : item.row.message.level === 'warning' ? 'text-warning' : 'text-muted-foreground'"
                  :role="item.row.message.level === 'error' ? 'alert' : 'status'"
                  data-component="transcript-notice"
                  :data-level="item.row.message.level ?? 'info'"
                >
                  <AlertTriangle v-if="item.row.message.level === 'error' || item.row.message.level === 'warning'" class="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <Target v-else-if="item.row.message.title === 'goal'" class="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <Info v-else class="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <p class="min-w-0 whitespace-pre-wrap break-words">{{ item.row.message.text }}</p>
                </div>
                <ConversationThoughtRow v-else-if="item.row.message.kind === 'reasoning'" :message="item.row.message" :process-id="processId" :duration-ms="thoughtDurations.get(item.row.message.id)" :thinking="isThinking(item.row.message)" :active="activeMessageId === item.row.message.id" />
                <Bubble v-else variant="ghost" align="start" class="w-full max-w-full">
                  <BubbleContent class="w-full overflow-visible">
                    <p v-if="item.row.message.redactionCount" class="mb-2 text-xs text-muted-foreground">{{ item.row.message.redactionCount }} redacted</p>
                    <ApprovalDetails v-if="item.row.message.approval" :details="item.row.message.approval" />
                    <Markdown v-else :source="item.row.message.text" :reveal-appends="Boolean(live)" breakout>
                      <template #mention="{ part }"><MentionPart :part="part" /></template>
                    </Markdown>
                    <div v-if="item.row.message.fileReferences?.length" class="mt-2 flex flex-wrap gap-1">
                      <span v-for="file in item.row.message.fileReferences" :key="file" class="max-w-full truncate rounded-md border border-border/70 bg-background/60 px-2 py-1 font-mono text-[11px] text-muted-foreground">{{ file }}</span>
                    </div>
                  </BubbleContent>
                  <ConversationMessageFooter v-if="item.hasFooter" :text="item.row.message.text" :created-at="item.row.message.createdAt" :duration-ms="turnDurations.get(item.row.message.id)" />
                </Bubble>
              </MessageContent>
            </Message>
              </MessageScrollerItem>
            </div>
          </div>
        </MessageScrollerContent>
      </MessageScrollerViewport>
      <!-- Once the reader scrolls up, the transcript fades out above the
           composer rather than stopping at a hard edge. -->
      <div class="pointer-events-none invisible absolute inset-x-0 bottom-0 h-8 bg-gradient-to-t from-background to-transparent opacity-0 transition-[opacity,visibility] duration-200 group-data-[scrollable~=end]/message-scroller:visible group-data-[scrollable~=end]/message-scroller:opacity-100" aria-hidden="true" />
      <MessageScrollerButton direction="end" />
    </MessageScroller>
  </MessageScrollerProvider>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, provide, ref, watch, type Directive } from 'vue';
import { elementScroll, measureElement, observeElementOffset, useVirtualizer, type VirtualItem, type Virtualizer } from '@tanstack/vue-virtual';
import { AlertTriangle, ChevronDown, FileText, Info, Loader2, Target } from 'lucide-vue-next';
import { Bubble, BubbleContent } from './ui/bubble';
import { Message, MessageContent } from './ui/message';
import {
  MessageScroller,
  MessageScrollerButton,
  MessageScrollerContent,
  MessageScrollerItem,
  MessageScrollerProvider,
  MessageScrollerViewport
} from './ui/message-scroller';
import ConversationToolRow from './ConversationToolRow.vue';
import NotifyUserCard from './NotifyUserCard.vue';
import ToolCollapse from './ToolCollapse.vue';
import { figureAnsweredKey, figuresKey, type TranscriptFigureEntry } from '../lib/htmlFigure';
import ConversationThoughtRow from './ConversationThoughtRow.vue';
import ConversationMessageFooter from './ConversationMessageFooter.vue';
import ShimmerText from './ShimmerText.vue';
import TranscriptImage from './TranscriptImage.vue';
import ApprovalDetails from './ConversationApprovalDetails.vue';
import Markdown from './Markdown.vue';
import OdometerNumber from './OdometerNumber.vue';
import MentionPart from './MentionPart.vue';
import ConversationAgentMessage from './ConversationAgentMessage.vue';
import { splitProcessMentions } from '../lib/agentMentions';
import { touchScreen } from '../lib/touch';
import {
  groupTranscriptMessages,
  isNotifyUserTool,
  isSavedFigure,
  executeFigures,
  figureId,
  figureAnswers,
  normaliseTranscriptAttachments,
  transcriptRowIndexForMessage,
  transcriptMessageKey,
  toggleTranscriptRow,
  transcriptRowOpen,
  elapsedLabel,
  transcriptThoughtDurations,
  transcriptToolGroupSummary,
  transcriptTurnDurations,
  type TranscriptImage as TranscriptImageData,
  type TranscriptMessage,
  type TranscriptRow
} from '../lib/integratedConversation';

const props = withDefaults(defineProps<{ messages: TranscriptMessage[]; provider?: string | null; truncated?: boolean; historyUnavailable?: boolean; hasOlder?: boolean; loadingOlder?: boolean; historyError?: string; processId: string; projectId?: string | null | undefined; live?: boolean; working?: boolean; autoLoadOlder?: boolean; activeMessageId?: string | null; settling?: boolean; canRetry?: boolean; canCancel?: boolean }>(), { truncated: false, historyUnavailable: false, hasOlder: false, loadingOlder: false, historyError: '', projectId: null, live: false, working: false, autoLoadOlder: false, activeMessageId: null, settling: false, canRetry: false, canCancel: false });
const emit = defineEmits<{ 'load-older': []; 'retry-message': [messageId: string]; 'resend-message': [messageId: string]; 'edit-message': [messageId: string]; 'cancel-message': [messageId: string] }>();

// Pages by id, drawn where a reply places [patterm_figure:<id>].
const figures = computed(() => {
  const byId = new Map<string, TranscriptFigureEntry>();
  for (const message of props.messages) {
    if (message.kind !== 'tool') continue;
    if (isSavedFigure(message.tool)) {
      const id = figureId(message.tool);
      if (id) byId.set(id, { key: message.id, message });
      continue;
    }
    for (const figure of executeFigures(message.tool)) {
      byId.set(figure.id, { key: `${message.id}:${figure.id}:${figure.sha256}`, sha256: figure.sha256 });
    }
  }
  return byId;
});
const rows = computed(() => groupTranscriptMessages(props.messages, props.provider));
provide(figuresKey, figures);
// A question the user already answered stays answered when the page redraws.
provide(figureAnsweredKey, computed(() => figureAnswers(props.messages)));
const thoughtDurations = computed(() => transcriptThoughtDurations(props.messages));
const turnDurations = computed(() => transcriptTurnDurations(props.messages, props.working));
const showHeader = computed(() => props.truncated || props.hasOlder || props.loadingOlder || Boolean(props.historyError) || props.historyUnavailable);
const groupState = ref<Record<string, boolean>>({});
// Touch screens have no hover, so tapping a message shows its copy button and
// time; tapping it again, or another message, moves them on.
const tappedRowId = ref<string | null>(null);
function tapRow(id: string, event: MouseEvent): void {
  if (!touchScreen()) return;
  if ((event.target as Element | null)?.closest('button, a, input, textarea, summary, [role="button"]')) return;
  if (!window.getSelection()?.isCollapsed) return;
  tappedRowId.value = tappedRowId.value === id ? null : id;
}
const viewportRef = ref<InstanceType<typeof MessageScrollerViewport> | null>(null);
const virtualizer = useVirtualizer(computed(() => ({
  count: rows.value.length,
  getScrollElement: () => viewportRef.value?.viewportElement() ?? null,
  estimateSize: () => 120,
  overscan: 8,
  // Clear the overlaid header so it does not cover the first message.
  paddingStart: showHeader.value ? 56 : 24,
  paddingEnd: 24,
  anchorTo: 'end' as const,
  // Transcripts open at their end. Starting the range there, and moving the
  // viewport there before TanStack reads its offset, renders only the last
  // rows, instead of rendering the first rows and replacing them a frame later.
  initialOffset: () => props.activeMessageId ? 0 : rows.value.length * 120,
  observeElementOffset: (instance: Virtualizer<HTMLElement, Element>, callback: (offset: number, isScrolling: boolean) => void) => {
    const viewport = instance.scrollElement;
    syncSizer(instance);
    if (viewport && !props.activeMessageId) viewport.scrollTop = viewport.scrollHeight;
    return observeElementOffset(instance, callback);
  },
  // A row above the viewport that measures taller than its estimate moves
  // the viewport down by the difference, before Vue has grown the sizer. The
  // browser would clamp that to the old height and the reader would jump up,
  // so grow the sizer first.
  scrollToFn: (offset: number, options: { adjustments?: number; behavior?: ScrollBehavior }, instance: Virtualizer<HTMLElement, Element>) => {
    // Before the sizer: a shrinking sizer clamps the view, and that move is
    // part of the correction too.
    const from = instance.scrollElement?.scrollTop;
    syncSizer(instance);
    elementScroll(offset, options, instance);
    // A correction, not the reader scrolling away from the end.
    scrollerRef.value?.noteProgrammaticScroll(from);
  },
  measureElement: (element: Element, entry: ResizeObserverEntry | undefined, instance: Virtualizer<HTMLElement, Element>) => {
    rewrappedKey = rowRewrapped(element, entry) ? instance.options.getItemKey(instance.indexFromElement(element)) : null;
    return measureElement(element, entry, instance);
  },
  // TanStack would otherwise snap to the end as the last row grows; the
  // message scroller glides there instead.
  scrollEndThreshold: -1,
  getItemKey: (index: number) => `${props.processId ?? ''}:${rows.value[index]?.id ?? index}`
})));
// Rows wholly above the viewport move it by however much they resize, so the
// rows on screen stay put. The row across the top edge is being read: a reply
// streaming into it grows below the reader and leaves the view alone. Its
// first measurement replaces an estimate for the whole row, so it moves the
// view by all of it, and a narrower or wider column rewraps the whole row, so
// the view keeps the share of the row that was above the edge.
virtualizer.value.shouldAdjustScrollPositionOnItemSizeChange = (item, delta, instance) => {
  const offset = instance.scrollOffset ?? 0;
  if (item.index < (instance.range?.startIndex ?? 0)) return true;
  if (item.start >= offset) return false;
  if (!instance.itemSizeCache.has(item.key)) return true;
  if (item.key === rewrappedKey && item.size > 0) {
    const shift = delta * (offset - item.start) / item.size;
    // Once resizeItem has stored the new size, so the sizer grows before the
    // view moves and the browser does not clamp the move near the end.
    queueMicrotask(() => adjustScroll(instance, shift));
  }
  return false;
};
// The row the virtualiser is measuring, when the column width changed since
// the row was last measured. Measuring and resizing a row run back to back.
let rewrappedKey: VirtualItem['key'] | null = null;
const rowWidths = new WeakMap<Element, number>();
function rowRewrapped(element: Element, entry: ResizeObserverEntry | undefined): boolean {
  // Only resize observations carry a width; render-time measurements reuse
  // the cached size without reading layout.
  const width = entry?.borderBoxSize?.[0]?.inlineSize ?? entry?.contentRect.width;
  if (width === undefined) return false;
  const previous = rowWidths.get(element);
  rowWidths.set(element, width);
  return previous !== undefined && Math.abs(previous - width) > 0.5;
}
// TanStack's own correction path, which keeps its offset and the sizer in step
// with the write; it has no public equivalent.
function adjustScroll(instance: Virtualizer<HTMLElement, Element>, delta: number): void {
  (instance as unknown as { applyScrollAdjustment?: (value: number) => void }).applyScrollAdjustment?.(delta);
}
// Messages usually arrive after the transcript mounts. Starting the range at
// the end before they render, then moving the viewport there, likewise
// renders only the last rows.
watch(() => rows.value.length, (count, previous) => {
  if (previous || !count || props.activeMessageId) return;
  const instance = virtualizer.value;
  instance.scrollOffset = Math.max(0, instance.getTotalSize() - (viewportRef.value?.viewportElement()?.clientHeight ?? 0));
  void nextTick(scrollToBottom);
});
interface RenderedTranscriptRow {
  virtualItem: VirtualItem;
  row: TranscriptRow;
  open: boolean;
  hasFooter: boolean;
  attachments: ReturnType<typeof normaliseTranscriptAttachments>;
  attachmentImages: TranscriptImageData[];
  groupSummary: ReturnType<typeof transcriptToolGroupSummary> | null;
  groupImages: TranscriptImageData[];
  groupRunning: boolean;
  groupThoughtTime: string;
}

const scrollerRef = ref<InstanceType<typeof MessageScrollerProvider> | null>(null);
const virtualItems = computed(() => virtualizer.value.getVirtualItems());
const renderedRows = computed<RenderedTranscriptRow[]>(() => {
  const result: RenderedTranscriptRow[] = [];
  for (const virtualItem of virtualItems.value) {
    const row = rows.value[virtualItem.index];
    if (!row) continue;
    const open = rowOpen(row.id);
    const footer = hasFooter(row);
    if (row.kind === 'tools') {
      result.push({
        virtualItem,
        row,
        open,
        hasFooter: footer,
        attachments: [],
        attachmentImages: [],
        groupSummary: groupSummary(row),
        groupImages: open ? [] : groupImages(row),
        groupRunning: groupRunning(row),
        groupThoughtTime: groupThoughtTime(row)
      });
    } else {
      const attachments = row.message.role === 'user' && !row.origin ? attachmentsOf(row.message) : [];
      const images = attachments.length ? attachments.flatMap((attachment) => attachment.image && attachment.sha256 ? [{ sha256: attachment.sha256, name: attachment.name }] : []) : [];
      result.push({
        virtualItem,
        row,
        open,
        hasFooter: footer,
        attachments,
        attachmentImages: images,
        groupSummary: null,
        groupImages: [],
        groupRunning: false,
        groupThoughtTime: ''
      });
    }
  }
  return result;
});
const totalSize = computed(() => virtualizer.value.getTotalSize());
// The virtualiser owns the sizer's height, so the scroll function above can
// set it ahead of Vue without Vue later skipping a patch it thinks is current.
// Resync on every virtualiser change, not only when the total changes: rows
// that grow and shrink by the same amount in one batch leave the total as it
// was but the sizer at the height written in between.
const sizerRef = ref<HTMLElement | null>(null);
function syncSizer(instance: Virtualizer<HTMLElement, Element> = virtualizer.value): void {
  if (sizerRef.value) sizerRef.value.style.height = `${instance.getTotalSize()}px`;
}
watch([virtualizer, sizerRef], () => syncSizer(), { flush: 'post' });
const readyForAutoLoad = ref(false);
// Older pages load only after the reader scrolls. The first snapshot lands
// while the viewport is still at the top, which is not a request for history.
const scrolledByUser = ref(false);

// Rows appended after mount fade in once. Tracking is by message ID so
// virtualised rows that remount on scroll, prepended history pages, and a
// single tool regrouping into a tool group do not replay the animation.
const ENTER_CLASS = 'animate-in fade-in slide-in-from-bottom-1 duration-300 ease-out motion-reduce:animate-none';
const freshIds = ref<ReadonlySet<string>>(new Set());
const freshTimers = new Set<ReturnType<typeof setTimeout>>();

function clearFreshTimers(): void {
  for (const timer of freshTimers) clearTimeout(timer);
  freshTimers.clear();
}

watch(() => props.messages, (next, previous) => {
  const last = previous?.at(-1);
  const lastId = last && transcriptMessageKey(last);
  const from = lastId ? next.findIndex((message) => transcriptMessageKey(message) === lastId) + 1 : 0;
  if (!lastId || from === 0 || from >= next.length) return;
  const added = next.slice(from).map(transcriptMessageKey);
  freshIds.value = new Set([...freshIds.value, ...added]);
  const timer = window.setTimeout(() => {
    freshTimers.delete(timer);
    const remaining = new Set(freshIds.value);
    for (const id of added) remaining.delete(id);
    freshIds.value = remaining;
  }, 400);
  freshTimers.add(timer);
});

function rowFresh(row: TranscriptRow): boolean {
  return freshIds.value.has(row.kind === 'tools' ? row.messages[0]!.id : row.id);
}

// Measure each virtual row once on mount (and only again if its index shifts),
// instead of re-measuring every visible row on every reactive template patch.
const vMeasureRow: Directive<HTMLElement, number> = {
  mounted(element) {
    virtualizer.value.measureElement(element);
  },
  updated(element, binding) {
    if (binding.value !== binding.oldValue) virtualizer.value.measureElement(element);
  },
  unmounted() {
    virtualizer.value.measureElement(null);
  }
};

// Reusing the transcript across process switches keeps the viewport, ResizeObservers,
// and virtualiser alive while resetting per-process UI and scroll state.
watch(() => props.processId, () => {
  clearFreshTimers();
  freshIds.value = new Set();
  groupState.value = {};
  tappedRowId.value = null;
  scrolledByUser.value = false;
  holdingEnd.value = props.settling;
  const instance = virtualizer.value;
  instance.measure();
  if (!props.activeMessageId) {
    instance.scrollOffset = Math.max(0, instance.getTotalSize() - (viewportRef.value?.viewportElement()?.clientHeight ?? 0));
    void nextTick(() => {
      syncSizer(instance);
      scrollerRef.value?.scrollToEnd({ behavior: 'auto' });
    });
  }
});

onBeforeUnmount(() => {
  clearFreshTimers();
});

onMounted(() => {
  void nextTick(() => {
    const viewport = viewportRef.value?.viewportElement();
    for (const type of ['wheel', 'touchmove', 'keydown', 'pointerdown']) viewport?.addEventListener(type, () => { scrolledByUser.value = true; }, { passive: true });
    // Opening a tool, group or thinking row is reading: keep the row where it
    // is rather than gliding it away to the live edge. Closing it again gives
    // the end back if it is within reach.
    viewport?.addEventListener('click', (event) => {
      const toggle = event.target instanceof Element ? event.target.closest('button[aria-expanded]') : null;
      if (!toggle) return;
      if (toggle.getAttribute('aria-expanded') === 'true') scrollerRef.value?.releaseHold();
      else scrollerRef.value?.pauseFollowing();
    }, { capture: true });
    scrollToBottom();
    readyForAutoLoad.value = true;
    if (props.activeMessageId) void scrollToMessage(props.activeMessageId);
  });
});

function scrollToBottom(): void {
  const viewport = viewportRef.value?.viewportElement();
  if (viewport) viewport.scrollTop = viewport.scrollHeight;
}

// A cached transcript paints at its end before the first snapshot replaces
// it. Until that snapshot settles, hold the end after every render, before
// paint, so the new rows land in place rather than showing the cached end and
// then gliding to the new one. The snapshot lands in the same tick that
// settling ends, and its rows measure over the next frames, so the hold lasts
// two frames longer. A click does not end it; scrolling up does.
const holdingEnd = ref(props.settling);
watch(() => props.settling, (settling) => {
  if (settling) holdingEnd.value = true;
  else void nextTick(() => requestAnimationFrame(() => requestAnimationFrame(() => { if (!props.settling) holdingEnd.value = false; })));
});
watch([totalSize, holdingEnd], ([, holding]) => {
  if (holding && !props.activeMessageId && scrollerRef.value?.isFollowing() !== false) scrollToBottom();
}, { flush: 'post' });

// Post-flush so scrollTop reflects the rows just rendered.
watch([virtualItems, () => props.hasOlder, () => props.autoLoadOlder, readyForAutoLoad, scrolledByUser], ([items, hasOlder, autoLoad, ready, scrolled]) => {
  const viewport = viewportRef.value?.viewportElement();
  if (autoLoad && ready && scrolled && hasOlder && !props.loadingOlder && viewport && viewport.scrollTop <= 200 && items[0] && items[0].index <= 3) emit('load-older');
}, { flush: 'post' });

watch(() => props.activeMessageId, (id) => { if (id) void scrollToMessage(id); });

async function scrollToMessage(id: string): Promise<void> {
  const index = transcriptRowIndexForMessage(rows.value, id);
  const row = rows.value[index];
  if (!row) return;
  if (row.kind === 'tools' && !rowOpen(row.id)) toggleRow(row.id);
  // The message is being read, so new rows below must not follow it away.
  scrollerRef.value?.pauseFollowing();
  await nextTick();
  if (index >= 0) virtualizer.value.scrollToIndex(index, { align: 'center' });
}

// Sending returns to the live edge so the reply is followed.
function followEnd(): void {
  scrollerRef.value?.scrollToEnd({ behavior: 'auto' });
}

defineExpose({ scrollToMessage, scrollToBottom, followEnd });

// A collapsed group still shows the images its tools returned.
function groupImages(row: { messages: TranscriptMessage[] }): TranscriptImageData[] {
  const seen = new Set<string>();
  return row.messages.flatMap((message) => (message.tool?.images ?? []).map((image) => ({ ...image, name: image.name ?? message.tool?.target })))
    .filter((image) => !seen.has(image.sha256) && Boolean(seen.add(image.sha256))).slice(0, 8);
}

function attachmentImages(message: TranscriptMessage): TranscriptImageData[] {
  return attachmentsOf(message).flatMap((attachment) => attachment.image && attachment.sha256 ? [{ sha256: attachment.sha256, name: attachment.name }] : []);
}

function attachmentsOf(message: TranscriptMessage): ReturnType<typeof normaliseTranscriptAttachments> {
  return normaliseTranscriptAttachments(message.attachments);
}

function rowOpen(id: string): boolean {
  return groupState.value[id] ?? transcriptRowOpen(props.processId, id);
}

function toggleRow(id: string): void {
  groupState.value = { ...groupState.value, [id]: toggleTranscriptRow(props.processId, id) };
}

type ToolGroupRow = Extract<TranscriptRow, { kind: 'tools' }>;

// Prompts and replies get a hover footer with their time and a copy button.
function hasFooter(row: TranscriptRow): boolean {
  if (row.kind !== 'message' || row.origin?.kind === 'patterm' || row.message.kind !== 'text' || row.message.approval || !row.message.text.trim()) return false;
  return row.message.role === 'assistant' || !row.message.delivery || row.message.delivery.state === 'accepted';
}

// The newest thought is still being written while the agent works.
function isThinking(message: TranscriptMessage): boolean {
  return props.working && !message.completedAt && props.messages.at(-1)?.id === message.id;
}

function groupSummary(row: ToolGroupRow): ReturnType<typeof transcriptToolGroupSummary> {
  return transcriptToolGroupSummary(row.messages);
}

function groupRunning(row: ToolGroupRow): boolean {
  return row.messages.some((message) => message.tool?.status === 'running' || isThinking(message));
}

function groupThoughtTime(row: ToolGroupRow): string {
  const total = row.messages.reduce((sum, message) => sum + (thoughtDurations.value.get(message.id) ?? 0), 0);
  return total >= 1_000 ? elapsedLabel(total) : '';
}
</script>
