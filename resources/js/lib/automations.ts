import { automationsApi } from '../api/client';
import type {
  AutomationAction,
  AutomationCreate,
  AutomationLogQuery,
  AutomationOutcome,
  AutomationRecord,
  AutomationRunRecord,
  AutomationStatus,
  AutomationTarget,
  AutomationTrigger,
  AutomationUpdate
} from '../api/generated/automations';
import { useWorkbench } from '../Composables/useWorkbench';
import { harnessLabel } from './harnesses';
import { formatRunDay, formatRunTime, formatRunWhen, ROUTINE_HARNESSES } from './routines';
import { topicChanged, topicRead } from './serverQuery';

export type {
  AutomationAction,
  AutomationCreate,
  AutomationLogQuery,
  AutomationOutcome,
  AutomationRecord,
  AutomationRunRecord,
  AutomationStatus,
  AutomationTarget,
  AutomationTrigger,
  AutomationUpdate
};
export { formatRunDay, formatRunTime, formatRunWhen, ROUTINE_HARNESSES };

function readTopic<T>(key: string, args: Record<string, unknown>, host: string | null | undefined, read: (h?: string) => Promise<T>): Promise<T> {
  if (host) return read(host);
  return topicRead('routines', ['automations', key, args, useWorkbench().revision.value], () => read());
}

function writeTopic<T>(host: string | null | undefined, write: (h?: string) => Promise<T>): Promise<T> {
  if (host) return write(host);
  return write().then((result) => {
    topicChanged('routines');
    return result;
  });
}

export function listAutomations(host?: string | null): Promise<AutomationRecord[]> {
  return readTopic('list', {}, host, (h) => automationsApi.list(h)).then((res) => res.automations);
}

export function getAutomation(automationId: string, host?: string | null): Promise<AutomationRecord> {
  return readTopic('get', { automationId }, host, (h) => automationsApi.get(automationId, h));
}

export function createAutomation(input: AutomationCreate, host?: string | null): Promise<AutomationRecord> {
  return writeTopic(host, (h) => automationsApi.create(input, h));
}

export function updateAutomation(automationId: string, patch: AutomationUpdate, host?: string | null): Promise<AutomationRecord> {
  return writeTopic(host, (h) => automationsApi.update(automationId, patch, h));
}

export function deleteAutomation(automationId: string, host?: string | null): Promise<void> {
  return writeTopic(host, (h) => automationsApi.delete(automationId, h)).then(() => undefined);
}

export function runAutomationNow(automationId: string, host?: string | null): Promise<AutomationRunRecord> {
  return writeTopic(host, (h) => automationsApi.runNow(automationId, h));
}

export function listAutomationRuns(automationId: string, limit = 30, host?: string | null): Promise<AutomationRunRecord[]> {
  return readTopic('runs', { automationId, limit }, host, (h) => automationsApi.runs(automationId, limit, h)).then((res) => res.runs);
}

export function listAutomationLog(input: AutomationLogQuery = {}, host?: string | null): Promise<AutomationRunRecord[]> {
  return readTopic('log', input as Record<string, unknown>, host, (h) => automationsApi.log(input, h)).then((res) => res.runs);
}

export function getAutomationRun(runId: string, host?: string | null): Promise<AutomationRunRecord> {
  return automationsApi.run(runId, host);
}

export function describeTrigger(trigger: AutomationTrigger, now = Date.now()): string {
  if (trigger.type === 'at') {
    const ms = Date.parse(trigger.at);
    return Number.isFinite(ms) ? `Once · ${formatRunWhen(ms, now)}` : `Once · ${trigger.at}`;
  }
  if (trigger.type === 'every') return `Every ${trigger.every}`;
  return `Cron · ${trigger.cron}`;
}

export function describeTarget(target: AutomationTarget, botNameById?: ReadonlyMap<string, string>): string {
  if (target.type === 'wake_bot') {
    const label = botNameById?.get(target.bot_id) ?? target.bot_id;
    return `Wake ${label}`;
  }
  if (target.type === 'wake_session') return `Wake ${target.process_id}`;
  const launch = target.model ?? (target.preset ? `preset ${target.preset}` : 'default');
  return `${harnessLabel(target.harness)} (${launch})`;
}

export function automationStatusLabel(status: AutomationStatus): string {
  return { active: 'Active', paused: 'Paused', done: 'Done' }[status];
}

export function automationStatusTone(status: AutomationStatus): string {
  if (status === 'active') return 'border-emerald-500/30 bg-emerald-500/10 text-emerald-300';
  if (status === 'paused') return 'border-white/10 bg-white/[0.04] text-muted-foreground';
  return 'border-white/10 bg-white/[0.03] text-muted-foreground/80';
}

export function automationOutcomeLabel(outcome: AutomationOutcome | null | undefined, run?: AutomationRunRecord | null): string {
  if (run?.needs_you) return 'Needs you';
  if (run?.status === 'running') return 'Running';
  if (outcome === 'quiet') return 'Quiet';
  if (outcome === 'fired') return 'Fired';
  if (outcome === 'skipped') return 'Skipped';
  if (outcome === 'failed') return 'Failed';
  if (!run) return 'Never run';
  if (run.status === 'skipped') return 'Skipped';
  if (run.status === 'failed') return 'Failed';
  if (run.report_status === 'blocked') return 'Blocked';
  if (run.report_status === 'no_findings') return 'Quiet';
  return 'Done';
}

export function automationOutcomeTone(outcome: AutomationOutcome | null | undefined, run?: AutomationRunRecord | null): string {
  if (run?.needs_you || outcome === 'failed' || run?.status === 'failed' || run?.report_status === 'blocked' || run?.report_status === 'failed') {
    return 'border-destructive/40 bg-destructive/15 text-destructive';
  }
  if (run?.status === 'running') return 'border-primary/40 bg-primary/15 text-primary';
  if (outcome === 'fired') return 'border-sky-500/30 bg-sky-500/10 text-sky-300';
  if (outcome === 'skipped' || run?.status === 'skipped') return 'border-amber-500/30 bg-amber-500/10 text-amber-300';
  return 'border-white/10 bg-white/[0.04] text-muted-foreground';
}

export function automationRunNeedsAttention(run: AutomationRunRecord): boolean {
  return run.needs_you || run.outcome === 'failed' || run.status === 'failed' || run.report_status === 'blocked' || run.report_status === 'failed';
}

export function automationRunTime(run: AutomationRunRecord): number {
  return Date.parse(run.reported_at ?? run.finished_at ?? run.started_at ?? run.scheduled_for);
}

export function nextAutomationLabel(automation: AutomationRecord, now: number): string {
  if (automation.status === 'done') {
    return automation.last_run ? `Finished ${formatRunWhen(automationRunTime(automation.last_run), now)}` : 'Done';
  }
  if (automation.status === 'paused') return 'Paused';
  if (!automation.next_run_at) return 'Not scheduled';
  const ms = Date.parse(automation.next_run_at);
  return Number.isFinite(ms) ? `Next · ${formatRunWhen(ms, now)}` : 'Scheduled';
}

export function formatDurationMs(durationMs: number | null | undefined): string {
  if (durationMs === null || durationMs === undefined) return '';
  if (durationMs < 1_000) return `${durationMs}ms`;
  if (durationMs < 60_000) return `${(durationMs / 1_000).toFixed(1)}s`;
  const mins = Math.floor(durationMs / 60_000);
  const secs = Math.round((durationMs % 60_000) / 1_000);
  return secs ? `${mins}m ${secs}s` : `${mins}m`;
}
