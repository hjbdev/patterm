<template>
  <!-- One quota window over time: the running highest reading as a step line,
       the previous window faded behind it, and the current pace dashed to the reset. -->
  <div ref="root" class="relative" data-component="quota-history-chart">
    <svg v-if="width > 0" :width="width" :height="HEIGHT" class="block overflow-visible" role="img" :aria-label="ariaLabel" @pointermove="hover" @pointerleave="hovered = null">
      <g v-for="tick in TICKS" :key="tick">
        <line :x1="AXIS" :x2="width" :y1="y(tick)" :y2="y(tick)" stroke="currentColor" class="text-white/[0.06]" />
        <text :x="AXIS - 6" :y="y(tick)" dy="0.32em" text-anchor="end" class="fill-muted-foreground text-[10px] tabular-nums">{{ tick }}%</text>
      </g>
      <path v-if="previousPath" :d="previousPath" fill="none" stroke="currentColor" stroke-width="1.5" class="text-foreground/20" />
      <path v-if="projectionPath" :d="projectionPath" fill="none" stroke="currentColor" stroke-width="1.5" stroke-dasharray="3 4" class="text-foreground/40" />
      <path :d="currentPath" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round" class="text-foreground/80" />
      <line :x1="x(nowAt)" :x2="x(nowAt)" :y1="0" :y2="PLOT" stroke="currentColor" class="text-white/[0.12]" />
      <line v-if="hoveredPoint" :x1="hoverX" :x2="hoverX" :y1="0" :y2="PLOT" stroke="currentColor" class="text-white/25" />
      <circle v-if="hoveredPoint" :cx="hoverX" :cy="y(hoveredPoint.usedPercent)" r="3" class="fill-foreground" />
      <text :x="AXIS" :y="HEIGHT - 2" class="fill-muted-foreground text-[10px]">{{ shortTime(start) }}</text>
      <text :x="width" :y="HEIGHT - 2" text-anchor="end" class="fill-muted-foreground text-[10px]">Resets {{ shortTime(end) }}</text>
    </svg>
    <div
      v-if="hoveredPoint"
      class="pointer-events-none absolute z-10 min-w-48 max-w-72 rounded-md border border-white/10 bg-popover px-2.5 py-2 text-xs text-popover-foreground shadow-lg"
      :style="tooltipStyle"
    >
      <p class="mb-1 font-medium">{{ longTime(hoveredAt) }} · {{ formatPoints(hoveredPoint.usedPercent) }} used</p>
      <dl v-if="hoveredShares.length" class="grid grid-cols-[1fr_auto] gap-x-4 gap-y-0.5 tabular-nums">
        <template v-for="share in hoveredShares" :key="share.label">
          <dt class="truncate text-muted-foreground">{{ share.label }}</dt>
          <dd class="text-right">{{ formatPoints(share.value) }}</dd>
        </template>
      </dl>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import { formatPoints, threadLabel, type UsageLimit, type QuotaWindowHistory } from '../lib/usage';

const HEIGHT = 120;
const PLOT = HEIGHT - 16;
const AXIS = 34;
const TICKS = [0, 50, 100];

const props = defineProps<{ limit: UsageLimit; history: QuotaWindowHistory; now: number }>();

const root = ref<HTMLElement | null>(null);
const width = ref(0);
const hovered = ref<number | null>(null);
let observer: ResizeObserver | null = null;
onMounted(() => {
  observer = new ResizeObserver(([entry]) => { width.value = Math.floor(entry?.contentRect.width ?? 0); });
  if (root.value) observer.observe(root.value);
});
onBeforeUnmount(() => observer?.disconnect());

const start = computed(() => Date.parse(props.history.start));
const end = computed(() => start.value + props.history.lengthMinutes * 60_000);
const nowAt = computed(() => Math.min(end.value, Math.max(start.value, props.now)));
const points = computed(() => props.history.points.map((point) => ({ at: Date.parse(point.at), usedPercent: point.usedPercent })));
const latest = computed(() => points.value.at(-1)?.usedPercent ?? 0);

function x(at: number): number {
  return AXIS + ((at - start.value) / (end.value - start.value)) * (width.value - AXIS);
}
function y(percent: number): number {
  return PLOT - (Math.min(100, Math.max(0, percent)) / 100) * PLOT;
}
function stepPath(list: Array<{ at: number; usedPercent: number }>, until: number): string {
  if (!list.length) return '';
  let path = `M${x(list[0]!.at)},${y(list[0]!.usedPercent)}`;
  for (const point of list.slice(1)) path += `H${x(point.at)}V${y(point.usedPercent)}`;
  return `${path}H${x(until)}`;
}

const currentPath = computed(() => stepPath(points.value, nowAt.value));

// Drawn at the same offset from its own start, so the two windows line up.
const previousPath = computed(() => {
  const previous = props.history.previous;
  if (!previous) return '';
  const shift = start.value - Date.parse(previous.start);
  const list = previous.points.map((point) => ({ at: Date.parse(point.at) + shift, usedPercent: point.usedPercent }));
  return stepPath(list, Math.min(end.value, Date.parse(previous.end) + shift));
});

const projectionPath = computed(() => {
  const { exhaustsAt, projectedPercent } = props.limit;
  if (exhaustsAt) return `M${x(nowAt.value)},${y(latest.value)}L${x(Math.min(end.value, Date.parse(exhaustsAt)))},${y(100)}`;
  if (projectedPercent === null) return '';
  return `M${x(nowAt.value)},${y(latest.value)}L${x(end.value)},${y(projectedPercent)}`;
});

function hover(event: PointerEvent): void {
  const box = (event.currentTarget as SVGElement).getBoundingClientRect();
  const at = start.value + ((event.clientX - box.left - AXIS) / (width.value - AXIS)) * (end.value - start.value);
  hovered.value = at < start.value || at > nowAt.value ? null : at;
}
const hoveredAt = computed(() => hovered.value ?? 0);
const hoveredIndex = computed(() => {
  if (hovered.value === null) return -1;
  let index = 0;
  points.value.forEach((point, position) => { if (point.at <= hovered.value!) index = position; });
  return index;
});
const hoveredPoint = computed(() => hoveredIndex.value < 0 ? null : points.value[hoveredIndex.value] ?? null);
const hoverX = computed(() => x(hoveredAt.value));

// The threads that had used the most of the window by then.
const hoveredShares = computed(() => {
  const attribution = props.history.attribution;
  const shares = attribution?.cumulative?.[hoveredIndex.value];
  if (!attribution || !shares) return [];
  const threads = attribution.threads;
  return [
    ...threads.map((thread, index) => ({ label: threadLabel(thread), value: shares[index] ?? 0 })),
    { label: `${attribution.otherThreads} other ${attribution.otherThreads === 1 ? 'thread' : 'threads'}`, value: shares[threads.length] ?? 0 },
    { label: 'Not in Patterm history', value: shares[threads.length + 1] ?? 0 }
  ].filter((share) => share.value >= 0.05).sort((a, b) => b.value - a.value).slice(0, 5);
});

const tooltipStyle = computed(() => {
  const left = hoverX.value;
  return left > width.value / 2 ? { right: `${width.value - left + 10}px`, top: '0px' } : { left: `${left + 10}px`, top: '0px' };
});

const ariaLabel = computed(() => `${props.limit.label} over the window: ${formatPoints(latest.value)} used so far${props.history.previous ? `, previous window reached ${formatPoints(props.history.previous.points.at(-1)?.usedPercent ?? 0)}` : ''}`);

const weekly = computed(() => props.history.lengthMinutes > 24 * 60);
function shortTime(at: number): string {
  return new Date(at).toLocaleString(undefined, weekly.value ? { weekday: 'short', day: 'numeric', month: 'short' } : { hour: 'numeric', minute: '2-digit' });
}
function longTime(at: number): string {
  return new Date(at).toLocaleString(undefined, { weekday: 'short', hour: 'numeric', minute: '2-digit' });
}
</script>
