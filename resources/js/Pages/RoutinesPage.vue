<template>
  <div class="flex h-dvh min-h-0 flex-col overflow-hidden bg-[#080808] text-foreground">
    <header data-titlebar class="flex h-11 shrink-0 items-center gap-3 px-3">
      <Button variant="ghost" size="icon" class="h-8 w-8 rounded-tab text-muted-foreground" aria-label="Back" @click="goBack">
        <ArrowLeft class="h-4 w-4" />
      </Button>
      <div class="min-w-0 flex-1">
        <h1 class="text-sm font-semibold">Automations</h1>
        <p class="truncate text-[11px] text-muted-foreground">Psychoscript checks &amp; scheduled prompts.</p>
      </div>
      <SettingsChoice
        v-if="hostOptions.length > 1"
        :model-value="selectedHost"
        :options="hostOptions"
        aria-label="Host"
        class="h-7 w-36 shrink-0 text-xs"
        @update:model-value="selectHost"
      />
      <Button variant="ghost" size="sm" class="h-7 gap-1.5 px-2 text-xs text-muted-foreground" as-child>
        <RouterLink :to="{ name: 'routineLog', query: selectedHost ? { host: selectedHost } : {} }">
          <ScrollText class="h-3.5 w-3.5" />Reports
        </RouterLink>
      </Button>
      <Button size="sm" class="h-7 gap-1 px-2.5 text-xs" @click="openCreate">
        <Plus class="h-3.5 w-3.5" />New
      </Button>
    </header>

    <main class="mx-1.5 mb-1.5 min-h-0 flex-1 overflow-hidden rounded-xl border-t border-white/5 bg-background">
      <div class="h-full overflow-y-auto">
        <div class="mx-auto w-full max-w-[44rem] px-3 pb-10 pt-5 sm:px-5">
          <p v-if="error" role="alert" class="mb-4 rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
            {{ error }}
          </p>

          <div v-if="!loaded" class="space-y-3" aria-busy="true">
            <div v-for="index in 3" :key="index" class="h-16 animate-pulse rounded-lg bg-card/60" />
          </div>

          <template v-else>
            <!-- Needs you / Failures -->
            <section v-if="attention.length" aria-label="Needs attention" class="mb-7">
              <div class="mb-2 flex items-center gap-2">
                <h2 class="text-xs font-medium uppercase tracking-wider text-muted-foreground">Needs attention</h2>
              </div>
              <ul class="space-y-1.5">
                <li
                  v-for="{ automation, run } in attention"
                  :key="automation.id"
                  class="flex items-center gap-3 rounded-lg border border-destructive/25 bg-destructive/[0.06] px-3 py-2"
                >
                  <button type="button" class="min-w-0 flex-1 text-left" @click="run ? openRun(run) : openEdit(automation)">
                    <span class="flex items-center gap-2 text-[13px] font-medium">
                      <UnreadDot :urgency="run?.needs_you ? 'high' : 'normal'" />
                      <span class="truncate">{{ automation.name }}</span>
                      <Badge v-if="run" variant="outline" class="shrink-0 text-[10px]" :class="automationOutcomeTone(run.outcome, run)">
                        {{ automationOutcomeLabel(run.outcome, run) }}
                      </Badge>
                    </span>
                    <span class="mt-0.5 block truncate text-xs text-muted-foreground">
                      <template v-if="automation.consecutive_failures > 0">
                        {{ automation.consecutive_failures }} consecutive {{ automation.consecutive_failures === 1 ? 'failure' : 'failures' }}
                        <template v-if="automation.last_output"> · {{ automation.last_output }}</template>
                      </template>
                      <template v-else-if="run">
                        {{ formatRunWhen(automationRunTime(run), now) }}
                        <template v-if="run.output ?? run.excerpt"> · {{ run.output ?? run.excerpt }}</template>
                      </template>
                    </span>
                  </button>
                  <Button variant="ghost" size="sm" class="h-7 shrink-0 text-xs" @click="openEdit(automation)">Inspect</Button>
                </li>
              </ul>
            </section>

            <!-- Empty state -->
            <section v-if="!automations.length" class="rounded-lg border border-dashed border-white/[0.08] px-5 py-12 text-center">
              <p class="text-sm font-medium">No automations yet</p>
              <p class="mt-1 text-xs text-muted-foreground">
                Create a Psychoscript check that runs for zero tokens until it has something to report, or schedule a prompt.
              </p>
              <Button size="sm" class="mt-4 h-8 gap-1.5 text-xs" @click="openCreate">
                <Plus class="h-3.5 w-3.5" />Create automation
              </Button>
            </section>

            <!-- Scheduled / Active + Paused + Completed -->
            <template v-else>
              <section v-if="recurring.length" aria-label="Recurring automations" class="mb-7">
                <h2 class="mb-2 text-xs font-medium uppercase tracking-wider text-muted-foreground">Scheduled</h2>
                <ul class="-mx-2 space-y-0.5">
                  <li v-for="automation in recurring" :key="automation.id" class="flex items-center gap-3 rounded-md px-2 py-2 hover:bg-white/[0.03]">
                    <button type="button" class="min-w-0 flex-1 text-left" @click="openEdit(automation)">
                      <span class="flex items-center gap-1.5">
                        <Badge variant="outline" class="shrink-0 text-[10px]">
                          {{ automation.action.type === 'code' ? 'Script' : 'Prompt' }}
                        </Badge>
                        <span class="truncate text-[13px]" :class="automation.status === 'active' ? 'font-medium' : 'text-muted-foreground'">
                          {{ automation.name }}
                        </span>
                        <Badge variant="outline" class="shrink-0 text-[10px]" :class="automationStatusTone(automation.status)">
                          {{ automationStatusLabel(automation.status) }}
                        </Badge>
                        <Badge
                          v-if="automation.last_outcome || automation.last_run"
                          variant="outline"
                          class="shrink-0 text-[10px]"
                          :class="automationOutcomeTone(automation.last_outcome, automation.last_run)"
                        >
                          {{ automationOutcomeLabel(automation.last_outcome, automation.last_run) }}
                        </Badge>
                      </span>
                      <span class="mt-1 block truncate text-xs text-muted-foreground">
                        {{ describeTrigger(automation.trigger, now) }}
                        · {{ describeTarget(automation.target, botNames) }}
                        · {{ automation.project_name ?? 'all projects' }}
                        · {{ nextAutomationLabel(automation, now) }}
                      </span>
                      <span v-if="automation.approved_capabilities.length" class="mt-1 flex flex-wrap gap-1">
                        <span
                          v-for="cap in automation.approved_capabilities"
                          :key="cap"
                          class="rounded border border-white/[0.07] bg-white/[0.02] px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
                        >{{ cap }}</span>
                      </span>
                    </button>
                    <Switch
                      :model-value="automation.status === 'active'"
                      :disabled="automation.status === 'done'"
                      :aria-label="`Toggle ${automation.name}`"
                      @update:model-value="setActive(automation, Boolean($event))"
                    />
                  </li>
                </ul>
              </section>

              <section v-if="oneShots.length" aria-label="One-shot automations" class="mb-7">
                <h2 class="mb-2 text-xs font-medium uppercase tracking-wider text-muted-foreground">One-time</h2>
                <ul class="-mx-2 space-y-0.5">
                  <li v-for="automation in oneShots" :key="automation.id" class="flex items-center gap-3 rounded-md px-2 py-2 hover:bg-white/[0.03]">
                    <button type="button" class="min-w-0 flex-1 text-left" @click="openEdit(automation)">
                      <span class="flex items-center gap-1.5">
                        <Badge variant="outline" class="shrink-0 text-[10px]">
                          {{ automation.action.type === 'code' ? 'Script' : 'Prompt' }}
                        </Badge>
                        <span class="truncate text-[13px]" :class="automation.status === 'active' ? 'font-medium' : 'text-muted-foreground'">
                          {{ automation.name }}
                        </span>
                        <Badge variant="outline" class="shrink-0 text-[10px]" :class="automationStatusTone(automation.status)">
                          {{ automationStatusLabel(automation.status) }}
                        </Badge>
                        <Badge
                          v-if="automation.last_outcome || automation.last_run"
                          variant="outline"
                          class="shrink-0 text-[10px]"
                          :class="automationOutcomeTone(automation.last_outcome, automation.last_run)"
                        >
                          {{ automationOutcomeLabel(automation.last_outcome, automation.last_run) }}
                        </Badge>
                      </span>
                      <span class="mt-1 block truncate text-xs text-muted-foreground">
                        {{ describeTrigger(automation.trigger, now) }}
                        · {{ describeTarget(automation.target, botNames) }}
                        · {{ automation.project_name ?? 'all projects' }}
                      </span>
                    </button>
                    <Switch
                      :model-value="automation.status === 'active'"
                      :disabled="automation.status === 'done'"
                      :aria-label="`Toggle ${automation.name}`"
                      @update:model-value="setActive(automation, Boolean($event))"
                    />
                  </li>
                </ul>
              </section>

              <section v-if="recent.length" aria-label="Recent activity" class="border-t border-white/[0.06] pt-5">
                <div class="mb-2 flex items-center justify-between">
                  <h2 class="text-xs font-medium uppercase tracking-wider text-muted-foreground">Recent runs</h2>
                  <RouterLink
                    v-if="hasReports"
                    :to="{ name: 'routineLog', query: selectedHost ? { host: selectedHost } : {} }"
                    class="text-xs text-muted-foreground hover:text-foreground"
                  >All runs</RouterLink>
                </div>
                <AutomationRunList :runs="recent" :automations="automations" :now="now" @open="openRun" />
              </section>
            </template>
          </template>
        </div>
      </div>
    </main>

    <AutomationDialog
      :open="dialogOpen"
      :automation="selected"
      :now="now"
      :host="selectedHost"
      :harnesses="installedHarnesses"
      :projects="projectList"
      :bots="hostBots"
      :sessions="sessionOptions"
      :presets="presets"
      :models="models"
      :revision="revision"
      @close="closeDialog"
      @saved="replace"
      @deleted="removed"
      @open-run="openRun"
    />
    <AutomationReportDialog
      :run="reportRun"
      :title="automationName(reportRun?.automation_id)"
      :now="now"
      @close="closeReport"
      @open-conversation="openConversation"
    />
    <RoutineRunDialog :process-id="runProcessId" :title="runTitle" @close="closeRun" />
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { ArrowLeft, Plus, ScrollText } from 'lucide-vue-next';
import UnreadDot from '../Components/UnreadDot.vue';
import AutomationDialog from '../Components/automations/AutomationDialog.vue';
import AutomationReportDialog from '../Components/automations/AutomationReportDialog.vue';
import AutomationRunList from '../Components/automations/AutomationRunList.vue';
import RoutineRunDialog from '../Components/routines/RoutineRunDialog.vue';
import SettingsChoice from '../Components/settings/SettingsChoice.vue';
import { Badge } from '../Components/ui/badge';
import { Button } from '../Components/ui/button';
import { Switch } from '../Components/ui/switch';
import { useBots } from '../Composables/useBots';
import { useWorkbench } from '../Composables/useWorkbench';
import { harnessApi, typedApi } from '../api/client';
import { readHosts, type PeerHost } from '../lib/hosts';
import {
  automationOutcomeLabel,
  automationOutcomeTone,
  automationRunNeedsAttention,
  automationRunTime,
  automationStatusLabel,
  automationStatusTone,
  describeTarget,
  describeTrigger,
  formatRunWhen,
  getAutomationRun,
  listAutomationLog,
  listAutomations,
  nextAutomationLabel,
  ROUTINE_HARNESSES,
  updateAutomation,
  type AutomationRecord,
  type AutomationRunRecord
} from '../lib/automations';
import type { RoutineModelOption, RoutinePresetOption } from '../lib/routines';
import { harnessModels, harnessPresets, useTopicRefresh } from '../lib/serverQuery';
import type { HarnessInstallationRecord } from '../types';

const DAY_MS = 86_400_000;
const RECENT_MS = 12 * 3_600_000;

const router = useRouter();
const route = useRoute();
const workbench = useWorkbench();
const { settings: botSettings, all: allBots } = useBots();
const peers = ref<PeerHost[]>([]);
const queryHost = () => (typeof route.query.host === 'string' && route.query.host.trim() ? route.query.host.trim() : null);
const selectedHost = ref<string | null>(queryHost());

const connectedPeers = computed(() => peers.value.filter((peer) => peer.link.state === 'connected' && peer.show_agents));
const hostOptions = computed(() => {
  const names = new Set(connectedPeers.value.map((peer) => peer.name));
  const options: Array<{ value: string | null; label: string }> = [
    { value: null, label: 'This host' },
    ...connectedPeers.value.map((peer) => ({ value: peer.name as string | null, label: peer.name }))
  ];
  if (selectedHost.value && !names.has(selectedHost.value)) {
    options.push({ value: selectedHost.value, label: `${selectedHost.value} (offline)` });
  }
  return options;
});

const hostBots = computed(() => {
  const host = selectedHost.value;
  if (!host) return botSettings.value.bots;
  return allBots.value
    .filter((bot) => bot.host === host)
    .map((bot) => ({ ...bot, id: bot.id.startsWith(`${host}:`) ? bot.id.slice(host.length + 1) : bot.id }));
});

const botNames = computed(() => new Map(hostBots.value.map((bot) => [bot.id, bot.name])));

const sessionOptions = computed(() =>
  workbench.projects.value.flatMap((group) =>
    group.processes
      .filter((p) => p.kind === 'agent' && p.status === 'running')
      .map((p) => ({ processId: p.id, label: `${p.name} (${group.project.name})` }))
  )
);

const remoteHarnesses = ref<HarnessInstallationRecord[]>([]);
const automations = ref<AutomationRecord[]>([]);
const latest = ref<AutomationRunRecord[]>([]);
const presets = ref<RoutinePresetOption[]>([]);
const models = ref<Record<string, RoutineModelOption[]>>({});
const loaded = ref(false);
const error = ref('');
const revision = ref(0);

const selectedId = ref('');
const createOpen = ref(false);
const dialogOpen = computed(() => createOpen.value || Boolean(selected.value));
const selected = computed(() => automations.value.find((item) => item.id === selectedId.value) ?? null);

const reportRun = ref<AutomationRunRecord | null>(null);
const runProcessId = ref<string | null>(null);
const runTitle = ref('');

const now = ref(Date.now());
const clock = setInterval(() => { now.value = Date.now(); }, 30_000);

const projectList = computed(() => {
  const host = selectedHost.value;
  return workbench.projects.value
    .filter((group) => (host
      ? group.project.host === host || Boolean(group.project.remotes?.some((remote) => remote.host === host))
      : !group.project.host))
    .map((group) => ({ id: group.project.id, name: group.project.name }));
});

const installedHarnesses = computed(() => (selectedHost.value ? remoteHarnesses.value : workbench.harnesses.value)
  .filter((install) => install.status === 'available' && (ROUTINE_HARNESSES as readonly string[]).includes(install.harness))
  .map((install) => install.harness));

const attention = computed(() => automations.value.flatMap((automation) => {
  if (automation.waiting_run) return [{ automation, run: automation.waiting_run }];
  const run = automation.last_run;
  const runAtt = run ? automationRunNeedsAttention(run) : false;
  if (!runAtt && automation.consecutive_failures <= 0) return [];
  const at = run ? automationRunTime(run) : Date.parse(automation.updated_at);
  return (run?.needs_you || automation.consecutive_failures > 0 || now.value - at < DAY_MS)
    ? [{ automation, run }]
    : [];
}));

const recurring = computed(() => automations.value.filter((item) => item.trigger.type !== 'at'));
const oneShots = computed(() => automations.value
  .filter((item) => item.trigger.type === 'at')
  .sort((left, right) => {
    const lt = left.trigger.type === 'at' ? Date.parse(left.trigger.at) : 0;
    const rt = right.trigger.type === 'at' ? Date.parse(right.trigger.at) : 0;
    return lt - rt;
  }));

const recent = computed(() => {
  const shown = new Set(attention.value.map((item) => item.run?.id).filter(Boolean));
  return latest.value.filter((run) => !shown.has(run.id) && now.value - automationRunTime(run) < RECENT_MS);
});
const hasReports = computed(() => latest.value.length > 0);

let refreshGeneration = 0;
let optionsGeneration = 0;

async function loadHosts(): Promise<void> {
  try {
    const overview = await readHosts();
    peers.value = overview.peers;
  } catch {
    peers.value = [];
  }
}

async function refresh(): Promise<void> {
  const host = selectedHost.value;
  const token = ++refreshGeneration;
  try {
    const [nextList, nextLatest] = await Promise.all([
      listAutomations(host),
      listAutomationLog({ limit: 15 }, host),
      refreshReport()
    ]);
    if (token !== refreshGeneration) return;
    automations.value = nextList;
    latest.value = nextLatest;
    revision.value += 1;
    error.value = '';
    openRequestedAutomation();
  } catch (cause) {
    if (token === refreshGeneration) error.value = cause instanceof Error ? cause.message : String(cause);
  } finally {
    if (token === refreshGeneration) loaded.value = true;
  }
}

async function loadLaunchOptions(): Promise<void> {
  const host = selectedHost.value;
  const token = ++optionsGeneration;
  try {
    if (host) {
      const typed = typedApi();
      const [harnessResult, presetSettings, catalog] = await Promise.all([
        (typed ? harnessApi.list(host) : window.patterm.call('harness_list', {}, host)) as Promise<{ harnesses?: HarnessInstallationRecord[] } | HarnessInstallationRecord[]>,
        (typed ? harnessApi.presets(host) : window.patterm.call('harness_presets', {}, host)).catch(() => ({ presets: [] })) as Promise<{ presets?: RoutinePresetOption[] } | null>,
        (typed ? harnessApi.models(host) : window.patterm.call('harness_models', {}, host)).catch(() => ({ providers: {} })) as Promise<{ providers?: Record<string, { models: RoutineModelOption[] } | null> } | null>
      ]);
      if (token !== optionsGeneration) return;
      remoteHarnesses.value = Array.isArray(harnessResult) ? harnessResult : harnessResult?.harnesses ?? [];
      presets.value = (presetSettings?.presets ?? []).map((preset) => ({ harness: preset.harness, name: preset.name }));
      models.value = Object.fromEntries(Object.entries(catalog?.providers ?? {}).map(([harness, provider]) => [harness, provider?.models ?? []]));
      return;
    }
    remoteHarnesses.value = [];
    const [presetSettings, catalog] = await Promise.all([
      harnessPresets<{ presets: RoutinePresetOption[] }>().then((settings) => settings ?? { presets: [] }),
      harnessModels<{ providers: Record<string, { models: RoutineModelOption[] } | null> }>()
    ]);
    if (token !== optionsGeneration) return;
    presets.value = presetSettings.presets.map((preset) => ({ harness: preset.harness, name: preset.name }));
    models.value = Object.fromEntries(Object.entries(catalog.providers).map(([harness, provider]) => [harness, provider?.models ?? []]));
  } catch {
    // Catalogue optional; default presets remain selectable.
  }
}

function selectHost(next: string | null): void {
  if (next === selectedHost.value) return;
  selectedHost.value = next;
  selectedId.value = '';
  createOpen.value = false;
  reportRun.value = null;
  runProcessId.value = null;
  automations.value = [];
  latest.value = [];
  remoteHarnesses.value = [];
  presets.value = [];
  models.value = {};
  error.value = '';
  loaded.value = false;
  void router.replace({ name: 'routines', query: next ? { host: next } : {} });
  void refresh();
  void loadLaunchOptions();
}

useTopicRefresh(['routines'], () => { if (!selectedHost.value) void refresh(); }, { lifecycle: true });
useTopicRefresh(['settings'], () => void loadHosts());

let activityTimer: ReturnType<typeof setTimeout> | null = null;
watch(workbench.revision, () => {
  activityTimer ??= setTimeout(() => { activityTimer = null; void refresh(); }, 1_000);
});

onMounted(() => {
  void loadHosts();
  void refresh().then(openRequestedRun);
  void openRequestedReport();
  void loadLaunchOptions();
});

watch(() => route.query.host, () => {
  const next = queryHost();
  if (next === selectedHost.value) return;
  selectedHost.value = next;
  selectedId.value = '';
  createOpen.value = false;
  reportRun.value = null;
  runProcessId.value = null;
  automations.value = [];
  latest.value = [];
  remoteHarnesses.value = [];
  presets.value = [];
  models.value = {};
  error.value = '';
  loaded.value = false;
  void refresh().then(openRequestedRun);
  void openRequestedReport();
  void loadLaunchOptions();
});

watch(() => route.query.report, (runId, previous) => {
  if (!runId && previous) reportRun.value = null;
  else void openRequestedReport();
});
watch(() => route.query.run, (processId, previous) => {
  if (!processId && previous) runProcessId.value = null;
  else openRequestedRun();
});
watch(() => route.query.automation, () => openRequestedAutomation());

onBeforeUnmount(() => {
  clearInterval(clock);
  if (activityTimer) clearTimeout(activityTimer);
});

function openCreate(): void {
  selectedId.value = '';
  createOpen.value = true;
}

function openEdit(automation: AutomationRecord): void {
  createOpen.value = false;
  selectedId.value = automation.id;
}

function closeDialog(): void {
  createOpen.value = false;
  selectedId.value = '';
  if (route.query.automation) {
    void router.replace({ name: 'routines', query: selectedHost.value ? { host: selectedHost.value } : {} });
  }
}

function replace(automation: AutomationRecord): void {
  const exists = automations.value.some((entry) => entry.id === automation.id);
  automations.value = exists
    ? automations.value.map((entry) => (entry.id === automation.id ? automation : entry))
    : [automation, ...automations.value];
}

function removed(automationId: string): void {
  selectedId.value = '';
  createOpen.value = false;
  automations.value = automations.value.filter((entry) => entry.id !== automationId);
}

async function setActive(automation: AutomationRecord, active: boolean): Promise<void> {
  if (automation.status === 'done') return;
  const host = selectedHost.value;
  replace({ ...automation, status: active ? 'active' : 'paused' });
  try {
    const updated = await updateAutomation(automation.id, { status: active ? 'active' : 'paused' }, host);
    if (selectedHost.value === host) replace(updated);
  } catch (cause) {
    if (selectedHost.value === host) {
      replace(automation);
      error.value = cause instanceof Error ? cause.message : String(cause);
    }
  }
}

function automationName(automationId: string | undefined): string {
  return automations.value.find((entry) => entry.id === automationId)?.name ?? 'Automation run';
}

function openRun(run: AutomationRunRecord): void {
  if (run.live && run.process_id && !run.report && !run.output) {
    runTitle.value = automationName(run.automation_id);
    runProcessId.value = run.process_id;
    return;
  }
  reportRun.value = run;
}

function openConversation(run: AutomationRunRecord): void {
  if (!run.process_id) return;
  reportRun.value = null;
  runTitle.value = automationName(run.automation_id);
  runProcessId.value = run.process_id;
}

async function refreshReport(): Promise<void> {
  if (!reportRun.value) return;
  try {
    reportRun.value = await getAutomationRun(reportRun.value.id, selectedHost.value);
  } catch {
    // Keep last visible snapshot if deleted mid-view.
  }
}

async function openRequestedReport(): Promise<void> {
  const runId = typeof route.query.report === 'string' ? route.query.report : null;
  const host = queryHost();
  if (!runId) return;
  try {
    const run = await getAutomationRun(runId, host);
    if (route.query.report === runId && queryHost() === host) reportRun.value = run;
  } catch (cause) {
    if (route.query.report === runId && queryHost() === host) error.value = cause instanceof Error ? cause.message : String(cause);
  }
}

function closeReport(): void {
  reportRun.value = null;
  if (route.query.report) void router.replace({ name: 'routines', query: selectedHost.value ? { host: selectedHost.value } : {} });
}

function openRequestedRun(): void {
  const processId = typeof route.query.run === 'string' ? route.query.run : null;
  if (!processId) return;
  runTitle.value = automations.value.find((entry) => entry.last_run?.process_id === processId)?.name ?? 'Automation run';
  runProcessId.value = processId;
}

function closeRun(): void {
  runProcessId.value = null;
  if (route.query.run) void router.replace({ name: 'routines', query: selectedHost.value ? { host: selectedHost.value } : {} });
}

function openRequestedAutomation(): void {
  const automationId = typeof route.query.automation === 'string' ? route.query.automation : null;
  if (!automationId) return;
  if (automations.value.some((entry) => entry.id === automationId)) {
    selectedId.value = automationId;
  }
}

function goBack(): void {
  if (typeof window.history.state?.back === 'string') router.back();
  else void router.push({ name: 'projects' });
}
</script>
