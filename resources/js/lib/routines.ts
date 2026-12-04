import { formatLocal, nextRoutineRun } from '../../../app/Services/RoutineSchedule';
import { routinesApi } from '../api/client';
import type { RoutineChanges } from '../api/generated/routines';
import { useWorkbench } from '../Composables/useWorkbench';
import { modelDisplayName } from './profileFields';
import { topicChanged, topicRead } from './serverQuery';

export type RoutineRunStatus = 'running' | 'reported' | 'failed' | 'skipped';
export type RoutineReportStatus = 'completed' | 'blocked' | 'failed' | 'no_findings';
export type RoutineDelivery = 'notification' | 'assistant' | 'bot' | 'none';

export interface RoutineRunRecord {
  run_id: string;
  routine_id: string;
  scheduled_for: string;
  started_at: string | null;
  reported_at: string | null;
  finished_at: string | null;
  status: RoutineRunStatus;
  report_status: RoutineReportStatus | null;
  needs_you: boolean;
  excerpt: string | null;
  // The full report_to_parent title and body.
  report: string | null;
  // Whether the run's agent is still running, so the user can reply to it.
  live: boolean;
  session_id: string | null;
  process_id: string | null;
  project_id: string | null;
}

export interface RoutineRecord {
  routine_id: string;
  name: string;
  enabled: boolean;
  // Null for a workspace routine, which reads across every project.
  project_id: string | null;
  project_name: string | null;
  days: number[];
  time: string;
  timezone: string;
  prompt: string;
  harness: string;
  // A preset, or a model with its own reasoning and speed, as spawn_agent accepts.
  preset: string | null;
  model: string | null;
  reasoning: string | null;
  service_tier: string | null;
  delivery: RoutineDelivery;
  delivery_bot_id: string | null;
  // Set for a one-off: it runs once at this instant, then turns itself off.
  run_at: string | null;
  worktree_id: string | null;
  created_by: { type: 'user' | 'agent'; id: string | null; name: string | null };
  next_run_at: string | null;
  last_run: RoutineRunRecord | null;
  // The newest run still waiting on a permission prompt.
  waiting_run: RoutineRunRecord | null;
  created_at: string;
  updated_at: string;
}

export type RoutinePatch = Partial<Pick<RoutineRecord, 'name' | 'enabled' | 'project_id' | 'days' | 'time' | 'timezone' | 'prompt' | 'harness' | 'preset' | 'model' | 'reasoning' | 'service_tier' | 'delivery' | 'delivery_bot_id' | 'run_at' | 'worktree_id'>>;

export interface RoutineModelOption {
  id: string;
  label: string;
  reasoning: string[];
  provider?: string;
  serviceTiers?: Array<{ id: string; label: string }>;
}

export interface RoutinePresetOption {
  harness: string;
  name: string;
}

export interface RoutineChoiceOption {
  value: string | null;
  label: string;
  // Secondary text, such as the provider that serves a model.
  description?: string;
  group?: string;
}

export const ROUTINE_HARNESSES = ['claude', 'codex', 'opencode', 'agy'] as const;

// Routine reads are cached until routines or the workbench change: a run's
// waiting and needs-you state follow its agent's activity. Writes here mark
// routines changed, so the next read is fresh. Local reads and writes use
// the typed API; a paired host's go through its tools, and since it does not
// announce routine changes here, they bypass the local topic cache.
function routineRead<T>(name: string, args: Record<string, unknown>, host: string | null | undefined, local: () => Promise<T>): Promise<T> {
  if (host) return window.patterm.call(name, args, host) as Promise<T>;
  return topicRead('routines', [name, args, useWorkbench().revision.value], local);
}

function routineWrite<T>(name: string, args: Record<string, unknown>, host: string | null | undefined, local: () => Promise<unknown>): Promise<T> {
  if (host) return window.patterm.call(name, args, host) as Promise<T>;
  return local().then((result) => {
    topicChanged('routines');
    return result as T;
  });
}

// The lib's patch names a harness as a string; the server accepts the four it knows.
function changes(patch: RoutinePatch): RoutineChanges {
  return patch as RoutineChanges;
}

export function listRoutines(host?: string | null): Promise<RoutineRecord[]> {
  return routineRead<{ routines: RoutineRecord[] }>('routine_list', {}, host, () => routinesApi.list() as Promise<{ routines: RoutineRecord[] }>).then((result) => result.routines);
}

export function createRoutine(input: RoutinePatch & { name: string }, host?: string | null): Promise<RoutineRecord> {
  return routineWrite<RoutineRecord>('routine_create', input, host, () => routinesApi.create(changes(input)));
}

export function updateRoutine(routineId: string, patch: RoutinePatch, host?: string | null): Promise<RoutineRecord> {
  return routineWrite<RoutineRecord>('routine_update', { routine_id: routineId, ...patch }, host, () => routinesApi.update(routineId, changes(patch)));
}

export function deleteRoutine(routineId: string, host?: string | null): Promise<unknown> {
  return routineWrite('routine_delete', { routine_id: routineId }, host, () => routinesApi.delete(routineId));
}

export function runRoutineNow(routineId: string, host?: string | null): Promise<RoutineRunRecord> {
  return routineWrite<RoutineRunRecord>('routine_run_now', { routine_id: routineId }, host, () => routinesApi.runNow(routineId));
}

export function routineRun(runId: string, host?: string | null): Promise<RoutineRunRecord> {
  if (host) return window.patterm.call('routine_run', { run_id: runId }, host) as Promise<RoutineRunRecord>;
  return routinesApi.run(runId) as Promise<RoutineRunRecord>;
}

export function routineLog(input: { limit?: number; offset?: number; routine_id?: string } = {}, host?: string | null): Promise<RoutineRunRecord[]> {
  return routineRead<{ runs: RoutineRunRecord[] }>('routine_log', input, host, () => routinesApi.log(input) as Promise<{ runs: RoutineRunRecord[] }>).then((result) => result.runs);
}

// A run sits at the time it reported, or when it started if it has not.
export function runTime(run: RoutineRunRecord): number {
  return Date.parse(run.reported_at ?? run.finished_at ?? run.started_at ?? run.scheduled_for);
}

export function routineRuns(routineId: string, limit = 20, host?: string | null): Promise<RoutineRunRecord[]> {
  return routineRead<{ runs: RoutineRunRecord[] }>('routine_runs', { routine_id: routineId, limit }, host, () => routinesApi.runs(routineId, limit) as Promise<{ runs: RoutineRunRecord[] }>).then((result) => result.runs);
}

export const WEEKDAYS = [
  { day: 1, label: 'Mon' },
  { day: 2, label: 'Tue' },
  { day: 3, label: 'Wed' },
  { day: 4, label: 'Thu' },
  { day: 5, label: 'Fri' },
  { day: 6, label: 'Sat' },
  { day: 0, label: 'Sun' }
] as const;

const DAY_NAMES = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];

export function describeDays(days: readonly number[]): string {
  const set = new Set(days);
  if (!set.size) return 'No days';
  if (set.size === 7) return 'Every day';
  if (set.size === 5 && [1, 2, 3, 4, 5].every((day) => set.has(day))) return 'Weekdays';
  if (set.size === 2 && set.has(0) && set.has(6)) return 'Weekends';
  if (set.size === 1) return `${DAY_NAMES[[...set][0]!]}s`;
  return WEEKDAYS.filter((entry) => set.has(entry.day)).map((entry) => entry.label).join(', ');
}

export function describeSchedule(routine: Pick<RoutineRecord, 'days' | 'time' | 'timezone' | 'run_at'>): string {
  if (routine.run_at) return `Once on ${onceDate(routine)} at ${routine.time}`;
  return `${describeDays(routine.days)} at ${routine.time}`;
}

// A one-off's YYYY-MM-DD date in the routine's own time zone.
export function onceDate(routine: Pick<RoutineRecord, 'timezone' | 'run_at'>): string {
  return routine.run_at ? formatLocal(Date.parse(routine.run_at), routine.timezone).slice(0, 10) : '';
}

// A one-off whose time has passed. A paused one still ahead is not done.
export function onceDone(routine: RoutineRecord, now: number): boolean {
  return Boolean(routine.run_at) && !routine.next_run_at && Date.parse(routine.run_at!) <= now;
}

// Upcoming runs in the routine's own time zone.
export function nextRuns(routine: Pick<RoutineRecord, 'days' | 'time' | 'timezone' | 'run_at'>, from: number, count: number): number[] {
  const runs: number[] = [];
  let cursor = from;
  while (runs.length < count) {
    const next = nextRoutineRun(routine, cursor);
    if (next === null) break;
    runs.push(next);
    cursor = next;
  }
  return runs;
}

export function formatRunDay(at: number, now: number): string {
  const day = new Date(at);
  const diff = Math.round((startOfDay(day) - startOfDay(new Date(now))) / 86_400_000);
  if (diff === 0) return 'Today';
  if (diff === 1) return 'Tomorrow';
  if (diff === -1) return 'Yesterday';
  if (diff > 1 && diff < 7) return DAY_NAMES[day.getDay()]!;
  return day.toLocaleDateString(undefined, { weekday: 'short', day: 'numeric', month: 'short' });
}

export function formatRunTime(at: number): string {
  return new Date(at).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
}

export function formatRunWhen(at: number, now: number): string {
  return `${formatRunDay(at, now)} ${formatRunTime(at)}`;
}

function startOfDay(date: Date): number {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
}

export function nextRunLabel(routine: RoutineRecord, now: number): string {
  if (onceDone(routine, now) && routine.last_run) return `Ran ${formatRunWhen(runTime(routine.last_run), now)}`;
  if (!routine.enabled) return 'Paused';
  if (routine.run_at) return routine.next_run_at ? `Runs ${formatRunWhen(Date.parse(routine.next_run_at), now)}` : 'Pick a time in the future';
  if (!routine.days.length) return 'Pick at least one day';
  return routine.next_run_at ? `Next run ${formatRunWhen(Date.parse(routine.next_run_at), now)}` : 'Not scheduled';
}

export function runStatusLabel(run: RoutineRunRecord): string {
  if (run.needs_you) return 'Needs you';
  if (run.status === 'running') return 'Running';
  if (run.status === 'skipped') return 'Skipped';
  if (run.status === 'failed') return 'Failed';
  return { completed: 'Done', blocked: 'Blocked', failed: 'Failed', no_findings: 'Nothing to report' }[run.report_status ?? 'completed'];
}

// Runs that want the user: waiting on a prompt, blocked, or failed.
export function runNeedsAttention(run: RoutineRunRecord): boolean {
  return run.needs_you || run.status === 'failed' || run.report_status === 'blocked' || run.report_status === 'failed';
}

export function launchChoiceKey(routine: RoutineRecord): string {
  return routine.model ? `model:${routine.model}` : `preset:${routine.preset ?? ''}`;
}

export function launchChoiceOptions(harness: string, presets: readonly RoutinePresetOption[], models: Record<string, RoutineModelOption[]>): RoutineChoiceOption[] {
  return [
    { value: 'preset:', label: 'default preset', group: 'Presets' },
    ...presets.filter((preset) => preset.harness === harness).map((preset) => ({ value: `preset:${preset.name}`, label: preset.name, group: 'Presets' })),
    ...(models[harness] ?? []).map((model) => ({ value: `model:${model.id}`, label: model.label, ...(model.provider ? { description: model.provider } : {}), group: 'Models' }))
  ];
}

// Picking a preset clears the model settings; picking a model keeps a
// reasoning level and speed it still supports.
export function launchChoicePatch(routine: RoutineRecord, key: string, models: Record<string, RoutineModelOption[]>): RoutinePatch {
  if (key.startsWith('preset:')) return { preset: key.slice(7) || null, model: null, reasoning: null, service_tier: null };
  const id = key.slice(6);
  const model = modelFor(routine.harness, id, models);
  return {
    preset: null,
    model: id,
    reasoning: routine.reasoning && model?.reasoning.includes(routine.reasoning) ? routine.reasoning : null,
    service_tier: routine.service_tier && model?.serviceTiers?.some((tier) => tier.id === routine.service_tier) ? routine.service_tier : null
  };
}

// A new harness starts from its default preset, since presets and models belong to one harness.
export function harnessPatch(harness: string): RoutinePatch {
  return { harness, preset: null, model: null, reasoning: null, service_tier: null };
}

export function modelFor(harness: string, id: string | null, models: Record<string, RoutineModelOption[]>): RoutineModelOption | null {
  return id ? (models[harness] ?? []).find((model) => model.id === id) ?? null : null;
}

export function reasoningOptions(model: RoutineModelOption | null): RoutineChoiceOption[] {
  return [{ value: null, label: 'default' }, ...(model?.reasoning ?? []).map((level) => ({ value: level, label: level }))];
}

export function speedOptions(model: RoutineModelOption | null): RoutineChoiceOption[] {
  if (!model?.serviceTiers?.length) return [];
  return [{ value: null, label: 'default speed' }, { value: 'default', label: 'Standard' }, ...model.serviceTiers.map((tier) => ({ value: tier.id, label: tier.label }))];
}

export function describeLaunch(routine: RoutineRecord, models: Record<string, RoutineModelOption[]>): string {
  if (!routine.model) return routine.preset ?? 'default preset';
  const model = modelFor(routine.harness, routine.model, models);
  const tier = model?.serviceTiers?.find((entry) => entry.id === routine.service_tier)?.label ?? (routine.service_tier === 'default' ? 'Standard' : null);
  return `${[model ? modelDisplayName(model) : routine.model, routine.reasoning].filter(Boolean).join(' ')}${tier ? `, ${tier}` : ''}`;
}

export interface RoutineDeliveryBot {
  id: string;
  name: string;
  enabled: boolean;
  purview: { kind: 'none' } | { kind: 'all' } | { kind: 'projects'; projectIds: string[] };
}

export const DELIVERY_OPTIONS: RoutineChoiceOption[] = [
  { value: 'notification', label: 'notify me' },
  { value: 'assistant', label: 'tell the assistant' },
  { value: 'none', label: 'do nothing' }
];

export function deliveryChoiceKey(routine: Pick<RoutineRecord, 'delivery' | 'delivery_bot_id'>): string {
  return routine.delivery === 'bot' && routine.delivery_bot_id ? `bot:${routine.delivery_bot_id}` : routine.delivery;
}

export function deliveryOptions(routine: Pick<RoutineRecord, 'project_id' | 'delivery' | 'delivery_bot_id'>, bots: readonly RoutineDeliveryBot[]): RoutineChoiceOption[] {
  const allowed = bots.filter((bot) => {
    if (bot.id === 'assistant' || !bot.enabled) return false;
    return routine.project_id === null
      ? bot.purview.kind === 'all'
      : bot.purview.kind === 'all' || (bot.purview.kind === 'projects' && bot.purview.projectIds.includes(routine.project_id));
  });
  const botChoices: RoutineChoiceOption[] = allowed.map((bot) => ({ value: `bot:${bot.id}`, label: `tell ${bot.name}` }));
  if (routine.delivery === 'bot' && routine.delivery_bot_id && !allowed.some((bot) => bot.id === routine.delivery_bot_id)) {
    const current = bots.find((bot) => bot.id === routine.delivery_bot_id);
    botChoices.push({ value: `bot:${routine.delivery_bot_id}`, label: `tell ${current?.name ?? routine.delivery_bot_id}` });
  }
  return [
    { value: 'notification', label: 'notify me' },
    { value: 'assistant', label: 'tell the assistant' },
    ...botChoices,
    { value: 'none', label: 'do nothing' }
  ];
}

export function deliveryChoicePatch(value: string | null): RoutinePatch {
  if (value?.startsWith('bot:')) return { delivery: 'bot', delivery_bot_id: value.slice(4) || null };
  return { delivery: value === 'none' || value === 'assistant' ? value : 'notification', delivery_bot_id: null };
}

export function projectOptions(projects: ReadonlyArray<{ id: string; name: string }>): RoutineChoiceOption[] {
  return [{ value: null, label: 'all projects' }, ...projects.map((project) => ({ value: project.id, label: project.name }))];
}
