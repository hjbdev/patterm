import type { DatabaseService } from './DatabaseService';
import type { RaiseNotificationInput } from './NotificationService';
import type { QuotaThread } from './QuotaAttribution';
import type { UsageLimit, UsageService } from './UsageService';
import type { UsagePlanSettings } from './UsagePlanSettings';

interface Options {
  database: DatabaseService;
  usage: Pick<UsageService, 'currentLimits'>;
  settings: () => Pick<UsagePlanSettings, 'runawayAlerts'>;
  raise: (input: RaiseNotificationInput) => Promise<unknown>;
  now?: () => number;
  intervalMs?: number;
}

const CHECK_INTERVAL_MS = 10 * 60_000;
// Weekly windows only: a 5-hour window is meant to be used up quickly.
const MIN_WINDOW_MINUTES = 24 * 60;
// A thread that takes five points of a week in an hour would use the whole
// window in under a day.
const BURST_PERCENT = 5;
// A thread still going after hours, with a real share of the window. On
// 28 November this flagged a routine that went on to use 37% of the Codex
// week six hours in, at 7%, a day before it stopped.
const LONG_RUN_MS = 6 * 60 * 60_000;
const LONG_RUN_PERCENT = 5;
const STILL_RUNNING_MS = 30 * 60_000;

const NAMES: Record<string, string> = { claude: 'Claude', codex: 'Codex', agy: 'Antigravity' };

// Tells the user once per thread and window when one thread is burning a
// weekly quota. History imports land within a minute or two of each
// response, so a check every ten minutes sees a burst while it runs.
export class UsageAlertService {
  private timer: ReturnType<typeof setInterval> | null = null;
  private running = false;
  private readonly now: () => number;

  constructor(private readonly options: Options) {
    this.now = options.now ?? Date.now;
  }

  start(): void {
    if (this.timer) return;
    this.timer = setInterval(() => void this.check(), this.options.intervalMs ?? CHECK_INTERVAL_MS);
    this.timer.unref?.();
  }

  dispose(): void {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }

  async check(): Promise<number> {
    if (this.running || !this.options.settings().runawayAlerts) return 0;
    this.running = true;
    let raised = 0;
    try {
      const now = this.now();
      for (const limit of this.options.usage.currentLimits(new Date(now))) {
        const history = limit.history;
        if (!history?.attribution || history.lengthMinutes < MIN_WINDOW_MINUTES) continue;
        for (const thread of history.attribution.threads) {
          const reason = runaway(thread, now);
          if (!reason) continue;
          const dedupeKey = `usage-runaway:${limit.harness}:${limit.label}:${history.start}:${thread.conversationId}`;
          if (this.options.database.connection.prepare('select 1 from notifications where dedupe_key = ? limit 1').get(dedupeKey)) continue;
          await this.options.raise({
            source: 'system', kind: 'attention', urgency: 'normal', dedupeKey,
            projectId: thread.projectId && this.options.database.connection.prepare('select 1 from projects where id = ?').get(thread.projectId) ? thread.projectId : null,
            title: `${thread.title?.trim() || 'A thread'} is using ${NAMES[limit.harness] ?? limit.harness} quota fast`,
            body: describe(limit, thread, reason, now)
          });
          raised++;
        }
      }
    } finally {
      this.running = false;
    }
    return raised;
  }
}

function runaway(thread: QuotaThread, now: number): 'burst' | 'long' | null {
  if (thread.lastHourPercent >= BURST_PERCENT) return 'burst';
  if (!thread.firstUsedAt || !thread.lastUsedAt) return null;
  const last = Date.parse(thread.lastUsedAt);
  if (thread.percent >= LONG_RUN_PERCENT && now - last <= STILL_RUNNING_MS && last - Date.parse(thread.firstUsedAt) >= LONG_RUN_MS) return 'long';
  return null;
}

function describe(limit: UsageLimit, thread: QuotaThread, reason: 'burst' | 'long', now: number): string {
  // Such as "Codex weekly window" or "Antigravity Gemini Models · weekly window".
  const window = `${NAMES[limit.harness] ?? limit.harness} ${limit.label.replace(/ limit$/, '').replace(/\bWeekly\b/, 'weekly')} window`;
  const hours = thread.firstUsedAt ? Math.round((now - Date.parse(thread.firstUsedAt)) / 3_600_000) : 0;
  const since = hours >= 1 ? `, and ${Math.round(thread.percent)}% since it started ${hours} ${hours === 1 ? 'hour' : 'hours'} ago` : '';
  const lead = reason === 'burst'
    ? `It used about ${Math.round(thread.lastHourPercent)}% of the ${window} in the last hour${since}.`
    : `It is still running after ${hours} hours and has used about ${Math.round(thread.percent)}% of the ${window}.`;
  return `${lead} These figures are estimates. The Usage page shows what used each window.`;
}
