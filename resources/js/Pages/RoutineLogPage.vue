<template>
  <div class="flex h-dvh min-h-0 flex-col overflow-hidden bg-[#080808] text-foreground">
    <header data-titlebar class="flex h-11 shrink-0 items-center gap-3 px-3">
      <Button variant="ghost" size="icon" class="h-8 w-8 rounded-tab text-muted-foreground" aria-label="Back to Automations" as-child>
        <RouterLink :to="{ name: 'routines', query: selectedHost ? { host: selectedHost } : {} }"><ArrowLeft class="h-4 w-4" /></RouterLink>
      </Button>
      <div class="min-w-0 flex-1">
        <h1 class="text-sm font-semibold">Reports</h1>
        <p class="truncate text-[11px] text-muted-foreground">What automation runs reported.</p>
      </div>
      <SettingsChoice v-if="hostOptions.length > 1" :model-value="selectedHost" :options="hostOptions" aria-label="Host" class="h-7 w-36 shrink-0 text-xs" @update:model-value="selectHost" />
    </header>

    <main class="mx-1.5 mb-1.5 min-h-0 flex-1 overflow-hidden rounded-xl border-t border-white/5 bg-background">
      <div class="h-full overflow-y-auto">
        <div class="mx-auto w-full max-w-[44rem] px-3 pb-10 pt-4 sm:px-4">
          <p v-if="error" role="alert" class="mb-4 rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">{{ error }}</p>

          <div v-if="filters.length > 2" class="mb-4 flex flex-wrap gap-1" role="radiogroup" aria-label="Automation">
            <button
              v-for="option in filters"
              :key="option.id"
              type="button"
              role="radio"
              :aria-checked="filter === option.id"
              class="h-6 rounded-full px-2.5 text-xs transition-colors"
              :class="filter === option.id ? 'bg-white/[0.09] text-foreground' : 'text-muted-foreground hover:text-foreground'"
              @click="setFilter(option.id)"
            >{{ option.label }}</button>
          </div>

          <div v-if="!loaded" class="space-y-3" aria-busy="true">
            <div v-for="index in 3" :key="index" class="h-16 animate-pulse rounded-lg bg-card/60" />
          </div>
          <p v-else-if="!runs.length" class="py-16 text-center text-xs text-muted-foreground">No reports yet. Each run's output appears here.</p>
          <template v-else>
            <AutomationRunList :runs="runs" :automations="automations" :now="now" @open="openRun" />
            <Button v-if="hasMore" variant="ghost" size="sm" class="-ml-2 mt-2 h-7 px-2 text-xs text-muted-foreground" :disabled="loadingMore" @click="loadMore">Show more</Button>
          </template>
        </div>
      </div>
    </main>

    <AutomationReportDialog :run="reportRun" :title="automationName(reportRun?.automation_id)" :now="now" @close="reportRun = null" @open-conversation="openConversation" />
    <RoutineRunDialog :process-id="runProcessId" :title="runTitle" @close="runProcessId = null" />
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { ArrowLeft } from 'lucide-vue-next';
import AutomationReportDialog from '../Components/automations/AutomationReportDialog.vue';
import AutomationRunList from '../Components/automations/AutomationRunList.vue';
import RoutineRunDialog from '../Components/routines/RoutineRunDialog.vue';
import SettingsChoice from '../Components/settings/SettingsChoice.vue';
import { Button } from '../Components/ui/button';
import {
  getAutomationRun,
  listAutomationLog,
  listAutomations,
  type AutomationRecord,
  type AutomationRunRecord
} from '../lib/automations';
import { readHosts, type PeerHost } from '../lib/hosts';
import { useTopicRefresh } from '../lib/serverQuery';

const PAGE = 30;
const route = useRoute();
const router = useRouter();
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

const automations = ref<AutomationRecord[]>([]);
const runs = ref<AutomationRunRecord[]>([]);
const filter = ref('all');
const loaded = ref(false);
const loadingMore = ref(false);
const hasMore = ref(false);
const error = ref('');
const reportRun = ref<AutomationRunRecord | null>(null);
const runProcessId = ref<string | null>(null);
const runTitle = ref('');
const now = ref(Date.now());
const clock = setInterval(() => { now.value = Date.now(); }, 30_000);
onBeforeUnmount(() => clearInterval(clock));

const filters = computed(() => [{ id: 'all', label: 'All' }, ...automations.value.map((item) => ({ id: item.id, label: item.name }))]);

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
    // Keep snapshot.
  }
}

async function loadHosts(): Promise<void> {
  try {
    const overview = await readHosts();
    peers.value = overview.peers;
  } catch {
    peers.value = [];
  }
}

function page(offset: number, limit = PAGE, host = selectedHost.value): Promise<AutomationRunRecord[]> {
  return listAutomationLog({ limit, offset, ...(filter.value === 'all' ? {} : { automation_id: filter.value }) }, host);
}

let generation = 0;

async function refresh(): Promise<void> {
  const host = selectedHost.value;
  const token = ++generation;
  try {
    const wanted = Math.max(PAGE, runs.value.length);
    const [list, latest] = await Promise.all([listAutomations(host), loadRange(wanted, host), refreshReport()]);
    if (token !== generation) return;
    automations.value = list;
    runs.value = latest;
    hasMore.value = latest.length >= wanted;
    error.value = '';
  } catch (cause) {
    if (token === generation) error.value = cause instanceof Error ? cause.message : String(cause);
  } finally {
    if (token === generation) loaded.value = true;
  }
}

async function loadRange(count: number, host = selectedHost.value): Promise<AutomationRunRecord[]> {
  const result: AutomationRunRecord[] = [];
  while (result.length < count) {
    const size = Math.min(100, count - result.length);
    const batch = await page(result.length, size, host);
    result.push(...batch);
    if (batch.length < size) break;
  }
  return result;
}

async function loadMore(): Promise<void> {
  loadingMore.value = true;
  const host = selectedHost.value;
  const token = generation;
  try {
    const older = await page(runs.value.length, PAGE, host);
    if (token !== generation) return;
    const seen = new Set(runs.value.map((run) => run.id));
    runs.value = [...runs.value, ...older.filter((run) => !seen.has(run.id))];
    hasMore.value = older.length === PAGE;
  } catch (cause) {
    if (token === generation) error.value = cause instanceof Error ? cause.message : String(cause);
  } finally {
    loadingMore.value = false;
  }
}

function setFilter(id: string): void {
  if (filter.value === id) return;
  filter.value = id;
  runs.value = [];
  loaded.value = false;
  void refresh();
}

function selectHost(next: string | null): void {
  if (next === selectedHost.value) return;
  selectedHost.value = next;
  filter.value = 'all';
  automations.value = [];
  runs.value = [];
  reportRun.value = null;
  runProcessId.value = null;
  hasMore.value = false;
  error.value = '';
  loaded.value = false;
  void router.replace({ name: 'routineLog', query: next ? { host: next } : {} });
  void refresh();
}

watch(() => route.query.host, () => {
  const next = queryHost();
  if (next === selectedHost.value) return;
  selectedHost.value = next;
  filter.value = 'all';
  automations.value = [];
  runs.value = [];
  reportRun.value = null;
  runProcessId.value = null;
  hasMore.value = false;
  error.value = '';
  loaded.value = false;
  void refresh();
});

useTopicRefresh(['routines'], () => { if (!selectedHost.value) void refresh(); }, { lifecycle: true });
useTopicRefresh(['settings'], () => void loadHosts());
onMounted(() => void loadHosts());
void refresh();
</script>
