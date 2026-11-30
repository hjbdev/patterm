<template>
  <!-- One subscription's quota: a tile per window, then the selected window's
       history and the threads that used it. -->
  <article class="rounded-xl border border-white/[0.06] bg-white/[0.02] p-4" data-component="usage-quota-card">
    <header class="flex items-baseline gap-2">
      <h2 class="text-sm font-medium">{{ harnessLabel(group.harness) }}</h2>
      <span v-if="plan?.monthlyPrice" class="ml-auto text-xs text-muted-foreground">{{ formatMoney(plan.monthlyPrice, plan.currency) }} a month</span>
    </header>
    <dl v-if="plan && plan.valuePerPointUsd !== null" class="mt-3 grid grid-cols-2 gap-x-4 gap-y-3 sm:grid-cols-4" data-component="usage-plan-value" :title="PLAN_CAVEAT">
      <div>
        <dt class="text-[11px] text-muted-foreground">API value per 1%</dt>
        <dd class="mt-0.5 text-base font-semibold tabular-nums">{{ formatUsd(plan.valuePerPointUsd) }}</dd>
      </div>
      <div>
        <dt class="text-[11px] text-muted-foreground">API value per week</dt>
        <dd class="mt-0.5 text-base font-semibold tabular-nums">{{ formatUsd(plan.weeklyCapacityUsd ?? 0) }}</dd>
      </div>
      <div v-if="plan.valuePerUnit !== null">
        <dt class="text-[11px] text-muted-foreground">Value for money</dt>
        <dd class="mt-0.5 text-base font-semibold tabular-nums" :title="`${formatMoney(plan.monthlyCapacity ?? 0, plan.currency)} of API use a month for ${formatMoney(plan.monthlyPrice ?? 0, plan.currency)}`">{{ plan.valuePerUnit.toFixed(1) }}×</dd>
      </div>
      <div v-if="plan.unusedAtLastReset">
        <dt class="text-[11px] text-muted-foreground">Unused at last reset</dt>
        <dd class="mt-0.5 text-base font-semibold tabular-nums">{{ Math.round(plan.unusedAtLastReset.percent) }}%<span v-if="plan.unusedAtLastReset.value && plan.unusedAtLastReset.percent >= 0.5" class="ml-1 text-xs font-normal text-muted-foreground">{{ formatMoney(plan.unusedAtLastReset.value, plan.currency) }}</span></dd>
      </div>
    </dl>
    <p v-if="plan && plan.valuePerPointUsd !== null && plan.monthlyPrice === null" class="mt-1.5 text-[11px] text-muted-foreground/80">Add the plan's price in Settings › Usage to compare it with what you pay.</p>
    <div v-for="pool in group.pools" :key="pool.name ?? ''" class="mt-3" data-component="usage-quota-pool">
      <p v-if="pool.windows.every(isUnused)" class="text-xs text-muted-foreground">{{ pool.name ?? 'Quota' }} <span class="text-muted-foreground/70">· not used this window</span></p>
      <template v-else>
        <p v-if="pool.name" class="mb-2 text-xs text-muted-foreground">{{ pool.name }}</p>
        <div class="grid gap-2" :class="pool.windows.length > 1 ? 'sm:grid-cols-2' : ''">
          <component
            :is="pool.windows.length > 1 && selectable(limit) ? 'button' : 'div'"
            v-for="limit in pool.windows"
            :key="limit.label"
            :type="pool.windows.length > 1 && selectable(limit) ? 'button' : undefined"
            class="rounded-lg border px-3 py-2.5 text-left transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            :class="pool.windows.length > 1 && selected(pool)?.label === limit.label ? 'border-white/15 bg-white/[0.05]' : 'border-white/[0.06]' + (pool.windows.length > 1 && selectable(limit) ? ' hover:bg-white/[0.03]' : '')"
            :aria-pressed="pool.windows.length > 1 && selectable(limit) ? selected(pool)?.label === limit.label : undefined"
            data-component="usage-limit"
            @click="pool.windows.length > 1 && selectable(limit) && select(pool, limit)"
          >
            <div class="flex items-baseline justify-between gap-2 text-xs text-muted-foreground">
              <span>{{ windowName(limit) }}</span>
              <span v-if="!limit.expired && limit.resetsAt" class="whitespace-nowrap">Resets in {{ untilLabel(limit.resetsAt, now) }}</span>
            </div>
            <template v-if="limit.expired">
              <p class="mt-1 text-2xl font-semibold text-muted-foreground">Reset</p>
              <p class="mt-1 text-[11px] text-muted-foreground/80">The window ended after it was last seen {{ relativeTime(limit.observedAt, now) }}.</p>
            </template>
            <template v-else>
              <p class="mt-1 flex items-baseline gap-1">
                <span class="text-2xl font-semibold tabular-nums" :class="toneClass(limit.usedPercent)">{{ remaining(limit) }}%</span>
                <span class="text-xs text-muted-foreground">left</span>
              </p>
              <div class="mt-2 h-1 overflow-hidden rounded-full bg-white/[0.06]">
                <div class="h-full rounded-full" :class="barClass(limit.usedPercent)" :style="{ width: `${Math.min(100, Math.max(0, limit.usedPercent))}%` }" />
              </div>
              <p class="mt-1.5 truncate text-[11px]" :class="limit.exhaustsAt ? 'text-warning' : 'text-muted-foreground/80'" :title="`Seen ${relativeTime(limit.observedAt, now)}`">{{ pace(limit) || `Seen ${relativeTime(limit.observedAt, now)}` }}</p>
            </template>
          </component>
        </div>

        <template v-for="limit in withHistory(pool)" :key="limit.label">
          <div class="mt-4" data-component="usage-limit-history">
            <QuotaHistoryChart :limit="limit" :history="limit.history!" :now="now" />
            <p class="mt-1 flex flex-wrap gap-x-3 text-[11px] text-muted-foreground/80">
              <span class="inline-flex items-center gap-1.5"><span class="h-0.5 w-3 rounded bg-foreground/80" />{{ windowName(limit) }} window</span>
              <span v-if="limit.history!.previous" class="inline-flex items-center gap-1.5"><span class="h-0.5 w-3 rounded bg-foreground/20" />Previous, {{ formatPoints(limit.history!.previous.points.at(-1)?.usedPercent ?? 0) }} at its end</span>
              <span v-if="limit.projectedPercent !== null || limit.exhaustsAt" class="inline-flex items-center gap-1.5"><span class="w-3 border-t border-dashed border-foreground/40" />Current pace</span>
            </p>
          </div>

          <div v-if="limit.history!.attribution" class="mt-4" data-component="usage-limit-threads">
            <p class="mb-1 text-xs text-muted-foreground">What used this window</p>
            <p v-if="!limit.history!.attribution.attributedPercent" class="text-xs text-muted-foreground/80">Nothing yet.</p>
            <ul v-else class="-mx-2">
              <li v-for="row in rows(pool, limit)" :key="row.key" class="rounded-md px-2 py-1.5 hover:bg-white/[0.03]">
                <div class="flex items-center gap-3 text-sm">
                  <span class="min-w-0 flex-1 truncate" :class="row.thread ? '' : 'text-muted-foreground'">
                    <RouterLink v-if="row.thread && link(row.thread)" :to="link(row.thread)!" class="hover:underline">{{ row.label }}</RouterLink>
                    <template v-else>{{ row.label }}</template>
                    <span v-if="row.thread && threadKind(row.thread)" class="ml-1.5 rounded border border-white/10 px-1 py-px text-[10px] text-muted-foreground">{{ threadKind(row.thread) }}</span>
                  </span>
                  <span class="hidden h-1 w-20 overflow-hidden rounded-full bg-white/[0.06] sm:block"><span class="block h-full rounded-full" :class="row.thread ? 'bg-foreground/50' : 'bg-foreground/20'" :style="{ width: share(limit, row.percent) }" /></span>
                  <span class="w-12 text-right font-medium tabular-nums" :title="`About ${row.percent.toFixed(1)} points of the window`">{{ formatPoints(row.percent) }}</span>
                </div>
                <p v-if="row.thread" class="mt-0.5 text-[11px] text-muted-foreground/80">
                  {{ row.thread.costUsd ? `${formatUsd(row.thread.costUsd)} at API prices` : 'No public API price' }}<template v-if="row.thread.freeResponses"> · {{ row.thread.freeResponses.toLocaleString() }} auto-review {{ row.thread.freeResponses === 1 ? 'check' : 'checks' }}, free</template>
                </p>
              </li>
            </ul>
            <div class="mt-1 flex flex-wrap items-center gap-x-4 gap-y-1 text-xs">
              <button
                v-if="allRows(limit).length > TOP_ROWS"
                type="button"
                class="rounded text-muted-foreground hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                @click="toggleAll(pool)"
              >{{ expanded.has(poolKey(pool)) ? 'Show fewer' : `Show ${allRows(limit).length - TOP_ROWS} more` }}</button>
              <details class="group text-muted-foreground" data-component="usage-limit-caveats">
                <summary class="cursor-pointer list-none rounded hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">About these estimates</summary>
                <ul class="mt-2 space-y-1.5 text-[11px] text-muted-foreground/80">
                  <li v-for="caveat in quotaCaveats(limit)" :key="caveat">{{ caveat }}</li>
                  <li v-if="plan?.valuePerPointUsd !== null && plan?.label === limit.label">{{ PLAN_CAVEAT }}</li>
                </ul>
              </details>
            </div>
          </div>
        </template>
      </template>
    </div>
  </article>
</template>

<script setup lang="ts">
import { ref } from 'vue';
import { RouterLink, type RouteLocationRaw } from 'vue-router';
import QuotaHistoryChart from './QuotaHistoryChart.vue';
import { relativeTime } from '../lib/format';
import { PLAN_CAVEAT, formatMoney, formatPoints, formatUsd, harnessLabel, isUnused, primaryWindow, quotaCaveats, threadKind, threadLabel, untilLabel, windowName, type QuotaGroup, type QuotaPool, type QuotaThread, type UsageLimit, type UsagePlanValue } from '../lib/usage';

const TOP_ROWS = 3;

const props = defineProps<{ group: QuotaGroup; plan: UsagePlanValue | null; now: number; link: (thread: QuotaThread) => RouteLocationRaw | null }>();

const choices = ref(new Map<string, string>());
const expanded = ref(new Set<string>());

function poolKey(pool: QuotaPool): string {
  return `${props.group.harness}:${pool.name ?? ''}`;
}
function selectable(limit: UsageLimit): boolean {
  return Boolean(limit.history && !limit.expired);
}
function selected(pool: QuotaPool): UsageLimit | null {
  const chosen = choices.value.get(poolKey(pool));
  return pool.windows.find((limit) => limit.label === chosen && selectable(limit)) ?? primaryWindow(pool);
}
// The selected window, as a list of one so the template can name it.
function withHistory(pool: QuotaPool): UsageLimit[] {
  const limit = selected(pool);
  return limit?.history ? [limit] : [];
}
function select(pool: QuotaPool, limit: UsageLimit): void {
  choices.value = new Map(choices.value).set(poolKey(pool), limit.label);
}
function toggleAll(pool: QuotaPool): void {
  const next = new Set(expanded.value);
  if (!next.delete(poolKey(pool))) next.add(poolKey(pool));
  expanded.value = next;
}

interface Row { key: string; label: string; percent: number; thread: QuotaThread | null }
function allRows(limit: UsageLimit): Row[] {
  const attribution = limit.history?.attribution;
  if (!attribution) return [];
  return [
    ...attribution.threads.map((thread) => ({ key: thread.conversationId, label: threadLabel(thread), percent: thread.percent, thread })),
    { key: 'other', label: `${attribution.otherThreads} other ${attribution.otherThreads === 1 ? 'thread' : 'threads'}`, percent: attribution.otherPercent, thread: null },
    { key: 'unseen', label: 'Not in Patterm history', percent: attribution.unseenPercent, thread: null }
  ].filter((row) => row.percent >= 0.05);
}
function rows(pool: QuotaPool, limit: UsageLimit): Row[] {
  const list = allRows(limit);
  return expanded.value.has(poolKey(pool)) ? list : list.slice(0, TOP_ROWS);
}
function share(limit: UsageLimit, percent: number): string {
  const largest = Math.max(1, ...allRows(limit).map((row) => row.percent));
  return `${Math.min(100, (percent / largest) * 100)}%`;
}

function remaining(limit: UsageLimit): number {
  return Math.max(0, Math.round(100 - limit.usedPercent));
}
function pace(limit: UsageLimit): string {
  if (limit.exhaustsAt) return Date.parse(limit.exhaustsAt) > props.now ? `Runs out in ${untilLabel(limit.exhaustsAt, props.now)} at this pace` : '';
  if (limit.projectedPercent === null) return '';
  return `On pace for ${Math.max(0, Math.round(100 - limit.projectedPercent))}% left at reset`;
}
// Calm until the quota runs low.
function toneClass(usedPercent: number): string {
  if (usedPercent >= 90) return 'text-destructive';
  if (usedPercent >= 75) return 'text-warning';
  return 'text-foreground';
}
function barClass(usedPercent: number): string {
  if (usedPercent >= 90) return 'bg-destructive';
  if (usedPercent >= 75) return 'bg-warning';
  return 'bg-foreground/50';
}
</script>
