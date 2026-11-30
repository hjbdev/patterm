import type { DatabaseService } from './DatabaseService';
import type { HistoryDatabaseService } from './HistoryDatabaseService';
import { apiCost, isFreeModel, modelPrice, type PricedTokens } from './ModelPrices';

type HistoryConnection = HistoryDatabaseService['connection'];

export interface QuotaPoint {
  at: string;
  usedPercent: number;
}

export interface QuotaThread {
  // The conversation at the root of the thread: subagents and Codex's
  // automatic reviews count with the conversation that started them.
  conversationId: string;
  projectId: string | null;
  title: string | null;
  provider: string;
  kind: 'routine' | 'bot' | 'assistant' | null;
  // The routine's or bot's name.
  kindName: string | null;
  // Estimated points of the window this thread used.
  percent: number;
  // What its usage in the window would cost at API prices.
  costUsd: number;
  responses: number;
  // Codex automatic review checks, which do not count towards ChatGPT plan limits.
  freeResponses: number;
  // Points shared to it by rises in the last hour.
  lastHourPercent: number;
  // Its first and latest usage in the window.
  firstUsedAt: string | null;
  lastUsedAt: string | null;
}

export interface QuotaAttribution {
  // The usage this window counts, such as "Codex, and GPT models in OpenCode".
  pool: string;
  threads: QuotaThread[];
  // Points shared by threads below the top ones.
  otherPercent: number;
  otherThreads: number;
  // Points with no usage in Patterm's history, such as from a provider's own apps.
  unseenPercent: number;
  // Every rise in the window, shared out: the sum of the shares above.
  attributedPercent: number;
  // API-price value of the usage up to the latest rise, and the points that
  // priced usage accounts for, for what a point of this window is worth.
  valueUsd: number;
  valuePoints: number;
  // Cumulative points per top thread at each point of the window, then
  // other threads, then unseen usage. Left out for agents.
  cumulative?: number[][];
}

export interface QuotaWindowHistory {
  start: string;
  lengthMinutes: number;
  // The running highest reading in the window, at each rise.
  points: QuotaPoint[];
  previous: { start: string; end: string; points: QuotaPoint[] } | null;
  // The highest reading in the previous window, so what it left unused.
  previousPeak: number | null;
  attribution: QuotaAttribution | null;
  // API-price value per point over this window and the previous one.
  valuePerPointUsd: number | null;
}

export interface QuotaReading {
  usedPercent: number;
  observedAt: string;
}

interface Pool {
  name: string;
  providers: string[];
  counts(provider: string, model: string | null): boolean;
}

interface UsageBucket {
  conversationId: string;
  provider: string;
  model: string | null;
  occurredAt: string;
  inputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  cacheWrite1hTokens: number;
  outputTokens: number;
  responses: number;
}

interface WeightedUsage {
  at: number;
  root: string;
  weight: number;
}

interface ConversationRow {
  id: string;
  provider: string;
  providerConversationId: string | null;
  projectId: string | null;
  sessionId: string | null;
  title: string | null;
  parentId: string | null;
}

const TOP_THREADS = 6;
// Sessions report quota out of order, and a session can repeat a figure
// several points old. A reset, such as a banked one, falls to half the
// highest figure or less and stays there.
const RESET_DROP = 2.5;
const RESET_SETTLE_MS = 60 * 60_000;
// A rise whose interval holds less than this share of the usage a point
// normally takes, such as one seconds after the rise before it, is shared
// across the usage just before and after it instead.
const MIN_INTERVAL_SHARE = 0.1;
const BORROW_BEFORE_MS = 15 * 60_000;
const BORROW_AFTER_MS = 2 * 60_000;
const UNSEEN = '\u0000unseen';

// Where each window's usage comes from. Quotas are account-wide, so these
// are assumptions: OpenCode's GPT models are taken to use the same ChatGPT
// account as Codex, and Antigravity's usage without a model is taken to be Gemini.
export function quotaPool(harness: string, label: string): Pool | null {
  const plain = label === 'Weekly limit' || label === '5h limit';
  if (harness === 'codex' && plain) {
    return { name: 'Codex, and GPT models in OpenCode', providers: ['codex', 'opencode'], counts: (provider, model) => provider === 'codex' || Boolean(model?.startsWith('gpt-')) };
  }
  if (harness === 'claude' && plain) return { name: 'Claude Code', providers: ['claude'], counts: () => true };
  if (harness === 'agy' && label.startsWith('Gemini Models')) {
    return { name: 'Antigravity Gemini models', providers: ['agy'], counts: (_provider, model) => !model || model.startsWith('gemini') };
  }
  if (harness === 'agy' && label.startsWith('Claude and GPT models')) {
    return { name: 'Antigravity Claude and GPT models', providers: ['agy'], counts: (_provider, model) => Boolean(model && (model.startsWith('claude') || model.startsWith('gpt'))) };
  }
  return null;
}

type Reading = { usedPercent: number; at: number };

// Readings must be sorted by time.
function isReset(readings: Reading[], index: number, highest: number): boolean {
  const reading = readings[index]!;
  if (reading.usedPercent > highest / 2 || reading.usedPercent >= highest - RESET_DROP) return false;
  for (let next = index + 1; next < readings.length && readings[next]!.at <= reading.at + RESET_SETTLE_MS; next++) {
    if (readings[next]!.usedPercent >= highest - RESET_DROP) return false;
  }
  return true;
}

// The running highest reading from a window's start, one point per rise.
// A reset within the range starts again from the reading after the drop.
export function windowPoints(readings: Reading[], start: number, end: number): Reading[] {
  const points = [{ usedPercent: 0, at: start }];
  let highest = 0;
  readings.forEach((reading, index) => {
    if (reading.at < start || reading.at > end) return;
    if (reading.usedPercent > highest || isReset(readings, index, highest)) {
      highest = reading.usedPercent;
      points.push({ usedPercent: reading.usedPercent, at: reading.at });
    }
  });
  return points;
}

// The previous window ends where this one starts, and starts a window's
// length before, or at a reset within that span.
export function previousWindowStart(readings: Reading[], start: number, length: number): number {
  let from = start - length;
  let highest = 0;
  readings.forEach((reading, index) => {
    if (reading.at < start - length || reading.at >= start) return;
    if (isReset(readings, index, highest)) {
      from = reading.at;
      highest = reading.usedPercent;
    } else highest = Math.max(highest, reading.usedPercent);
  });
  return from;
}

// Shares each rise across the usage since the rise before it, weighted by
// API price, so the shares add up to the observed figure. A rise with too
// little usage behind it, such as one seconds after another, is shared across
// the usage around the rise itself rather than splitting noise. With no usage
// near it, the rise is unseen: usage outside Patterm's history.
export function allocate(points: Reading[], usage: WeightedUsage[]): { totals: Map<string, number>; steps: Array<Map<string, number>> } {
  const intervals: Array<{ delta: number; bucket: Map<string, number>; weight: number }> = [];
  let index = 0;
  const sorted = [...usage].sort((a, b) => a.at - b.at);
  for (let step = 1; step < points.length; step++) {
    const bucket = new Map<string, number>();
    let weight = 0;
    while (index < sorted.length && sorted[index]!.at <= points[step]!.at) {
      const row = sorted[index++]!;
      if (row.at > points[step - 1]!.at) {
        bucket.set(row.root, (bucket.get(row.root) ?? 0) + row.weight);
        weight += row.weight;
      }
    }
    // After a reset the reading itself is the new baseline, not a rise.
    const delta = Math.max(0, points[step]!.usedPercent - points[step - 1]!.usedPercent);
    intervals.push({ delta, bucket, weight });
  }
  const totalDelta = intervals.reduce((sum, interval) => sum + interval.delta, 0);
  const totalWeight = intervals.reduce((sum, interval) => sum + interval.weight, 0);
  const perPoint = totalDelta ? totalWeight / totalDelta : 0;
  const totals = new Map<string, number>();
  const steps: Array<Map<string, number>> = [];
  intervals.forEach((interval, position) => {
    const shares = new Map<string, number>();
    steps.push(shares);
    if (!interval.delta) return;
    let merged = interval.bucket;
    let weight = interval.weight;
    if (weight < interval.delta * perPoint * MIN_INTERVAL_SHARE) {
      const at = points[position + 1]!.at;
      merged = new Map();
      weight = 0;
      for (const row of sorted) {
        if (row.at <= at - BORROW_BEFORE_MS || row.at > at + BORROW_AFTER_MS) continue;
        merged.set(row.root, (merged.get(row.root) ?? 0) + row.weight);
        weight += row.weight;
      }
    }
    if (!weight) merged = new Map([[UNSEEN, 1]]);
    const sum = weight || 1;
    for (const [root, value] of merged) {
      const share = interval.delta * value / sum;
      shares.set(root, share);
      totals.set(root, (totals.get(root) ?? 0) + share);
    }
  });
  return { totals, steps };
}

// The weight a response's tokens carry: their API price, or a typical
// price shape for models without one. Free models carry none.
function usageWeight(bucket: PricedTokens & { model: string | null }): number {
  if (isFreeModel(bucket.model)) return 0;
  const price = modelPrice(bucket.model);
  if (price) return apiCost(price, bucket);
  return (bucket.inputTokens + 0.1 * bucket.cacheReadTokens + 1.25 * bucket.cacheWriteTokens + 8 * bucket.outputTokens) / 1_000_000;
}

function bucketCost(bucket: PricedTokens & { model: string | null }): number {
  const price = modelPrice(bucket.model);
  return price ? apiCost(price, bucket) : 0;
}

export class QuotaAttributionService {
  constructor(private readonly database: DatabaseService, private readonly botNames: () => Map<string, string> = () => new Map()) {}

  // History for every live window whose length is known.
  history(db: HistoryConnection | null, limit: { harness: string; label: string; resetsAt: string | null; expired: boolean }, readings: QuotaReading[], lengthMinutes: number | null, now: Date, detail: boolean): QuotaWindowHistory | null {
    if (!lengthMinutes || !limit.resetsAt || limit.expired) return null;
    const length = lengthMinutes * 60_000;
    const start = Date.parse(limit.resetsAt) - length;
    if (!Number.isFinite(start) || start > now.getTime() || now.getTime() - start > length) return null;
    const sorted = readings.map((reading) => ({ usedPercent: reading.usedPercent, at: Date.parse(reading.observedAt) })).filter((reading) => Number.isFinite(reading.at)).sort((a, b) => a.at - b.at);
    const points = windowPoints(sorted, start, now.getTime());
    const iso = (list: Reading[]) => list.map((point) => ({ at: new Date(point.at).toISOString(), usedPercent: point.usedPercent }));
    const from = previousWindowStart(sorted, start, length);
    const earlier = windowPoints(sorted, from, start - 1);
    const previous = detail && earlier.length > 1 ? { start: new Date(from).toISOString(), end: new Date(start).toISOString(), points: iso(earlier) } : null;
    const previousPeak = earlier.length > 1 ? Math.max(...earlier.map((point) => point.usedPercent)) : null;
    const pool = quotaPool(limit.harness, limit.label);
    const attribution = db && pool ? this.attribute(db, pool, points, now, detail) : null;
    let valuePerPointUsd: number | null = null;
    if (db && pool && attribution) {
      const before = previousPeak ? this.poolValue(db, pool, from, earlier.at(-1)!.at) : { valueUsd: 0, pricedShare: 0 };
      const value = attribution.valueUsd + before.valueUsd;
      const pointsWithUsage = attribution.valuePoints + (previousPeak ?? 0) * before.pricedShare;
      // A few points say little about what the next ones are worth.
      if (pointsWithUsage >= 5 && value > 0) valuePerPointUsd = value / pointsWithUsage;
    }
    return { start: new Date(start).toISOString(), lengthMinutes, points: iso(points), previous, previousPeak, attribution, valuePerPointUsd };
  }

  // What a span of the pool's usage would cost at API prices, and the share
  // of its weight that has a price.
  private poolValue(db: HistoryConnection, pool: Pool, from: number, to: number): { valueUsd: number; pricedShare: number } {
    const rows = db.prepare(`
      select provider, model, sum(input_tokens) as inputTokens, sum(cache_read_tokens) as cacheReadTokens, sum(cache_write_tokens) as cacheWriteTokens,
        sum(cache_write_1h_tokens) as cacheWrite1hTokens, sum(output_tokens) as outputTokens
      from conversation_usage
      where occurred_at > ? and occurred_at <= ? and provider in (${pool.providers.map(() => '?').join(', ')})
      group by provider, model
    `).all(new Date(from).toISOString(), new Date(to).toISOString(), ...pool.providers) as unknown as Array<PricedTokens & { provider: string; model: string | null }>;
    let valueUsd = 0;
    let priced = 0;
    let total = 0;
    for (const row of rows.filter((item) => pool.counts(item.provider, item.model) && !isFreeModel(item.model))) {
      const weight = usageWeight(row);
      total += weight;
      if (modelPrice(row.model)) {
        valueUsd += bucketCost(row);
        priced += weight;
      }
    }
    return { valueUsd, pricedShare: total ? priced / total : 0 };
  }

  private attribute(db: HistoryConnection, pool: Pool, points: Reading[], now: Date, detail: boolean): QuotaAttribution {
    const from = new Date(points[0]!.at).toISOString();
    const buckets = (db.prepare(`
      select conversation_id as conversationId, provider, model, occurred_at as occurredAt,
        sum(input_tokens) as inputTokens, sum(cache_read_tokens) as cacheReadTokens, sum(cache_write_tokens) as cacheWriteTokens,
        sum(cache_write_1h_tokens) as cacheWrite1hTokens, sum(output_tokens) as outputTokens, count(*) as responses
      from conversation_usage
      where occurred_at >= ? and occurred_at <= ? and provider in (${pool.providers.map(() => '?').join(', ')})
      group by conversation_id, provider, model, occurred_at
    `).all(from, now.toISOString(), ...pool.providers) as unknown as UsageBucket[]).filter((bucket) => pool.counts(bucket.provider, bucket.model));
    const roots = this.roots(db, [...new Set(buckets.map((bucket) => bucket.conversationId))]);
    const weighted: WeightedUsage[] = [];
    type Stat = Pick<QuotaThread, 'costUsd' | 'responses' | 'freeResponses'> & { first: number; last: number };
    const stats = new Map<string, Stat>();
    const lastRise = points.at(-1)!.at;
    let valueUsd = 0;
    let pricedWeight = 0;
    let valueWeight = 0;
    for (const bucket of buckets) {
      const root = roots.get(bucket.conversationId)?.id ?? bucket.conversationId;
      // A response and the quota reading it brought share a timestamp, so
      // usage at a rise's own time counts towards that rise.
      const at = Date.parse(bucket.occurredAt);
      const stat = stats.get(root) ?? stats.set(root, { costUsd: 0, responses: 0, freeResponses: 0, first: at, last: at }).get(root)!;
      stat.first = Math.min(stat.first, at);
      stat.last = Math.max(stat.last, at);
      if (isFreeModel(bucket.model)) {
        stat.freeResponses += bucket.responses;
        continue;
      }
      const cost = bucketCost(bucket);
      stat.costUsd += cost;
      stat.responses += bucket.responses;
      const weight = usageWeight(bucket);
      if (at <= lastRise) {
        valueUsd += cost;
        valueWeight += weight;
        if (modelPrice(bucket.model)) pricedWeight += weight;
      }
      weighted.push({ at, root, weight });
    }
    const { totals, steps } = allocate(points, weighted);
    const hourAgo = now.getTime() - 60 * 60_000;
    const lastHour = new Map<string, number>();
    steps.forEach((shares, index) => {
      if (points[index + 1]!.at < hourAgo) return;
      for (const [root, share] of shares) lastHour.set(root, (lastHour.get(root) ?? 0) + share);
    });
    const unseenPercent = totals.get(UNSEEN) ?? 0;
    totals.delete(UNSEEN);
    const ranked = [...totals.entries()].sort((a, b) => b[1] - a[1]);
    const top = ranked.slice(0, TOP_THREADS).filter(([, percent]) => percent >= 0.05);
    const topIds = new Set(top.map(([id]) => id));
    const rest = ranked.filter(([id]) => !topIds.has(id));
    const labels = this.labels(db, top.map(([id]) => id), roots);
    const threads = top.map(([id, percent]) => {
      const { first, last, ...stat } = stats.get(id) ?? { costUsd: 0, responses: 0, freeResponses: 0, first: NaN, last: NaN };
      const iso = (at: number) => Number.isFinite(at) ? new Date(at).toISOString() : null;
      return { ...labels.get(id)!, percent, ...stat, lastHourPercent: lastHour.get(id) ?? 0, firstUsedAt: iso(first), lastUsedAt: iso(last) };
    });
    const attributedPercent = [...totals.values()].reduce((sum, value) => sum + value, 0) + unseenPercent;
    const result: QuotaAttribution = {
      pool: pool.name, threads, attributedPercent, unseenPercent, valueUsd, valuePoints: (attributedPercent - unseenPercent) * (valueWeight ? pricedWeight / valueWeight : 0),
      otherPercent: rest.reduce((sum, [, percent]) => sum + percent, 0), otherThreads: rest.length
    };
    if (detail) {
      const running = new Array<number>(threads.length + 2).fill(0);
      const positions = new Map(threads.map((thread, position) => [thread.conversationId, position]));
      result.cumulative = [running.slice()];
      for (const shares of steps) {
        for (const [root, share] of shares) {
          const position = root === UNSEEN ? threads.length + 1 : positions.get(root) ?? threads.length;
          running[position] = running[position]! + share;
        }
        result.cumulative.push(running.map((value) => Math.round(value * 100) / 100));
      }
    }
    return result;
  }

  // Each conversation's root: Codex subagents and reviews name their parent
  // thread, OpenCode subagents their parent session, and Claude sessions run
  // through OpenCode count with the OpenCode conversation.
  private roots(db: HistoryConnection, ids: string[]): Map<string, ConversationRow> {
    const columns = `id, provider, provider_conversation_id as providerConversationId, project_id as projectId, session_id as sessionId,
      coalesce(session_title, title) as title,
      case provider when 'codex' then json_extract(metadata, '$.parentThreadId') when 'opencode' then json_extract(metadata, '$.parentId') end as parentId`;
    const byId = new Map<string, ConversationRow>();
    const external = new Map<string, ConversationRow | null>();
    const remember = (row: ConversationRow) => {
      byId.set(row.id, row);
      if (row.providerConversationId) external.set(`${row.provider}\u0000${row.providerConversationId}`, row);
    };
    for (let offset = 0; offset < ids.length; offset += 500) {
      const chunk = ids.slice(offset, offset + 500);
      for (const row of db.prepare(`select ${columns} from conversations where id in (${chunk.map(() => '?').join(', ')})`).all(...chunk) as unknown as ConversationRow[]) remember(row);
    }
    const byExternal = db.prepare(`select ${columns} from conversations where provider = ? and provider_conversation_id = ?`);
    const byConversation = db.prepare(`select ${columns} from conversations where id = ?`);
    const viaOpenCode = db.prepare(`select conversation_id as id from conversation_usage where claude_session_id = ? and provider = 'opencode' limit 1`);
    const find = (provider: string, externalId: string): ConversationRow | null => {
      const key = `${provider}\u0000${externalId}`;
      if (!external.has(key)) {
        const row = byExternal.get(provider, externalId) as unknown as ConversationRow | undefined;
        if (row) remember(row);
        else external.set(key, null);
      }
      return external.get(key) ?? null;
    };
    const parentOf = (row: ConversationRow): ConversationRow | null => {
      if (row.parentId) return find(row.provider, row.parentId);
      if (row.provider === 'claude' && row.providerConversationId) {
        const linked = viaOpenCode.get(row.providerConversationId) as { id: string } | undefined;
        if (!linked) return null;
        if (!byId.has(linked.id)) {
          const found = byConversation.get(linked.id) as unknown as ConversationRow | undefined;
          if (found) remember(found);
        }
        return byId.get(linked.id) ?? null;
      }
      return null;
    };
    const roots = new Map<string, ConversationRow>();
    for (const id of ids) {
      let current = byId.get(id);
      if (!current) continue;
      const seen = new Set([current.id]);
      for (let parent = parentOf(current); parent && !seen.has(parent.id); parent = parentOf(current)) {
        seen.add(parent.id);
        current = parent;
      }
      roots.set(id, current);
    }
    return roots;
  }

  private labels(db: HistoryConnection, ids: string[], roots: Map<string, ConversationRow>): Map<string, Omit<QuotaThread, 'percent' | 'costUsd' | 'responses' | 'freeResponses' | 'lastHourPercent' | 'firstUsedAt' | 'lastUsedAt'>> {
    const rows = new Map<string, ConversationRow>();
    for (const root of roots.values()) rows.set(root.id, root);
    const missing = ids.filter((id) => !rows.has(id));
    if (missing.length) {
      for (const row of db.prepare(`select id, provider, project_id as projectId, session_id as sessionId, coalesce(session_title, title) as title from conversations where id in (${missing.map(() => '?').join(', ')})`).all(...missing) as unknown as ConversationRow[]) rows.set(row.id, row);
    }
    const sessionIds = [...new Set(ids.map((id) => rows.get(id)?.sessionId).filter((id): id is string => Boolean(id)))];
    const sessions = new Map<string, { title: string | null; role: string; botId: string | null; routine: string | null }>();
    if (sessionIds.length) {
      const found = this.database.connection.prepare(`
        select sessions.id, sessions.title, sessions.session_role as role, sessions.bot_id as botId,
          (select routines.name from routine_runs join routines on routines.id = routine_runs.routine_id where routine_runs.session_id = sessions.id limit 1) as routine
        from sessions where sessions.id in (${sessionIds.map(() => '?').join(', ')})
      `).all(...sessionIds) as Array<{ id: string; title: string | null; role: string; botId: string | null; routine: string | null }>;
      for (const session of found) sessions.set(session.id, session);
    }
    const bots = sessions.size ? this.botNames() : new Map<string, string>();
    const labels = new Map<string, Omit<QuotaThread, 'percent' | 'costUsd' | 'responses' | 'freeResponses' | 'lastHourPercent' | 'firstUsedAt' | 'lastUsedAt'>>();
    for (const id of ids) {
      const row = rows.get(id);
      const session = row?.sessionId ? sessions.get(row.sessionId) : undefined;
      const kind: QuotaThread['kind'] = session?.routine || session?.role === 'routine' ? 'routine' : session?.role === 'assistant' || session?.botId === 'assistant' ? 'assistant' : session?.botId ? 'bot' : null;
      const kindName = kind === 'routine' ? session?.routine ?? null : kind === 'bot' ? bots.get(session!.botId!) ?? null : kind === 'assistant' ? bots.get('assistant') ?? 'Assistant' : null;
      labels.set(id, { conversationId: id, projectId: row?.projectId ?? null, title: session?.title ?? row?.title ?? null, provider: row?.provider ?? 'unknown', kind, kindName });
    }
    return labels;
  }
}
