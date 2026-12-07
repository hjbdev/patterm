<template>
  <Dialog :open="open" @update:open="(isOpen) => { if (!isOpen) close() }">
    <DialogScrollContent class="max-w-2xl grid-cols-[minmax(0,1fr)] gap-0 border-white/[0.06] bg-background p-0" @open-auto-focus.prevent>
      <DialogTitle class="sr-only">{{ automation ? automation.name : 'New automation' }}</DialogTitle>
      <DialogDescription class="sr-only">
        {{ automation ? 'Inspect or update this scheduled automation.' : 'Create a Psychoscript or prompt automation.' }}
      </DialogDescription>

      <header class="flex items-center gap-2 border-b border-white/[0.06] px-5 pb-3 pr-12 pt-4">
        <Badge variant="outline" class="shrink-0 text-[10px] uppercase tracking-wider">
          {{ actionType === 'code' ? 'Script' : 'Prompt' }}
        </Badge>
        <Input
          v-model="draftName"
          aria-label="Automation name"
          placeholder="e.g. Watch CI failures"
          maxlength="200"
          class="h-8 min-w-0 flex-1 rounded-sm border-0 px-1.5 text-base font-semibold shadow-none focus-visible:ring-1"
        />
        <Badge
          v-if="automation"
          variant="outline"
          class="shrink-0 text-[10px]"
          :class="automationStatusTone(automation.status)"
        >
          {{ automationStatusLabel(automation.status) }}
        </Badge>
      </header>

      <div class="space-y-4 px-5 py-4 text-xs">
        <p v-if="error" role="alert" class="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
          {{ error }}
        </p>

        <div
          v-if="automation && automation.consecutive_failures > 0"
          role="status"
          class="rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive"
        >
          {{ automation.consecutive_failures }} consecutive {{ automation.consecutive_failures === 1 ? 'failure' : 'failures' }}<template v-if="automation.last_output"> — {{ automation.last_output }}</template>
        </div>

        <!-- Mode switcher (create only) -->
        <div v-if="!automation" class="grid gap-1.5">
          <span class="text-[11px] font-medium text-muted-foreground">Type</span>
          <SettingsChoice
            :model-value="actionType"
            :options="[
              { value: 'code', label: 'Script (Psychoscript)' },
              { value: 'prompt', label: 'Prompt' }
            ]"
            aria-label="Automation type"
            @update:model-value="actionType = ($event as 'code' | 'prompt')"
          />
        </div>

        <!-- Scope & Status -->
        <div class="grid gap-3 sm:grid-cols-2">
          <label class="grid gap-1.5">
            <span class="text-[11px] font-medium text-muted-foreground">Project scope</span>
            <SettingsChoice
              :model-value="draftProjectId"
              :options="projectOptions"
              aria-label="Project scope"
              @update:model-value="draftProjectId = ($event as string | null)"
            />
          </label>
          <div class="grid gap-1.5">
            <span class="text-[11px] font-medium text-muted-foreground">State</span>
            <div class="flex h-8 items-center gap-2 rounded-md border border-white/[0.06] bg-white/[0.02] px-2.5">
              <Switch
                :model-value="draftActive"
                :disabled="automation?.status === 'done' || saving"
                aria-label="Automation active"
                @update:model-value="toggleActive(Boolean($event))"
              />
              <span class="text-muted-foreground">
                {{ automation?.status === 'done' ? 'Completed (one-shot)' : draftActive ? 'Active on schedule' : 'Paused' }}
              </span>
            </div>
          </div>
        </div>

        <!-- Trigger -->
        <div class="grid gap-3 rounded-lg border border-white/[0.06] bg-white/[0.015] p-3">
          <div class="grid gap-3 sm:grid-cols-3">
            <label class="grid gap-1.5">
              <span class="text-[11px] font-medium text-muted-foreground">Trigger</span>
              <SettingsChoice
                :model-value="triggerKind"
                :options="[
                  { value: 'every', label: 'Every interval' },
                  { value: 'cron', label: 'Cron expression' },
                  { value: 'at', label: 'One-shot (at)' }
                ]"
                aria-label="Trigger kind"
                @update:model-value="changeTriggerKind($event as 'every' | 'cron' | 'at')"
              />
            </label>
            <label class="grid gap-1.5 sm:col-span-2">
              <span class="text-[11px] font-medium text-muted-foreground">
                {{ triggerKind === 'every' ? 'Interval (e.g. 5m, 1h, 30s)' : triggerKind === 'cron' ? '5-field cron (e.g. */15 * * * *)' : 'ISO timestamp or offset (e.g. +10m)' }}
              </span>
              <Input
                v-model="triggerValue"
                :aria-label="triggerKind === 'every' ? 'Interval' : triggerKind === 'cron' ? 'Cron expression' : 'Run at'"
                :placeholder="triggerKind === 'every' ? '5m' : triggerKind === 'cron' ? '*/15 * * * *' : '+10m'"
                class="h-8 font-mono text-xs"
              />
            </label>
          </div>
          <div class="grid gap-3 sm:grid-cols-2">
            <label class="grid gap-1.5">
              <span class="text-[11px] font-medium text-muted-foreground">Timezone</span>
              <Input v-model="draftTimezone" aria-label="Timezone" placeholder="UTC" class="h-8 text-xs" />
            </label>
            <label class="grid gap-1.5">
              <span class="text-[11px] font-medium text-muted-foreground">Expires (optional ISO timestamp)</span>
              <Input v-model="draftExpires" aria-label="Expires at" placeholder="Never" class="h-8 font-mono text-xs" />
            </label>
          </div>
        </div>

        <!-- Target -->
        <div class="grid gap-3 rounded-lg border border-white/[0.06] bg-white/[0.015] p-3">
          <div class="grid gap-3 sm:grid-cols-2">
            <label class="grid gap-1.5">
              <span class="text-[11px] font-medium text-muted-foreground">When triggered, wake</span>
              <SettingsChoice
                :model-value="targetKind"
                :options="[
                  { value: 'wake_bot', label: 'Bot chat' },
                  { value: 'wake_session', label: 'Agent session' },
                  { value: 'spawn_agent', label: 'Spawn fresh agent' }
                ]"
                aria-label="Target type"
                @update:model-value="targetKind = ($event as 'wake_bot' | 'wake_session' | 'spawn_agent')"
              />
            </label>

            <label v-if="targetKind === 'wake_bot'" class="grid gap-1.5">
              <span class="text-[11px] font-medium text-muted-foreground">Bot</span>
              <SettingsChoice
                :model-value="targetBotId"
                :options="botOptions"
                aria-label="Target bot"
                @update:model-value="targetBotId = String($event)"
              />
            </label>

            <label v-else-if="targetKind === 'wake_session'" class="grid gap-1.5">
              <span class="text-[11px] font-medium text-muted-foreground">Process ID</span>
              <Input
                v-model="targetProcessId"
                aria-label="Target process ID"
                placeholder="process_..."
                list="automation-process-options"
                class="h-8 font-mono text-xs"
              />
              <datalist id="automation-process-options">
                <option v-for="session in sessions" :key="session.processId" :value="session.processId">{{ session.label }}</option>
              </datalist>
            </label>

            <label v-else class="grid gap-1.5">
              <span class="text-[11px] font-medium text-muted-foreground">Harness</span>
              <SettingsChoice
                :model-value="spawnHarness"
                :options="harnessOptions"
                aria-label="Harness"
                @update:model-value="spawnHarness = String($event)"
              />
            </label>
          </div>

          <div v-if="targetKind === 'spawn_agent'" class="grid gap-3 sm:grid-cols-2">
            <label class="grid gap-1.5">
              <span class="text-[11px] font-medium text-muted-foreground">Preset or model</span>
              <SettingsChoice
                :model-value="spawnLaunchKey"
                :options="spawnLaunchOptions"
                aria-label="Preset or model"
                @update:model-value="spawnLaunchKey = String($event)"
              />
            </label>
            <label class="grid gap-1.5">
              <span class="text-[11px] font-medium text-muted-foreground">Report delivery</span>
              <SettingsChoice
                :model-value="spawnDelivery"
                :options="[
                  { value: 'notification', label: 'Notification' },
                  { value: 'assistant', label: 'Assistant' },
                  { value: 'bot', label: 'Specific bot' },
                  { value: 'none', label: 'Silent (runs log only)' }
                ]"
                aria-label="Report delivery"
                @update:model-value="spawnDelivery = ($event as 'notification' | 'assistant' | 'bot' | 'none')"
              />
            </label>
            <label v-if="spawnDelivery === 'bot'" class="grid gap-1.5 sm:col-span-2">
              <span class="text-[11px] font-medium text-muted-foreground">Delivery bot</span>
              <SettingsChoice
                :model-value="spawnDeliveryBotId"
                :options="botOptions"
                aria-label="Delivery bot"
                @update:model-value="spawnDeliveryBotId = String($event)"
              />
            </label>
          </div>
        </div>

        <!-- Action: Script or Prompt -->
        <template v-if="actionType === 'code'">
          <div class="grid gap-1.5">
            <div class="flex items-center justify-between gap-2">
              <span class="text-[11px] font-medium text-muted-foreground">
                Psychoscript {{ automation ? '(immutable)' : '' }}
              </span>
              <span v-if="automation?.script_hash" class="font-mono text-[10px] text-muted-foreground/70">
                sha256:{{ automation.script_hash.slice(0, 12) }}
              </span>
            </div>
            <template v-if="automation">
              <pre class="max-h-56 overflow-auto rounded-md border border-white/[0.06] bg-black/40 p-3 font-mono text-[11.5px] leading-relaxed text-foreground/90"><code>{{ automation.action.type === 'code' ? automation.action.code : '' }}</code></pre>
              <p class="text-[11px] text-muted-foreground">
                Automation scripts are immutable after creation so capability approvals stay pinned. Delete and recreate to change code.
              </p>
            </template>
            <template v-else>
              <Textarea
                v-model="draftCode"
                aria-label="Psychoscript code"
                rows="7"
                spellcheck="false"
                placeholder="// Return null/undefined to stay quiet, or return a string / { prompt } to wake the target.&#10;state.checks = (state.checks ?? 0) + 1;&#10;return null;"
                class="min-h-36 font-mono text-xs leading-relaxed"
              />
              <p class="text-[11px] text-muted-foreground">
                Return <code class="text-foreground">null</code>/<code class="text-foreground">undefined</code> for a zero-token quiet run, or a string / <code class="text-foreground">{ prompt, state }</code> object to wake the target. Calls to <code class="text-foreground">shell</code>, <code class="text-foreground">fetch</code>, or Ask-policy tools request approval at creation.
              </p>
            </template>
          </div>

          <!-- Approved capabilities + State inspector (existing script automation) -->
          <div v-if="automation" class="grid gap-3 sm:grid-cols-2">
            <div class="rounded-lg border border-white/[0.06] bg-white/[0.015] p-3">
              <p class="mb-2 text-[11px] font-medium text-muted-foreground">Approved capabilities</p>
              <div v-if="automation.approved_capabilities.length" class="flex flex-wrap gap-1.5">
                <Badge v-for="cap in automation.approved_capabilities" :key="cap" variant="outline" class="font-mono text-[10.5px]">
                  {{ cap }}
                </Badge>
              </div>
              <p v-else class="text-muted-foreground">None (pure sandbox)</p>
            </div>
            <div class="rounded-lg border border-white/[0.06] bg-white/[0.015] p-3">
              <p class="mb-2 text-[11px] font-medium text-muted-foreground">Persisted state</p>
              <pre class="max-h-32 overflow-auto font-mono text-[11px] leading-relaxed text-foreground/85">{{ formattedState }}</pre>
            </div>
          </div>
        </template>

        <label v-else class="grid gap-1.5">
          <span class="text-[11px] font-medium text-muted-foreground">Prompt</span>
          <Textarea
            v-model="draftPrompt"
            aria-label="Automation prompt"
            rows="5"
            placeholder="What should the target do when triggered? Supports {{date}}, {{weekday}}, {{since}}, {{last_run_at}}."
            class="min-h-28 text-xs leading-relaxed"
          />
        </label>

        <!-- Run history (inspect/edit mode) -->
        <section v-if="automation" aria-label="Recent runs" class="border-t border-white/[0.06] pt-4">
          <div class="mb-2 flex items-center justify-between gap-2">
            <span class="text-[11px] font-medium text-muted-foreground">
              Recent runs ({{ automation.run_count }} total)
            </span>
            <span v-if="loadingRuns" class="text-[11px] text-muted-foreground">Loading…</span>
          </div>
          <p v-if="!runs.length && !loadingRuns" class="text-muted-foreground">No runs recorded yet.</p>
          <ul v-else class="space-y-1.5">
            <li v-for="run in runs" :key="run.id">
              <button
                type="button"
                class="flex w-full items-start gap-2.5 rounded-md border border-white/[0.05] bg-white/[0.015] px-2.5 py-2 text-left transition-colors hover:bg-white/[0.04]"
                @click="emit('openRun', run)"
              >
                <Badge variant="outline" class="mt-0.5 shrink-0 text-[10px]" :class="automationOutcomeTone(run.outcome, run)">
                  {{ automationOutcomeLabel(run.outcome, run) }}
                </Badge>
                <div class="min-w-0 flex-1">
                  <div class="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[11px] text-muted-foreground">
                    <span class="tabular-nums text-foreground/90">{{ formatRunWhen(automationRunTime(run), now) }}</span>
                    <span v-if="run.duration_ms !== null" class="tabular-nums">{{ formatDurationMs(run.duration_ms) }}</span>
                    <span v-if="run.state_changed" class="rounded bg-white/[0.06] px-1.5 py-0.5 text-[10px] text-foreground/80">state updated</span>
                  </div>
                  <p v-if="run.output ?? run.excerpt ?? run.report" class="mt-1 line-clamp-2 font-mono text-[11px] text-muted-foreground">
                    {{ run.output ?? run.excerpt ?? run.report }}
                  </p>
                </div>
              </button>
            </li>
          </ul>
        </section>
      </div>

      <!-- Footer -->
      <div v-if="confirmingDelete && automation" role="alertdialog" aria-label="Delete automation" class="flex flex-wrap items-center gap-3 border-t border-white/[0.06] px-5 py-3">
        <p class="min-w-0 flex-1 text-xs">Delete {{ automation.name }} and its run history?</p>
        <Button variant="ghost" size="sm" class="h-8 text-xs" @click="confirmingDelete = false">Cancel</Button>
        <Button variant="ghost" size="sm" class="h-8 text-xs text-destructive hover:text-destructive" :disabled="deleting" @click="remove">Delete</Button>
      </div>
      <footer v-else class="flex flex-wrap items-center gap-2 border-t border-white/[0.06] px-5 py-3">
        <p class="min-w-0 flex-1 truncate text-xs text-muted-foreground" role="status">
          <template v-if="automation">{{ nextAutomationLabel(automation, now) }} · {{ automation.timezone }}</template>
          <template v-else>{{ draftTimezone }}</template>
        </p>
        <template v-if="automation">
          <Button variant="ghost" size="sm" class="h-8 text-xs text-destructive hover:text-destructive" @click="confirmingDelete = true">
            Delete
          </Button>
          <Button variant="outline" size="sm" class="h-8 gap-1.5 text-xs" :disabled="running" @click="runNow">
            <Play class="h-3.5 w-3.5" />{{ running ? 'Running…' : 'Run now' }}
          </Button>
          <Button size="sm" class="h-8 text-xs" :disabled="saving" @click="save">
            {{ saving ? 'Saving…' : 'Save' }}
          </Button>
        </template>
        <template v-else>
          <Button variant="ghost" size="sm" class="h-8 text-xs" @click="close">Cancel</Button>
          <Button size="sm" class="h-8 text-xs" :disabled="saving" @click="save">
            {{ saving ? 'Creating…' : 'Create automation' }}
          </Button>
        </template>
      </footer>
    </DialogScrollContent>
  </Dialog>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { Play } from 'lucide-vue-next';
import SettingsChoice from '../settings/SettingsChoice.vue';
import { Badge } from '../ui/badge';
import { Button } from '../ui/button';
import { Dialog, DialogDescription, DialogScrollContent, DialogTitle } from '../ui/dialog';
import { Input } from '../ui/input';
import { Switch } from '../ui/switch';
import { Textarea } from '../ui/textarea';
import {
  automationOutcomeLabel,
  automationOutcomeTone,
  automationRunTime,
  automationStatusLabel,
  automationStatusTone,
  createAutomation,
  deleteAutomation,
  formatDurationMs,
  formatRunWhen,
  listAutomationRuns,
  nextAutomationLabel,
  ROUTINE_HARNESSES,
  runAutomationNow,
  updateAutomation,
  type AutomationAction,
  type AutomationRecord,
  type AutomationRunRecord,
  type AutomationTarget,
  type AutomationTrigger
} from '../../lib/automations';
import { harnessLabel } from '../../lib/harnesses';
import type { RoutineDeliveryBot, RoutineModelOption, RoutinePresetOption } from '../../lib/routines';

export interface AutomationSessionOption {
  processId: string;
  label: string;
}

const props = defineProps<{
  open: boolean;
  automation: AutomationRecord | null;
  now: number;
  host?: string | null;
  harnesses: readonly string[];
  projects: ReadonlyArray<{ id: string; name: string }>;
  bots: readonly RoutineDeliveryBot[];
  sessions: readonly AutomationSessionOption[];
  presets: RoutinePresetOption[];
  models: Record<string, RoutineModelOption[]>;
  revision: number;
}>();

const emit = defineEmits<{
  close: [];
  saved: [automation: AutomationRecord];
  deleted: [automationId: string];
  openRun: [run: AutomationRunRecord];
}>();

const actionType = ref<'code' | 'prompt'>('code');
const draftName = ref('');
const draftProjectId = ref<string | null>(null);
const draftActive = ref(true);
const triggerKind = ref<'every' | 'cron' | 'at'>('every');
const triggerValue = ref('5m');
const draftTimezone = ref('UTC');
const draftExpires = ref('');

const targetKind = ref<'wake_bot' | 'wake_session' | 'spawn_agent'>('wake_bot');
const targetBotId = ref('assistant');
const targetProcessId = ref('');
const spawnHarness = ref('claude');
const spawnLaunchKey = ref('preset:');
const spawnDelivery = ref<'notification' | 'assistant' | 'bot' | 'none'>('notification');
const spawnDeliveryBotId = ref('assistant');

const draftCode = ref('');
const draftPrompt = ref('');

const runs = ref<AutomationRunRecord[]>([]);
const loadingRuns = ref(false);
const saving = ref(false);
const running = ref(false);
const deleting = ref(false);
const confirmingDelete = ref(false);
const error = ref('');

const localTimezone = () => Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';

const projectOptions = computed(() => [
  { value: null, label: 'All projects (workspace)' },
  ...props.projects.map((p) => ({ value: p.id as string | null, label: p.name }))
]);

const botOptions = computed(() => {
  const list = props.bots.length ? props.bots : [{ id: 'assistant', name: 'Assistant' }];
  return list.map((b) => ({ value: b.id, label: b.name }));
});

const harnessOptions = computed(() => {
  const available = props.harnesses.length ? props.harnesses : ROUTINE_HARNESSES;
  return available.map((h) => ({ value: h, label: harnessLabel(h) }));
});

const spawnLaunchOptions = computed(() => [
  { value: 'preset:', label: 'Default preset' },
  ...props.presets
    .filter((p) => p.harness === spawnHarness.value)
    .map((p) => ({ value: `preset:${p.name}`, label: `Preset: ${p.name}` })),
  ...(props.models[spawnHarness.value] ?? [])
    .map((m) => ({ value: `model:${m.id}`, label: m.label, ...(m.provider ? { description: m.provider } : {}) }))
]);

const formattedState = computed(() => {
  if (!props.automation || props.automation.state === null || props.automation.state === undefined) return 'Empty (null)';
  try {
    return JSON.stringify(props.automation.state, null, 2);
  } catch {
    return String(props.automation.state);
  }
});

function populateFromRecord(record: AutomationRecord | null): void {
  error.value = '';
  confirmingDelete.value = false;
  if (!record) {
    actionType.value = 'code';
    draftName.value = '';
    draftProjectId.value = null;
    draftActive.value = true;
    triggerKind.value = 'every';
    triggerValue.value = '5m';
    draftTimezone.value = localTimezone();
    draftExpires.value = '';
    targetKind.value = 'wake_bot';
    targetBotId.value = props.bots[0]?.id ?? 'assistant';
    targetProcessId.value = props.sessions[0]?.processId ?? '';
    spawnHarness.value = props.harnesses.includes('claude') ? 'claude' : props.harnesses[0] ?? 'claude';
    spawnLaunchKey.value = 'preset:';
    spawnDelivery.value = 'notification';
    spawnDeliveryBotId.value = props.bots[0]?.id ?? 'assistant';
    draftCode.value = '';
    draftPrompt.value = '';
    runs.value = [];
    return;
  }

  actionType.value = record.action.type;
  draftName.value = record.name;
  draftProjectId.value = record.project_id;
  draftActive.value = record.status === 'active';
  draftTimezone.value = record.timezone;
  draftExpires.value = record.expires_at ?? '';

  if (record.trigger.type === 'every') {
    triggerKind.value = 'every';
    triggerValue.value = record.trigger.every;
  } else if (record.trigger.type === 'cron') {
    triggerKind.value = 'cron';
    triggerValue.value = record.trigger.cron;
  } else {
    triggerKind.value = 'at';
    triggerValue.value = record.trigger.at;
  }

  if (record.target.type === 'wake_bot') {
    targetKind.value = 'wake_bot';
    targetBotId.value = record.target.bot_id;
  } else if (record.target.type === 'wake_session') {
    targetKind.value = 'wake_session';
    targetProcessId.value = record.target.process_id;
  } else {
    targetKind.value = 'spawn_agent';
    spawnHarness.value = record.target.harness;
    spawnLaunchKey.value = record.target.model ? `model:${record.target.model}` : `preset:${record.target.preset ?? ''}`;
    spawnDelivery.value = record.target.delivery;
    spawnDeliveryBotId.value = record.target.delivery_bot_id ?? props.bots[0]?.id ?? 'assistant';
  }

  if (record.action.type === 'code') {
    draftCode.value = record.action.code;
    draftPrompt.value = '';
  } else {
    draftCode.value = '';
    draftPrompt.value = record.action.prompt;
  }
}

async function fetchRuns(): Promise<void> {
  const id = props.automation?.id;
  if (!id || !props.open) return;
  loadingRuns.value = true;
  try {
    const list = await listAutomationRuns(id, 30, props.host);
    if (props.automation?.id === id) runs.value = list;
  } catch {
    // Ignore transient run fetch failure; main record still displays.
  } finally {
    if (props.automation?.id === id) loadingRuns.value = false;
  }
}

watch(
  () => [props.open, props.automation?.id, props.revision] as const,
  ([isOpen, id], previous) => {
    if (!isOpen) return;
    if (!previous || previous[0] !== isOpen || previous[1] !== id) {
      populateFromRecord(props.automation);
    }
    if (id) void fetchRuns();
  },
  { immediate: true }
);

function changeTriggerKind(next: 'every' | 'cron' | 'at'): void {
  triggerKind.value = next;
  if (!props.automation) {
    triggerValue.value = next === 'every' ? '5m' : next === 'cron' ? '*/15 * * * *' : '+10m';
  }
}

function buildTrigger(): AutomationTrigger {
  const val = triggerValue.value.trim();
  const tz = draftTimezone.value.trim() || undefined;
  if (triggerKind.value === 'every') return { type: 'every', every: val, ...(tz ? { tz } : {}) };
  if (triggerKind.value === 'cron') return { type: 'cron', cron: val, ...(tz ? { tz } : {}) };
  return { type: 'at', at: val, ...(tz ? { tz } : {}) };
}

function buildTarget(): AutomationTarget {
  if (targetKind.value === 'wake_bot') {
    return { type: 'wake_bot', bot_id: targetBotId.value };
  }
  if (targetKind.value === 'wake_session') {
    return { type: 'wake_session', process_id: targetProcessId.value.trim() };
  }
  const preset = spawnLaunchKey.value.startsWith('preset:') ? spawnLaunchKey.value.slice(7) || undefined : undefined;
  const model = spawnLaunchKey.value.startsWith('model:') ? spawnLaunchKey.value.slice(6) || undefined : undefined;
  return {
    type: 'spawn_agent',
    harness: spawnHarness.value as 'claude' | 'codex' | 'opencode' | 'agy',
    ...(preset ? { preset } : {}),
    ...(model ? { model } : {}),
    delivery: spawnDelivery.value,
    ...(spawnDelivery.value === 'bot' ? { delivery_bot_id: spawnDeliveryBotId.value } : {})
  };
}

function buildAction(): AutomationAction {
  if (props.automation?.action.type === 'code') {
    return props.automation.action;
  }
  if (actionType.value === 'code') {
    return { type: 'code', code: draftCode.value };
  }
  return { type: 'prompt', prompt: draftPrompt.value };
}

async function toggleActive(active: boolean): Promise<void> {
  draftActive.value = active;
  if (!props.automation || props.automation.status === 'done') return;
  saving.value = true;
  error.value = '';
  try {
    const updated = await updateAutomation(props.automation.id, { status: active ? 'active' : 'paused' }, props.host);
    emit('saved', updated);
  } catch (cause) {
    draftActive.value = !active;
    error.value = cause instanceof Error ? cause.message : String(cause);
  } finally {
    saving.value = false;
  }
}

async function save(): Promise<void> {
  saving.value = true;
  error.value = '';
  try {
    const trigger = buildTrigger();
    const target = buildTarget();
    const action = buildAction();
    const expiresTrimmed = draftExpires.value.trim();

    if (!props.automation) {
      const created = await createAutomation(
        {
          name: draftName.value.trim() || 'Untitled automation',
          ...(draftProjectId.value ? { project_id: draftProjectId.value } : {}),
          trigger,
          timezone: draftTimezone.value.trim() || 'UTC',
          ...(expiresTrimmed ? { expires: expiresTrimmed } : {}),
          action,
          target,
          enabled: draftActive.value
        },
        props.host
      );
      emit('saved', created);
      emit('close');
    } else {
      const updated = await updateAutomation(
        props.automation.id,
        {
          name: draftName.value.trim(),
          project_id: draftProjectId.value,
          ...(props.automation.status !== 'done' ? { status: draftActive.value ? 'active' : 'paused' } : {}),
          trigger,
          timezone: draftTimezone.value.trim() || 'UTC',
          expires: expiresTrimmed || null,
          ...(action.type === 'prompt' ? { action } : {}),
          target
        },
        props.host
      );
      emit('saved', updated);
      await fetchRuns();
    }
  } catch (cause) {
    error.value = cause instanceof Error ? cause.message : String(cause);
  } finally {
    saving.value = false;
  }
}

async function runNow(): Promise<void> {
  if (!props.automation) return;
  running.value = true;
  error.value = '';
  try {
    await runAutomationNow(props.automation.id, props.host);
    await fetchRuns();
  } catch (cause) {
    error.value = cause instanceof Error ? cause.message : String(cause);
  } finally {
    running.value = false;
  }
}

async function remove(): Promise<void> {
  if (!props.automation) return;
  deleting.value = true;
  error.value = '';
  try {
    await deleteAutomation(props.automation.id, props.host);
    emit('deleted', props.automation.id);
    emit('close');
  } catch (cause) {
    error.value = cause instanceof Error ? cause.message : String(cause);
  } finally {
    deleting.value = false;
  }
}

function close(): void {
  confirmingDelete.value = false;
  emit('close');
}
</script>
