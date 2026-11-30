import type { DatabaseService } from './DatabaseService';
import type { HistoryDatabaseService } from './HistoryDatabaseService';
import { RATE_LIMIT_READING_RETENTION_MS } from './AgentHistory/AgentHistoryTypes';
import { apiCost, modelPrice, modelPricesVersion } from './ModelPrices';
import { QuotaAttributionService, type QuotaWindowHistory } from './QuotaAttribution';
import { usagePlanSettingsInput, type UsagePlanSettings } from './UsagePlanSettings';
import { planValues, type UsagePlanValue } from './UsagePlanValue';

export interface UsageTokens {
  inputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  outputTokens: number;
  reasoningTokens: number;
  responses: number;
  // What the tokens would cost at API list prices, or OpenCode's own figure
  // for models without one.
  costUsd: number;
  // Processed tokens from models without a known price, left out of costUsd.
  unpricedTokens: number;
}

export interface UsageLimit {
  harness: string;
  label: string;
  usedPercent: number;
  resetsAt: string | null;
  observedAt: string;
  // The window ended after this observation, so its figure no longer applies.
  expired: boolean;
  // Where the window ends at the recent pace, when there is enough to tell.
  projectedPercent: number | null;
  // When the window runs out at that pace, if before it resets.
  exhaustsAt: string | null;
  // The window's readings over time and the threads that used it.
  history: QuotaWindowHistory | null;
}

export interface UsageReading {
  usedPercent: number;
  observedAt: string;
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
  // Every day in the range on the server's calendar, which daily rows use.
  dayKeys: string[];
  historyAvailable: boolean;
  totals: UsageTokens;
  autoSummaries: UsageTokens;
  daily: Array<UsageTokens & { day: string; provider: string }>;
  models: Array<UsageTokens & { provider: string; model: string | null }>;
  projects: Array<UsageTokens & { projectId: string | null; name: string | null }>;
  limits: UsageLimit[];
  // What each subscription's quota is worth at API prices.
  plans: UsagePlanValue[];
  skills: UsageSkill[];
}

const STALE_LIMIT_MS = 7 * 24 * 60 * 60_000;
// Claude's extra-usage allowance, which is not a plan limit.
const HIDDEN_LIMITS = new Set(['claude\u0000seven_day_overage_included']);

// One row per local day, model, and project; every view sums these.
interface UsageGroup {
  day: string;
  provider: string;
  model: string | null;
  projectId: string | null;
  inputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  cacheWrite1hTokens: number;
  outputTokens: number;
  reasoningTokens: number;
  responses: number;
  reportedCost: number | null;
}

type PricedGroup = UsageGroup & Pick<UsageTokens, 'costUsd' | 'unpricedTokens'>;

type HistoryConnection = HistoryDatabaseService['connection'];

interface UsageRange {
  since: string;
  days: number;
  dayKeys: string[];
}

interface UsageCache {
  since: string;
  marker: number;
  computedAt: number;
  groups: UsageGroup[];
}

// The longest range the dashboard offers; shorter ones filter its groups.
const CACHED_DAYS = 90;
// Cached figures are recomputed at most this often while the dashboard polls,
// and at least this often even without new usage rows.
const MIN_REFRESH_MS = 2 * 60_000;
const MAX_CACHE_AGE_MS = 15 * 60_000;

// Days follow the server's local calendar; the range starts at local midnight.
function usageRange(days: number, now: Date): UsageRange {
  const start = new Date(now);
  start.setHours(0, 0, 0, 0);
  start.setDate(start.getDate() - (days - 1));
  const dayKeys = Array.from({ length: days }, (_, index) => {
    const day = new Date(start);
    day.setDate(start.getDate() + index);
    return `${day.getFullYear()}-${String(day.getMonth() + 1).padStart(2, '0')}-${String(day.getDate()).padStart(2, '0')}`;
  });
  return { since: start.toISOString(), days, dayKeys };
}

// Token usage comes from imported transcripts and separate summary records; quota
// windows come from both transcripts and live Integrated sessions.
export class UsageService {
  private readonly written = new Map<string, string>();
  private cache: UsageCache | null = null;
  private refreshTimer: ReturnType<typeof setTimeout> | null = null;
  private disposed = false;
  private readonly attribution: QuotaAttributionService;
  // Each window's history changes only with new readings or usage rows.
  private readonly windowHistories = new Map<string, { signature: string; computedAt: number; value: QuotaWindowHistory | null }>();

  constructor(
    private readonly database: DatabaseService,
    private readonly history: HistoryDatabaseService | null,
    botNames?: () => Map<string, string>,
    private readonly planSettings: () => UsagePlanSettings = () => usagePlanSettingsInput.parse({})
  ) {
    this.attribution = new QuotaAttributionService(database, botNames);
  }

  // Every snapshot repeats the session's latest windows, including an idle
  // session's old ones. Each window carries when the provider reported it,
  // and only a newer report replaces the stored one.
  recordLimits(harness: string, limits: unknown): void {
    if (!Array.isArray(limits)) return;
    const upsert = this.database.connection.prepare(`
      insert into harness_rate_limits (harness, label, used_percent, resets_at, observed_at) values (?, ?, ?, ?, ?)
      on conflict(harness, label) do update set used_percent = excluded.used_percent, resets_at = excluded.resets_at, observed_at = excluded.observed_at
      where excluded.observed_at > harness_rate_limits.observed_at
    `);
    // Only a change from the reading before it is stored.
    const reading = this.database.connection.prepare(`
      insert or ignore into harness_rate_limit_readings (harness, label, used_percent, observed_at)
      select ?1, ?2, ?3, ?4 where (select used_percent from harness_rate_limit_readings where harness = ?1 and label = ?2 and observed_at <= ?4 order by observed_at desc limit 1) is not ?3
    `);
    for (const limit of limits) {
      if (!limit || typeof limit !== 'object') continue;
      const { label, usedPercent, resetsAt, observedAt } = limit as Record<string, unknown>;
      if (typeof label !== 'string' || typeof usedPercent !== 'number' || !Number.isFinite(usedPercent)) continue;
      // Hosts started before observation times existed cannot date their windows.
      if (typeof observedAt !== 'string' || Number.isNaN(Date.parse(observedAt))) continue;
      const observed = new Date(observedAt).toISOString();
      const resets = typeof resetsAt === 'string' ? resetsAt : null;
      const key = `${harness}\u0000${label}`;
      if (this.written.get(key) === observed) continue;
      upsert.run(harness, label, usedPercent, resets, observed);
      this.written.set(key, observed);
      // Sessions report independently and out of order, so a late observation
      // is still kept when it differs from the one before it.
      reading.run(harness, label, usedPercent, observed);
      this.database.connection.prepare(`delete from harness_rate_limit_readings where observed_at < ?`).run(new Date(Date.now() - RATE_LIMIT_READING_RETENTION_MS).toISOString());
    }
  }

  // Reads every figure fresh. Can take seconds on a large history. With
  // detail, quota windows carry their full history for the dashboard's charts.
  summary(days: number, now = new Date(), detail = false): UsageSummary {
    const range = usageRange(days, now);
    const db = this.historyConnection();
    return this.build(range, db, db ? this.historyGroups(db, range.since) : [], now, detail);
  }

  // The dashboard's read. Transcript usage comes from one cached set of daily
  // groups covering the longest range, which every shorter range filters by
  // day. A stale set is returned at once and replaced in the background;
  // quota windows, skills and summary usage are cheap and always read fresh.
  cachedSummary(days: number, now = new Date(), detail = false): UsageSummary {
    const range = usageRange(days, now);
    const db = this.historyConnection();
    if (!db || days > CACHED_DAYS) return this.summary(days, now, detail);
    const longest = usageRange(CACHED_DAYS, now).since;
    if (!this.cache) this.cache = this.collect(db, longest, now);
    else if (this.isStale(db, longest, now)) this.scheduleRefresh();
    const first = range.dayKeys[0]!;
    return this.build(range, db, this.cache.groups.filter((group) => group.day >= first), now, detail);
  }

  // Every quota window with its history and threads, for background checks.
  currentLimits(now = new Date()): UsageLimit[] {
    return this.limits(this.historyConnection(), now, false);
  }

  // Fills the cache ahead of the first visit to the dashboard.
  warm(now = new Date()): void {
    if (this.cache) return;
    const db = this.historyConnection();
    if (db) this.cache = this.collect(db, usageRange(CACHED_DAYS, now).since, now);
  }

  dispose(): void {
    this.disposed = true;
    if (this.refreshTimer) clearTimeout(this.refreshTimer);
    this.refreshTimer = null;
  }

  private collect(db: HistoryConnection, since: string, now: Date): UsageCache {
    // Read the marker first, so rows imported during the query mark it stale.
    const marker = this.marker(db);
    return { since, marker, computedAt: now.getTime(), groups: this.historyGroups(db, since) };
  }

  // Imports replace a conversation's rows rather than editing them, so a new
  // highest id signals a change. Deletions and moved projects wait for the age limit.
  private marker(db: HistoryConnection): number {
    return (db.prepare(`select coalesce(max(id), 0) as id from conversation_usage`).get() as { id: number }).id;
  }

  private isStale(db: HistoryConnection, since: string, now: Date): boolean {
    const cache = this.cache!;
    const age = now.getTime() - cache.computedAt;
    if (age < MIN_REFRESH_MS) return false;
    return age >= MAX_CACHE_AGE_MS || cache.since !== since || cache.marker !== this.marker(db);
  }

  // The query blocks the event loop, so it runs after the current response is sent.
  private scheduleRefresh(): void {
    if (this.refreshTimer || this.disposed) return;
    this.refreshTimer = setTimeout(() => {
      this.refreshTimer = null;
      if (this.disposed) return;
      try {
        const db = this.historyConnection();
        const now = new Date();
        if (db) this.cache = this.collect(db, usageRange(CACHED_DAYS, now).since, now);
      } catch {
        // Keep serving the previous figures; the next read tries again.
      }
    }, 50);
    this.refreshTimer.unref?.();
  }

  private build(range: UsageRange, db: HistoryConnection | null, rows: UsageGroup[], now: Date, detail: boolean): UsageSummary {
    const { since, days, dayKeys } = range;
    const summaryRows = this.database.connection.prepare(`
      select date(occurred_at, 'localtime') as day, provider, model, project_id as projectId,
        sum(input_tokens) as inputTokens, sum(cache_read_tokens) as cacheReadTokens, sum(cache_write_tokens) as cacheWriteTokens,
        sum(cache_write_1h_tokens) as cacheWrite1hTokens, sum(output_tokens) as outputTokens, sum(reasoning_tokens) as reasoningTokens,
        count(*) as responses, sum(cost_usd) as reportedCost
      from auto_summary_usage where occurred_at >= ? group by day, provider, model, project_id
    `).all(since) as unknown as UsageGroup[];
    const summaryGroups = summaryRows.map(priceGroup);
    const autoSummaries = sumGroups(summaryGroups, () => 'all')[0]?.tokens ?? emptyTokens();
    const groups = [...rows.map(priceGroup), ...summaryGroups];
    const totals = sumGroups(groups, () => 'all')[0]?.tokens ?? emptyTokens();
    const daily = sumGroups(groups, (group) => `${group.day}\u0000${group.provider}`)
      .map(({ first, tokens }) => ({ day: first.day, provider: first.provider, ...tokens }))
      .sort((a, b) => a.day.localeCompare(b.day) || a.provider.localeCompare(b.provider));
    const models = sumGroups(groups, (group) => `${group.provider}\u0000${group.model}`)
      .map(({ first, tokens }) => ({ provider: first.provider, model: first.model, ...tokens }))
      .sort((a, b) => processed(b) - processed(a));
    const projectRows = sumGroups(groups, (group) => group.projectId ?? '')
      .map(({ first, tokens }) => ({ projectId: first.projectId, ...tokens }))
      .sort((a, b) => processed(b) - processed(a));
    const names = this.projectNames(projectRows.map((row) => row.projectId).filter((id): id is string => Boolean(id)));
    const projects = projectRows.map((row) => ({ ...row, name: row.projectId ? names.get(row.projectId) ?? null : null }));
    const limits = this.limits(db, now, detail);
    return { since, days, dayKeys, historyAvailable: Boolean(db), totals, autoSummaries, daily, models, projects, limits, plans: planValues(limits, this.planSettings()), skills: db ? this.skills(db, since) : [] };
  }

  private historyGroups(db: HistoryConnection, since: string): UsageGroup[] {
    // Days follow the server's local calendar, like the rest of the app.
    // OpenCode's claude-agent responses are also in Claude Code's transcript,
    // which has the real model and cache detail. That session's imported usage
    // replaces OpenCode's rows up to its newest response in the session's own
    // transcript (subagent files are read separately), and counts as
    // OpenCode usage in the OpenCode conversation's project. OpenCode stamps a
    // response when it starts and Claude when it is written, so a response
    // Claude has not recorded yet is newer than everything it has.
    // Without "materialized", SQLite rebuilds "replaced" inside the exclusion
    // check for every usage row, which took seconds on a large history.
    return db.prepare(`
      with replaced as materialized (
        select claude.id as conversationId, linked.claudeId, linked.projectId,
          (select max(occurred_at) from conversation_usage where conversation_usage.conversation_id = claude.id and subagent = 0) as coveredUntil
        from (
          select claude_session_id as claudeId, min(conversations.project_id) as projectId
          from conversation_usage join conversations on conversations.id = conversation_usage.conversation_id
          where claude_session_id is not null and conversations.provider = 'opencode'
          group by claude_session_id
        ) linked
        join conversations claude on claude.provider = 'claude' and claude.provider_conversation_id = linked.claudeId
        where exists (select 1 from conversation_usage where conversation_usage.conversation_id = claude.id)
      ),
      attributed as (
        select conversation_usage.*, case when replaced.conversationId is null then conversation_usage.provider else 'opencode' end as owner,
          case when replaced.conversationId is null then conversations.project_id else coalesce(replaced.projectId, conversations.project_id) end as projectId
        from conversation_usage join conversations on conversations.id = conversation_usage.conversation_id
        left join replaced on replaced.conversationId = conversation_usage.conversation_id
        where occurred_at >= ?
          and not (claude_session_id is not null and exists (select 1 from replaced where replaced.claudeId = conversation_usage.claude_session_id and conversation_usage.occurred_at <= replaced.coveredUntil))
      )
      select date(occurred_at, 'localtime') as day, owner as provider, model, projectId,
        sum(input_tokens) as inputTokens, sum(cache_read_tokens) as cacheReadTokens, sum(cache_write_tokens) as cacheWriteTokens,
        sum(cache_write_1h_tokens) as cacheWrite1hTokens, sum(output_tokens) as outputTokens, sum(reasoning_tokens) as reasoningTokens,
        count(*) as responses, sum(cost_usd) as reportedCost
      from attributed
      group by day, owner, model, projectId
    `).all(since) as unknown as UsageGroup[];
  }

  private limits(history: HistoryConnection | null, now: Date, detail: boolean): UsageLimit[] {
    type Observation = Pick<UsageLimit, 'harness' | 'label' | 'usedPercent' | 'resetsAt' | 'observedAt'>;
    const live = this.database.connection.prepare(`select harness, label, used_percent as usedPercent, resets_at as resetsAt, observed_at as observedAt from harness_rate_limits`).all() as unknown as Observation[];
    const recorded = history
      ? history.prepare(`select provider as harness, label, used_percent as usedPercent, resets_at as resetsAt, observed_at as observedAt from provider_rate_limits`).all() as unknown as Observation[]
      : [];
    const readings = this.readings(history, now);
    const marker = history ? this.marker(history) : 0;
    const newest = new Map<string, Observation>();
    for (const limit of [...live, ...recorded]) {
      const key = `${limit.harness}\u0000${limit.label}`;
      const current = newest.get(key);
      if (!current || limit.observedAt > current.observedAt) newest.set(key, limit);
    }
    return [...newest.values()]
      .map((limit) => {
        const expired = Boolean(limit.resetsAt && Date.parse(limit.resetsAt) <= now.getTime());
        const windowReadings = readings.get(`${limit.harness}\u0000${limit.label}`) ?? [];
        const pace = expired ? null : usagePace(limit, windowReadings, now);
        const windowHistory = this.windowHistory(history, { ...limit, expired }, windowReadings, marker, now, detail);
        return { ...limit, expired, projectedPercent: pace?.projectedPercent ?? null, exhaustsAt: pace?.exhaustsAt ?? null, history: windowHistory };
      })
      // A quota not seen for a week, such as one for a retired model, is dropped once it has reset.
      .filter((limit) => !limit.expired || now.getTime() - Date.parse(limit.observedAt) < STALE_LIMIT_MS)
      .filter((limit) => !HIDDEN_LIMITS.has(`${limit.harness}\u0000${limit.label}`))
      .sort((a, b) => a.harness.localeCompare(b.harness) || windowOrder(a.label) - windowOrder(b.label) || a.label.localeCompare(b.label));
  }

  private windowHistory(history: HistoryConnection | null, limit: Omit<UsageLimit, 'projectedPercent' | 'exhaustsAt' | 'history'>, readings: UsageReading[], marker: number, now: Date, detail: boolean): QuotaWindowHistory | null {
    const key = `${limit.harness}\u0000${limit.label}\u0000${detail}`;
    const signature = [marker, modelPricesVersion(), limit.resetsAt, limit.expired, limit.observedAt, readings.length, readings.reduce((latest, reading) => reading.observedAt > latest ? reading.observedAt : latest, '')].join('\u0000');
    const cached = this.windowHistories.get(key);
    if (cached?.signature === signature && now.getTime() - cached.computedAt < MAX_CACHE_AGE_MS) return cached.value;
    const value = this.attribution.history(history, limit, [...readings, limit], windowMinutes(limit.label), now, detail);
    this.windowHistories.set(key, { signature, computedAt: now.getTime(), value });
    return value;
  }

  // Recent changes in each window's usage, from live sessions and transcripts.
  private readings(history: HistoryConnection | null, now: Date): Map<string, UsageReading[]> {
    const since = new Date(now.getTime() - RATE_LIMIT_READING_RETENTION_MS).toISOString();
    const rows = this.database.connection.prepare(`select harness, label, used_percent as usedPercent, observed_at as observedAt from harness_rate_limit_readings where observed_at >= ?`).all(since) as Array<UsageReading & { harness: string; label: string }>;
    if (history && history.prepare(`select 1 from sqlite_master where type = 'table' and name = 'provider_rate_limit_readings'`).get()) {
      rows.push(...history.prepare(`select provider as harness, label, used_percent as usedPercent, observed_at as observedAt from provider_rate_limit_readings where observed_at >= ?`).all(since) as Array<UsageReading & { harness: string; label: string }>);
    }
    const byWindow = new Map<string, UsageReading[]>();
    for (const row of rows) {
      const key = `${row.harness}\u0000${row.label}`;
      (byWindow.get(key) ?? byWindow.set(key, []).get(key)!).push({ usedPercent: row.usedPercent, observedAt: row.observedAt });
    }
    return byWindow;
  }

  // Skills with the same name count together across harnesses.
  private skills(db: HistoryConnection, since: string): UsageSkill[] {
    const rows = db.prepare(`
      select skill as name, sum(invoked_by = 'agent') as agentUses, sum(invoked_by = 'user') as userUses,
        group_concat(distinct provider) as providers, max(occurred_at) as lastUsedAt
      from conversation_skill_uses where occurred_at >= ?
      group by skill order by count(*) desc, skill
    `).all(since) as Array<Omit<UsageSkill, 'providers'> & { providers: string }>;
    return rows.map((row) => ({ ...row, providers: row.providers.split(',').sort() }));
  }

  private projectNames(ids: string[]): Map<string, string> {
    if (!ids.length) return new Map();
    const rows = this.database.connection.prepare(`select id, name from projects where id in (${ids.map(() => '?').join(', ')})`).all(...ids) as Array<{ id: string; name: string }>;
    return new Map(rows.map((row) => [row.id, row.name]));
  }

  // The worker migrates history.db in the background, so the usage tables
  // may not exist yet when the main process reads it.
  private historyConnection(): HistoryConnection | null {
    if (!this.history?.ensureAvailable()) return null;
    const db = this.history.connection;
    const tables = db.prepare(`select count(*) as count from sqlite_master where type = 'table' and name in ('conversation_usage', 'provider_rate_limits', 'conversation_skill_uses')`).get() as { count: number };
    if (tables.count !== 3) return null;
    return db.prepare(`select 1 from pragma_table_info('conversation_usage') where name = 'claude_session_id'`).get() ? db : null;
  }
}

// Backtested on five weeks of Codex weekly windows: the pace over the last
// seventh of a window (a day of a week) predicted the reset figure best, and
// no pace was reliable in a window's first quarter.
export function usagePace(limit: Pick<UsageLimit, 'label' | 'usedPercent' | 'resetsAt' | 'observedAt'>, readings: UsageReading[], now: Date): { projectedPercent: number; exhaustsAt: string | null } | null {
  const minutes = windowMinutes(limit.label);
  if (!minutes || !limit.resetsAt || limit.usedPercent >= 100) return null;
  const length = minutes * 60_000;
  const time = now.getTime();
  const reset = Date.parse(limit.resetsAt);
  const start = reset - length;
  const lookback = length / 7;
  if (time >= reset || time - start < length / 4) return null;
  // No reading for a whole lookback says nothing about the current pace.
  if (time - Date.parse(limit.observedAt) > lookback) return null;
  const from = time - lookback;
  const seen = [...readings, limit]
    .map((reading) => ({ usedPercent: reading.usedPercent, at: Date.parse(reading.observedAt) }))
    .filter((reading) => reading.at >= start && reading.at <= time)
    .sort((a, b) => a.at - b.at);
  // Usage holds steady between readings, so the last one before the lookback
  // gives its starting figure. Without one, the earliest reading will do if
  // it covers enough of the lookback.
  const before = seen.filter((reading) => reading.at <= from).at(-1);
  const anchor = before ? { usedPercent: before.usedPercent, at: from } : seen[0];
  if (!anchor || time - anchor.at < lookback / 2) return null;
  const rate = Math.max(0, (limit.usedPercent - anchor.usedPercent) / (time - anchor.at));
  const projectedPercent = limit.usedPercent + rate * (reset - time);
  if (projectedPercent < 100) return { projectedPercent, exhaustsAt: null };
  return { projectedPercent: 100, exhaustsAt: new Date(time + (100 - limit.usedPercent) / rate).toISOString() };
}

function windowMinutes(label: string): number | null {
  if (label.includes('5h') || label.includes('five_hour')) return 300;
  if (label.includes('Weekly') || label.includes('seven_day')) return 10_080;
  const minutes = /(\d+)m limit/.exec(label);
  return minutes ? Number(minutes[1]) : null;
}

function windowOrder(label: string): number {
  if (label.includes('5h')) return 0;
  if (label.includes('Weekly')) return 1;
  return 2;
}

function emptyTokens(): UsageTokens {
  return { inputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0, outputTokens: 0, reasoningTokens: 0, responses: 0, costUsd: 0, unpricedTokens: 0 };
}

function processed(tokens: UsageTokens): number {
  return tokens.inputTokens + tokens.cacheWriteTokens + tokens.outputTokens;
}

// List prices win: OpenCode reports $0 for models billed to a subscription.
function priceGroup(group: UsageGroup): PricedGroup {
  const price = modelPrice(group.model);
  if (price) return { ...group, costUsd: apiCost(price, group), unpricedTokens: 0 };
  if (group.reportedCost !== null) return { ...group, costUsd: group.reportedCost, unpricedTokens: 0 };
  return { ...group, costUsd: 0, unpricedTokens: group.inputTokens + group.cacheWriteTokens + group.outputTokens };
}

function sumGroups(groups: PricedGroup[], keyOf: (group: PricedGroup) => string): Array<{ first: PricedGroup; tokens: UsageTokens }> {
  const sums = new Map<string, { first: PricedGroup; tokens: UsageTokens }>();
  for (const group of groups) {
    const key = keyOf(group);
    const entry = sums.get(key) ?? { first: group, tokens: emptyTokens() };
    const tokens = entry.tokens;
    tokens.inputTokens += group.inputTokens;
    tokens.cacheReadTokens += group.cacheReadTokens;
    tokens.cacheWriteTokens += group.cacheWriteTokens;
    tokens.outputTokens += group.outputTokens;
    tokens.reasoningTokens += group.reasoningTokens;
    tokens.responses += group.responses;
    tokens.costUsd += group.costUsd;
    tokens.unpricedTokens += group.unpricedTokens;
    sums.set(key, entry);
  }
  return [...sums.values()];
}
