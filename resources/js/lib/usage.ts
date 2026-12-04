import { onBeforeUnmount, ref, shallowRef, watch, type Ref } from 'vue';
import { usageApi } from '../api/client';

export type UsageRange = 1 | 7 | 30 | 90;

export interface UsageTokens {
  inputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  outputTokens: number;
  reasoningTokens: number;
  responses: number;
  // At pay-as-you-go API prices; unpricedTokens are left out of it.
  costUsd: number;
  unpricedTokens: number;
}

export interface UsageLimit {
  harness: string;
  label: string;
  usedPercent: number;
  resetsAt: string | null;
  observedAt: string;
  expired: boolean;
  // Where the window ends at the recent pace, and when it runs out first.
  projectedPercent: number | null;
  exhaustsAt: string | null;
  history: QuotaWindowHistory | null;
}

export interface QuotaPoint {
  at: string;
  usedPercent: number;
}

export interface QuotaThread {
  conversationId: string;
  projectId: string | null;
  title: string | null;
  provider: string;
  kind: 'routine' | 'bot' | 'assistant' | null;
  kindName: string | null;
  // Estimated points of the window.
  percent: number;
  costUsd: number;
  responses: number;
  // Codex automatic review checks, which ChatGPT plans do not count.
  freeResponses: number;
  lastHourPercent: number;
  firstUsedAt: string | null;
  lastUsedAt: string | null;
}

export interface QuotaAttribution {
  pool: string;
  threads: QuotaThread[];
  otherPercent: number;
  otherThreads: number;
  unseenPercent: number;
  attributedPercent: number;
  // Per point: cumulative points for each thread, then other threads, then unseen usage.
  cumulative?: number[][];
}

export interface QuotaWindowHistory {
  start: string;
  lengthMinutes: number;
  points: QuotaPoint[];
  previous: { start: string; end: string; points: QuotaPoint[] } | null;
  previousPeak: number | null;
  attribution: QuotaAttribution | null;
  valuePerPointUsd: number | null;
}

export interface UsagePlanValue {
  harness: string;
  label: string | null;
  currency: string;
  monthlyPrice: number | null;
  valuePerPointUsd: number | null;
  weeklyCapacityUsd: number | null;
  // In the plan's currency.
  monthlyCapacity: number | null;
  valuePerUnit: number | null;
  unusedAtLastReset: { percent: number; value: number | null } | null;
}

export interface UsagePlanSettings {
  currency: string;
  usdRate: number;
  plans: { claude: number | null; codex: number | null; agy: number | null };
  runawayAlerts: boolean;
}

// This host's settings come from the API; a paired host's from its tools.
export async function loadUsagePlanSettings(host?: string | null): Promise<UsagePlanSettings> {
  if (!host) return await usageApi.plans();
  return await window.patterm.call('settings_usage_plans_get', {}, host) as UsagePlanSettings;
}

export async function saveUsagePlanSettings(settings: UsagePlanSettings, host?: string | null): Promise<UsagePlanSettings> {
  if (!host) return await usageApi.updatePlans(settings);
  return await window.patterm.call('settings_usage_plans_update', settings, host) as UsagePlanSettings;
}

export function formatMoney(value: number, currency: string): string {
  try {
    const whole = value >= 100 || Number.isInteger(value);
    return new Intl.NumberFormat(undefined, { style: 'currency', currency, minimumFractionDigits: whole ? 0 : 2, maximumFractionDigits: whole ? 0 : 2 }).format(value);
  } catch {
    return `${value.toFixed(value >= 100 ? 0 : 2)} ${currency}`;
  }
}

export interface UsageSkill {
  name: string;
  agentUses: number;
  userUses: number;
  providers: string[];
  lastUsedAt: string | null;
}

export interface UsageSummary {
  since: string;
  days: number;
  // Every day in the range on the server's calendar, as YYYY-MM-DD.
  dayKeys: string[];
  historyAvailable: boolean;
  totals: UsageTokens;
  autoSummaries: UsageTokens;
  daily: Array<UsageTokens & { day: string; provider: string }>;
  models: Array<UsageTokens & { provider: string; model: string | null }>;
  projects: Array<UsageTokens & { projectId: string | null; name: string | null }>;
  limits: UsageLimit[];
  plans?: UsagePlanValue[];
  skills: UsageSkill[];
}

export const HARNESSES = ['claude', 'codex', 'opencode', 'agy'] as const;
export const HARNESS_LABELS: Record<string, string> = { claude: 'Claude', codex: 'Codex', opencode: 'OpenCode', agy: 'Antigravity' };

// Fresh work the model processed: everything except cache reads, which are
// cheap and dwarf the rest.
export function processedTokens(tokens: UsageTokens): number {
  return tokens.inputTokens + tokens.cacheWriteTokens + tokens.outputTokens;
}

export type UsageMetric = 'tokens' | 'cost';

export function metricValue(tokens: UsageTokens, metric: UsageMetric): number {
  return metric === 'cost' ? tokens.costUsd : processedTokens(tokens);
}

const dollars = new Intl.NumberFormat(undefined, { style: 'currency', currency: 'USD', maximumFractionDigits: 0 });
const cents = new Intl.NumberFormat(undefined, { style: 'currency', currency: 'USD', minimumFractionDigits: 2, maximumFractionDigits: 2 });
export function formatUsd(value: number): string {
  return value >= 100 ? dollars.format(value) : cents.format(value);
}

export function harnessLabel(harness: string): string {
  return HARNESS_LABELS[harness] ?? harness;
}

export function threadLabel(thread: QuotaThread): string {
  return thread.title?.trim() || thread.kindName || 'Untitled conversation';
}

// Routines, bots and the assistant are marked, since they run unattended.
export function threadKind(thread: QuotaThread): string | null {
  if (thread.kind === 'routine') return 'Routine';
  if (thread.kind === 'assistant') return 'Assistant';
  if (thread.kind === 'bot') return thread.kindName && thread.kindName !== thread.title ? `Bot · ${thread.kindName}` : 'Bot';
  return null;
}

export interface QuotaPool {
  // Antigravity splits its quota by model family; other harnesses have one pool.
  name: string | null;
  windows: UsageLimit[];
}

export interface QuotaGroup {
  harness: string;
  pools: QuotaPool[];
}

const GROUP_ORDER = ['claude', 'codex', 'agy'];

// One card per subscription, with each pool's windows shortest first.
export function quotaGroups(limits: UsageLimit[]): QuotaGroup[] {
  const groups = new Map<string, Map<string | null, UsageLimit[]>>();
  for (const limit of limits) {
    const pools = groups.get(limit.harness) ?? groups.set(limit.harness, new Map()).get(limit.harness)!;
    const name = limit.label.includes(' · ') ? limit.label.split(' · ')[0]! : null;
    (pools.get(name) ?? pools.set(name, []).get(name)!).push(limit);
  }
  return [...groups.entries()]
    .map(([harness, pools]) => ({
      harness,
      // Unused pools go last, where they take one line.
      pools: [...pools.entries()]
        .map(([name, windows]) => ({ name, windows: windows.sort((a, b) => windowLength(a) - windowLength(b)) }))
        .sort((a, b) => Number(a.windows.every(isUnused)) - Number(b.windows.every(isUnused)))
    }))
    .sort((a, b) => rank(a.harness) - rank(b.harness) || a.harness.localeCompare(b.harness));
}

function rank(harness: string): number {
  const index = GROUP_ORDER.indexOf(harness);
  return index < 0 ? GROUP_ORDER.length : index;
}

function windowLength(limit: UsageLimit): number {
  if (limit.history) return limit.history.lengthMinutes;
  if (/5h|five_hour/.test(limit.label)) return 300;
  if (/Weekly|seven_day/.test(limit.label)) return 10_080;
  return Number.MAX_SAFE_INTEGER;
}

// The window's name without its pool, such as "5-hour" or "Weekly".
export function windowName(limit: UsageLimit): string {
  const label = limit.label.includes(' · ') ? limit.label.split(' · ').slice(1).join(' · ') : limit.label;
  if (/^5h limit$/.test(label)) return '5-hour';
  if (/^Weekly limit$/.test(label)) return 'Weekly';
  return label;
}

// Antigravity reports an untouched pool with a reset at the epoch.
export function isUnused(limit: UsageLimit): boolean {
  return !limit.usedPercent && (!limit.resetsAt || Date.parse(limit.resetsAt) < Date.parse('2000-01-01'));
}

// The window whose history a pool shows first: the longest with threads.
export function primaryWindow(pool: QuotaPool): UsageLimit | null {
  const live = pool.windows.filter((limit) => limit.history && !limit.expired);
  return [...live].reverse().find((limit) => limit.history?.attribution) ?? live.at(-1) ?? null;
}

// What the per-thread figures can and cannot tell, for each kind of window.
export function quotaCaveats(limit: UsageLimit): string[] {
  const caveats = ['Estimates: quotas are account-wide and move in whole 1% steps. Each rise is shared across the usage since the rise before it, weighted by API price, so an interval that mixes models can be misattributed.'];
  if (limit.harness === 'codex') caveats.push('Codex auto-review checks are free on ChatGPT plans and are left out. GPT models in OpenCode are assumed to use the same ChatGPT account. Fast tiers use quota faster than their API price suggests.');
  if (limit.harness === 'claude') caveats.push('Claude reports its quota only during Integrated sessions, so its readings are sparse and these figures coarser.');
  if (limit.harness === 'agy') caveats.push('Antigravity reports its quota only when asked. Patterm asks every ten minutes while one of its sessions runs and hourly otherwise, so these figures are coarser than Codex\'s.');
  return caveats;
}

export const PLAN_CAVEAT = 'Value per point is the API price of the usage behind this weekly window\'s rises and the previous window\'s, so it shifts with the models you use. Antigravity\'s counts its Gemini pool only.';

export function formatPoints(value: number): string {
  return value >= 10 ? `${Math.round(value)}%` : `${Number(value.toFixed(1))}%`;
}

// Time until a window resets, such as 2h 14m or 3d 4h.
export function untilLabel(value: string | null, now: number): string {
  if (!value) return '';
  const minutes = Math.max(0, Math.round((Date.parse(value) - now) / 60_000));
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ${minutes % 60}m`;
  return `${Math.floor(hours / 24)}d ${hours % 24}h`;
}

// Imports run in the background, so the page re-reads on a slow interval
// rather than waiting for a change announcement.
export function useUsage(days: Ref<UsageRange>, host?: Ref<string | null>) {
  const summary = shallowRef<UsageSummary | null>(null);
  const error = ref('');
  let request = 0;

  async function refresh(): Promise<void> {
    const current = ++request;
    try {
      const remote = host?.value;
      const result = remote
        ? await window.patterm.call('usage_summary', { days: days.value }, remote) as UsageSummary
        : await usageApi.summary(days.value);
      if (current !== request) return;
      summary.value = result;
      error.value = '';
    } catch (caught) {
      if (current === request) error.value = caught instanceof Error ? caught.message : String(caught);
    }
  }

  watch(days, () => void refresh());
  if (host) {
    watch(host, () => {
      summary.value = null;
      error.value = '';
      void refresh();
    });
  }
  const interval = setInterval(() => void refresh(), 60_000);
  onBeforeUnmount(() => clearInterval(interval));
  void refresh();
  return { summary, error, refresh };
}
