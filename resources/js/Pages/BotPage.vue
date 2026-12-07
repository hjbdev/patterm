<template>
  <div ref="root" class="flex h-full min-h-0 flex-col" :class="!tiled && 'bg-background'">
    <div v-if="!row" class="p-5 text-sm text-muted-foreground">This bot no longer exists. Manage bots in Settings › Bots.</div>
    <div v-else class="flex min-h-0 flex-1">
      <div
        class="flex min-h-0 min-w-0 flex-1 flex-col"
        :class="tiled && ['overflow-hidden rounded-xl border bg-background transition-colors duration-150', panels.focus.value === 'chat' ? 'border-white/30' : 'border-white/[0.06]']"
        @pointerenter="panels.hover('chat')"
      >
        <!-- Laid out like an agent's header, lined up with the conversation,
             with a way back to the list on a phone. -->
        <header class="relative z-10 shrink-0 bg-background" :class="phoneLayout ? 'pb-1' : 'pb-3 pt-4'">
          <div class="mx-auto flex w-full items-center" :class="phoneLayout ? 'h-12 gap-1.5 pl-1 pr-1.5' : 'max-w-[var(--patterm-conversation-max-width,50rem)] gap-3 px-4'">
            <PhoneBackButton v-if="phoneLayout && route.name === 'bot'" :waiting="waiting" @back="back" />
            <BotAvatar :avatar="row.bot.avatar" :size="28" :activity="row.activity" motion />
            <div class="min-w-0 flex-1">
              <div class="truncate text-sm font-medium">{{ row.bot.name }}<span v-if="row.bot.host" class="ml-1.5 font-normal text-muted-foreground">{{ row.bot.host }}</span></div>
              <div class="truncate text-xs text-muted-foreground">{{ purviewLabel }}</div>
            </div>
            <button v-if="browser?.running" type="button" :class="CHIP" @click="openPeek({ kind: 'browser' })"><Globe :class="CHIP_ICON" /><span :class="CHIP_LABEL">Browser</span><span v-if="browser.help" class="h-1.5 w-1.5 rounded-full bg-foreground" aria-label="needs you" /></button>
            <SecretsChip v-if="row.session && hasSecrets(row.session.processId)" :process-id="row.session.processId" />
            <Button v-if="row.waitingHelper && row.waitingHelperProjectId" variant="ghost" size="sm" class="h-7 text-xs text-warning hover:text-warning" @click="openHelper">Open waiting helper</Button>
            <Button v-if="relay?.voice.available || mode === 'voice'" variant="ghost" size="icon" class="h-8 w-8 rounded-tab" :disabled="!live" :aria-pressed="mode === 'voice'" :aria-label="mode === 'voice' ? 'Back to chat' : 'Voice call'" :title="mode === 'voice' ? 'Back to chat' : 'Voice call'" @click="mode = mode === 'voice' ? 'chat' : 'voice'">
              <MessageSquare v-if="mode === 'voice'" class="h-4 w-4" />
              <AudioLines v-else class="h-4 w-4" />
            </Button>
            <DropdownMenu>
              <DropdownMenuTrigger as-child>
                <Button variant="ghost" size="icon" class="h-8 w-8 rounded-tab text-muted-foreground" aria-label="Bot actions"><MoreHorizontal class="h-4 w-4" /></Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" class="w-48">
                <template v-if="relay?.focus.allowed">
                  <DropdownMenuItem role="menuitemcheckbox" :aria-checked="relay.focus.enabled" @select="toggleFocus(!relay.focus.enabled)">
                    <span class="flex-1">Focus mode</span>
                    <Check v-if="relay.focus.enabled" class="h-4 w-4 text-muted-foreground" aria-hidden="true" />
                  </DropdownMenuItem>
                  <DropdownMenuSeparator />
                </template>
                <DropdownMenuItem :disabled="busy" @select="restart(false)">Restart</DropdownMenuItem>
                <DropdownMenuItem :disabled="busy" @select="restart(true)">New conversation</DropdownMenuItem>
                <DropdownMenuSeparator />
                <DropdownMenuItem :disabled="!row.session?.processId" @select="workLogOpen = true">Work log</DropdownMenuItem>
                <DropdownMenuItem :disabled="!projectId" @select="openPeek({ kind: 'context' })">Session context</DropdownMenuItem>
                <!-- A paired host's bot is set up and pinned on that host. -->
                <DropdownMenuItem v-if="!row.bot.host" @select="togglePinned(!row.bot.pinned)">{{ row.bot.pinned ? 'Unpin from rail' : 'Pin to rail' }}</DropdownMenuItem>
                <DropdownMenuItem v-if="!row.bot.host" @select="openSettings">Bot settings</DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        </header>
        <!-- Held items show while focused, and after a delivery that failed. -->
        <div v-if="relay && (relay.focus.enabled || relay.focus.pending)" class="flex shrink-0 items-center gap-2 border-b border-white/[0.06] py-1.5 pl-4 pr-2 text-xs text-muted-foreground" role="status">
          <span class="min-w-0 flex-1 truncate">
            <span class="text-foreground">{{ relay.focus.enabled ? 'Focus' : 'Not delivered' }}</span>
            · {{ relay.focus.pending ? `${relay.focus.pending} held` : 'Nothing held yet' }}
          </span>
          <Button variant="ghost" size="sm" class="h-6 shrink-0 px-2 text-xs" @click="toggleFocus(false)">{{ relay.focus.enabled ? 'End focus' : 'Deliver' }}</Button>
        </div>
        <p v-if="error && row.session?.processId" role="alert" class="shrink-0 border-b border-white/[0.06] px-4 py-1.5 text-xs text-destructive">{{ error }}</p>
        <div v-if="row.session?.processId && !live && mode === 'chat'" class="flex shrink-0 items-center justify-between gap-2 border-b border-white/[0.06] px-4 py-1.5 text-xs text-muted-foreground" role="status">
          <span>{{ row.bot.name }} has stopped.</span>
          <Button size="sm" variant="outline" class="h-6 px-2 text-xs" :disabled="busy" @click="restart(false)">Start again</Button>
        </div>
        <div class="relative min-h-0 min-w-0 flex-1">
          <!-- The transcript fades in under the header, as on an agent's page. -->
          <div v-if="live" class="pointer-events-none absolute inset-x-0 top-0 z-10 h-8 bg-gradient-to-b from-background to-transparent" aria-hidden="true" />
          <!-- Dedicated user-facing bot chat; full work log opens on demand.
               The chat stays mounted during a voice call, so its draft survives. -->
          <div v-if="row.session?.processId" v-show="mode === 'chat'" class="h-full">
            <BotChat
              :bot-id="row.bot.id"
              :bot-name="row.bot.name"
              :process-id="row.session.processId"
              :live="live"
              :busy="busy"
              class="h-full"
              @transcript="onTranscript"
            />
          </div>
          <AssistantVoice v-if="live && mode === 'voice'" :key="`voice-${row.bot.id}`" :transcript="transcript" :stream-status="streamStatus" :bot-id="row.bot.id" :bot-name="row.bot.name" :process-id="row.session?.processId ?? undefined" wide @end="mode = 'chat'" />
          <div v-if="!row.session?.processId" class="flex h-full flex-col items-center justify-center gap-3 p-6 text-center">
            <BotAvatar :avatar="row.bot.avatar" :size="72" motion />
            <p class="text-sm text-muted-foreground">{{ busy || !row.session ? `Starting ${row.bot.name}…` : `${row.bot.name} has stopped.` }}</p>
            <Button v-if="(row.session || error) && !busy" size="sm" @click="restart(false)">Start again</Button>
            <p v-if="error" role="alert" class="max-w-sm text-xs text-destructive">{{ error }}</p>
          </div>
        </div>
      </div>
      <!-- Panels pinned beside the bot tile at its right, matching agent pages;
           without room or on a phone, peeks fall back to a sheet. -->
      <PinnedZone v-if="panels.available.value && row.session && projectId" ref="zone" :panels="panels">
        <template #panel="{ kind }">
          <PinnedPanel
            :kind="kind"
            :project-id="projectId"
            :session="row.session"
            :browser="panels.browserPeek.value"
            :image="panels.imagePeek.value"
            @peek="openPeek"
            @image="panels.imagePeek.value = $event"
            @browser-opened="browserOpened"
          />
        </template>
      </PinnedZone>
      <Sheet :open="sheetOpen" @update:open="open => { if (!open) close() }">
        <SheetContent side="right" hide-close aria-describedby="" class="flex w-[85vw] flex-col gap-0 border-border/30 p-0 pt-[env(safe-area-inset-top)] max-sm:w-full max-sm:max-w-none" :class="peek?.kind === 'context' ? 'max-w-sm' : peek?.kind === 'browser' ? 'max-w-4xl' : 'max-w-2xl'" @open-auto-focus="focusSheet" @close-auto-focus="returnFocus">
          <SheetTitle class="sr-only">{{ peekLabel }}</SheetTitle>
          <PeekPane v-if="peek && projectId && row.session" v-model:peek="peek" :project-id="projectId" :session-id="row.session.id" :process-id="row.session.processId" :summary="row.session.summary" @close="close" />
        </SheetContent>
      </Sheet>
      <Sheet :open="workLogOpen && Boolean(row.session?.processId)" @update:open="open => { workLogOpen = open }">
        <SheetContent side="right" hide-close aria-describedby="" class="flex w-[90vw] max-w-2xl flex-col gap-0 border-border/30 p-0 pt-[env(safe-area-inset-top)] max-sm:w-full max-sm:max-w-none" @close-auto-focus="returnFocus">
          <div class="flex shrink-0 items-center justify-between border-b border-white/[0.06] px-4 py-3">
            <SheetTitle class="text-sm font-medium">{{ row.bot.name }} · Work log</SheetTitle>
            <Button variant="ghost" size="sm" class="h-7 px-2 text-xs text-muted-foreground" @click="workLogOpen = false">Close</Button>
          </div>
          <div v-if="workLogOpen && row.session?.processId" class="min-h-0 flex-1">
            <IntegratedConversation
              :process-id="row.session.processId"
              hide-background
              compact-composer
              preserve-subscription
              :addressee="row.bot.name"
              :mention-agents="mentions.agents"
              :mention-processes="mentions.processes"
              :mention-launchers="mentionLaunchers"
              :restartable="true"
              :exited="!live"
              :on-new-session="() => restart(true, true)"
              :on-restart-session="() => restart(false, true)"
              class="h-full"
            />
          </div>
        </SheetContent>
      </Sheet>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, onActivated, onBeforeUnmount, onDeactivated, onMounted, ref, shallowRef, watch } from 'vue';
defineOptions({ name: 'BotPage' });
import { useRoute, useRouter } from 'vue-router';
import { AudioLines, Check, Globe, MessageSquare, MoreHorizontal } from 'lucide-vue-next';
import AssistantVoice from '../Components/Assistant/AssistantVoice.vue';
import BotAvatar from '../Components/BotAvatar.vue';
import BotChat from '../Components/BotChat.vue';
import IntegratedConversation from '../Components/IntegratedConversation.vue';
import PeekPane from '../Components/peek/PeekPane.vue';
import PinnedPanel from '../Components/tiling/PinnedPanel.vue';
import PinnedZone from '../Components/tiling/PinnedZone.vue';
import PhoneBackButton from '../Components/Phone/PhoneBackButton.vue';
import { useSidebar } from '../Components/Sidebar/sidebarContext';
import { CHIP, CHIP_ICON, CHIP_LABEL } from '../Components/session-context/rowAction';
import SecretsChip from '../Components/session-context/SecretsChip.vue';
import { Button } from '../Components/ui/button';
import { Sheet, SheetContent, SheetTitle } from '../Components/ui/sheet';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from '../Components/ui/dropdown-menu';
import { useBots } from '../Composables/useBots';
import { usePinnedPanels, workspaceTiled } from '../Composables/usePinnedPanels';
import { setViewedProcess } from '../Composables/useNotifications';
import { useWorkbench } from '../Composables/useWorkbench';
import { restartBot, startBot } from '../lib/bots';
import { harnessApi, typedApi } from '../api/client';
import { botStates, setBotFocus, startBotEvents } from '../lib/botRelay';
import type { TranscriptMessage } from '../lib/integratedConversation';
import { useBrowserState } from '../lib/browser';
import { botMentionables, mentionLaunchers as buildMentionLaunchers } from '../lib/agentMentions';
import type { HarnessPreset } from '../lib/paletteSources';
import { harnessPresets } from '../lib/serverQuery';
import type { HarnessInstallationRecord } from '../types';
import { peekedProcessId, type Peek } from '../lib/peek';
import { phoneLayout } from '../lib/phoneLayout';
import { touchScreen } from '../lib/touch';
import { onWorkspaceRequest } from '../lib/workspaceRequests';
import { hasSecrets } from '../lib/secrets';
import { nextWaiting } from '../lib/sidebarTree';

const route = useRoute();
const router = useRouter();
const { rows, setBotPinned } = useBots();
const { projects, botProjects, assistantProject, remoteAssistantProjects, harnesses } = useWorkbench();
const row = computed(() => rows.value.find((candidate) => candidate.bot.id === route.params.botId) ?? null);
const live = computed(() => Boolean(row.value?.session && !row.value.session.exitedAt));
const busy = ref(false);
const error = ref('');

// Voice and Focus mode, for bots that have them turned on.
const relay = computed(() => row.value ? botStates[row.value.bot.id] ?? null : null);
const mode = ref<'chat' | 'voice'>('chat');
const workLogOpen = ref(false);
const transcript = shallowRef<TranscriptMessage[]>([]);
const streamStatus = ref('');
onMounted(startBotEvents);
// The bot's route names it by bot ID, so the page says which process is in
// view: its replies are read here rather than announced.
const pageActive = ref(true);
const showViewed = () => setViewedProcess(pageActive.value ? row.value?.session?.processId ?? null : null);
watch(() => row.value?.session?.processId, showViewed);
watch(() => row.value?.bot.id, () => { mode.value = 'chat'; workLogOpen.value = false; });
// A call ends with voice turned off, a non-Codex profile, or a stopped bot.
watch(() => !live.value || relay.value?.voice.available === false, (unavailable) => { if (unavailable) mode.value = 'chat'; });

function onTranscript(rows: TranscriptMessage[], status: string): void {
  transcript.value = rows;
  streamStatus.value = status;
}

async function toggleFocus(enabled: boolean): Promise<void> {
  const bot = row.value?.bot;
  if (!bot) return;
  error.value = '';
  try { await setBotFocus(bot.id, enabled); } catch (caught) { error.value = caught instanceof Error ? caught.message : String(caught); }
}

async function togglePinned(pinned: boolean): Promise<void> {
  const bot = row.value?.bot;
  if (!bot || bot.host) return;
  error.value = '';
  try { await setBotPinned(bot.id, pinned); } catch (caught) { error.value = caught instanceof Error ? caught.message : String(caught); }
}

// The bot's own hidden project, where its session context lives.
const ownProject = computed(() => {
  const sessionId = row.value?.session?.id;
  const own = [...(assistantProject.value ? [assistantProject.value] : []), ...botProjects.value, ...remoteAssistantProjects.value];
  return sessionId ? own.find((project) => project.projectSessions.some((session) => session.id === sessionId)) ?? null : null;
});
const projectId = computed(() => ownProject.value?.project.id ?? null);

// The @ menu offers the bot's helpers and the agents and processes in its
// purview, which are what its tools can reach, and presets and harnesses for
// launching a helper. A paired host's bot lists that host's live agents and
// processes (with unqualified IDs for its MCP tools) and that host's presets
// and harnesses.
const mentions = computed(() => {
  const processId = row.value?.session?.processId;
  return row.value && processId
    ? botMentionables(ownProject.value, projects.value, row.value.bot.purview, processId, row.value.bot.host)
    : { agents: [], processes: [] };
});
const presets = ref<HarnessPreset[]>([]);
const remoteHarnesses = ref<HarnessInstallationRecord[]>([]);
const remotePresets = ref<HarnessPreset[]>([]);
const mentionLaunchers = computed(() => row.value?.bot.host
  ? buildMentionLaunchers(remoteHarnesses.value, remotePresets.value)
  : buildMentionLaunchers(harnesses.value, presets.value));
let launcherGeneration = 0;
watch(() => [row.value?.session?.processId, row.value?.bot.host ?? null] as const, ([processId, host]) => {
  if (!processId) return;
  const token = ++launcherGeneration;
  if (host) {
    remoteHarnesses.value = [];
    remotePresets.value = [];
    const typed = typedApi();
    void Promise.all([
      (typed ? harnessApi.list(host) : window.patterm.call('harness_list', {}, host))
        .then((result) => Array.isArray(result) ? result as HarnessInstallationRecord[] : (result as { harnesses?: HarnessInstallationRecord[] } | null)?.harnesses ?? [])
        .catch(() => [] as HarnessInstallationRecord[]),
      (typed ? harnessApi.presets(host) : window.patterm.call('harness_presets', {}, host))
        .then((result) => (result as { presets?: HarnessPreset[] } | null)?.presets ?? [])
        .catch(() => [] as HarnessPreset[])
    ]).then(([nextHarnesses, nextPresets]) => {
      if (token !== launcherGeneration) return;
      remoteHarnesses.value = nextHarnesses;
      remotePresets.value = nextPresets;
    });
    return;
  }
  void harnessPresets<{ presets?: HarnessPreset[] }>()
    .then((settings) => { if (token === launcherGeneration) presets.value = settings?.presets ?? []; })
    .catch(() => { /* Harnesses are still offered. */ });
}, { immediate: true });

const root = ref<HTMLElement | null>(null);
const zone = ref<InstanceType<typeof PinnedZone> | null>(null);
const panels = usePinnedPanels({
  sessionId: () => row.value?.session?.id ?? null,
  enabled: () => !phoneLayout.value && Boolean(row.value?.session && projectId.value),
  focusElement
});
const tiled = computed(() => panels.tiled.value);
const peek = ref<Peek | null>(null);
const peekLabel = computed(() => {
  switch (peek.value?.kind) {
    case 'browser': return 'Peek: browser';
    case 'image': return 'Peek: image';
    default: return 'Session context';
  }
});
const sheetOpen = computed(() => Boolean(row.value?.session && projectId.value && peek.value && !panels.available.value));
let observer: ResizeObserver | undefined;
let stopWorkspaceRequests: (() => void) | undefined;
function measure(): void {
  panels.room.value = root.value?.clientWidth ?? 0;
}
async function openPeek(next: Peek): Promise<void> {
  if (!panels.available.value) {
    if (next.kind === 'browser' && next.url) panels.browserPeek.value = { ...panels.browserPeek.value, opened: undefined };
    peek.value = next;
    return;
  }
  peek.value = null;
  if (next.kind === 'browser') {
    const current = panels.browserPeek.value;
    const shown = panels.pinned.value.includes('browser') && next.url === current.opened;
    panels.browserPeek.value = { url: shown ? undefined : next.url, opened: current.opened, serverProcessId: next.serverProcessId ?? null };
    panels.pin('browser');
  } else if (next.kind === 'image') {
    panels.imagePeek.value = { images: next.images, index: next.index };
    panels.pin('image');
  } else {
    panels.pin('context');
  }
}
function browserOpened(): void {
  panels.browserPeek.value = { ...panels.browserPeek.value, opened: panels.browserPeek.value.url, url: undefined };
}
watch(() => panels.available.value, (available) => {
  if (available && peek.value) void openPeek(peek.value);
});
function close(): void {
  peek.value = null;
}
function focusElement(id: string): void {
  if (id === 'chat') { focusEditor(); return; }
  const tile = root.value?.querySelector<HTMLElement>(`[data-tile-id="${CSS.escape(id)}"]`);
  (tile?.querySelector<HTMLElement>('canvas[tabindex]') ?? tile)?.focus({ preventScroll: true });
}
function focusEditor(): void {
  if (!touchScreen()) root.value?.querySelector<HTMLElement>('[data-patterm-integrated-input]')?.focus();
}
function focusSheet(event: Event): void {
  event.preventDefault();
  (event.currentTarget as HTMLElement | null)?.focus();
}
function returnFocus(event: Event): void {
  event.preventDefault();
  focusEditor();
}
watch(() => row.value?.bot.id, () => { peek.value = null; });
const shownServer = computed(() => {
  if (peek.value) return peek.value.kind === 'browser' ? peek.value.serverProcessId ?? null : null;
  return panels.available.value && panels.pinned.value.includes('browser') ? panels.browserPeek.value.serverProcessId ?? null : null;
});
watch(shownServer, (processId) => { if (pageActive.value) peekedProcessId.value = processId; });
watch(tiled, (value) => { if (pageActive.value) workspaceTiled.value = value; });

function registerWorkspaceRequests(): void {
  stopWorkspaceRequests?.();
  stopWorkspaceRequests = onWorkspaceRequest((request) => {
    if (!pageActive.value || request.kind !== 'peek' || request.sessionId !== row.value?.session?.id) return false;
    void openPeek(request.peek);
    return true;
  });
}
onMounted(() => {
  pageActive.value = true;
  showViewed();
  observer = new ResizeObserver(measure);
  if (root.value) observer.observe(root.value);
  measure();
  workspaceTiled.value = tiled.value;
  peekedProcessId.value = shownServer.value;
  registerWorkspaceRequests();
});
onActivated(() => {
  pageActive.value = true;
  showViewed();
  measure();
  registerWorkspaceRequests();
  peekedProcessId.value = shownServer.value;
  workspaceTiled.value = tiled.value;
});
onDeactivated(() => {
  pageActive.value = false;
  showViewed();
  stopWorkspaceRequests?.();
  stopWorkspaceRequests = undefined;
  peekedProcessId.value = null;
  workspaceTiled.value = false;
});
onBeforeUnmount(() => {
  pageActive.value = false;
  showViewed();
  stopWorkspaceRequests?.();
  stopWorkspaceRequests = undefined;
  observer?.disconnect();
  peekedProcessId.value = null;
  workspaceTiled.value = false;
});

// A request for help in the bot's browser opens it, once per request, so
// closing it sticks.
const browser = useBrowserState(() => (live.value ? row.value?.session?.processId : null));
const shownHelp = new Set<string>();
watch(() => browser.value?.help?.requestedAt, (requestedAt) => {
  const processId = row.value?.session?.processId;
  if (!requestedAt || !processId || shownHelp.has(`${processId}:${requestedAt}`)) return;
  shownHelp.add(`${processId}:${requestedAt}`);
  if (peek.value?.kind === 'browser') return;
  if (panels.available.value && panels.pinned.value.includes('browser')) panels.locate('browser');
  else void openPeek({ kind: 'browser' });
}, { immediate: true });

const purviewLabel = computed(() => {
  const purview = row.value?.bot.purview;
  if (!purview || purview.kind === 'none') return 'No projects';
  if (purview.kind === 'all') return 'All projects';
  const names = purview.projectIds.map((id) => projects.value.find((project) => project.project.id === id)?.project.name).filter(Boolean);
  return names.length ? names.join(', ') : 'Its projects are gone';
});

// A bot that has never run starts when it's opened: the assistant waits for
// that on a fresh install, while other bots start as soon as they're added.
// Once per bot, so a failed start shows its error rather than retrying. One
// waits while another bot's start or restart is still under way.
const opened = new Set<string>();
watch([row, busy], ([current]) => {
  if (!current || current.session || busy.value || opened.has(current.bot.id)) return;
  opened.add(current.bot.id);
  void restart(false);
}, { immediate: true });

async function restart(fresh: boolean, fromConversation = false): Promise<void> {
  const bot = row.value?.bot;
  if (!bot || busy.value) return;
  busy.value = true;
  error.value = '';
  try {
    const processId = live.value ? row.value?.session?.processId : null;
    if (processId) await restartBot(processId, fresh);
    else await startBot(bot.id, fresh);
  } catch (caught) {
    // The conversation owns its recovery panel; do not turn its failed
    // restart into a successful callback or a second page-level error.
    if (fromConversation) throw caught;
    error.value = caught instanceof Error ? caught.message : String(caught);
  } finally {
    busy.value = false;
  }
}

function openHelper(): void {
  const current = row.value;
  if (current?.waitingHelper && current.waitingHelperProjectId) void router.push({ name: 'agent', params: { projectId: current.waitingHelperProjectId, sessionId: current.waitingHelper.id } });
}

// A phone opens the bot over its list, as it does an agent: Back returns to
// the list it came from, or to the list in its place, showing the next agent
// waiting on you.
const sidebar = useSidebar();
const waiting = computed(() => nextWaiting(sidebar.tabs.value, null));
function back(): void {
  const list = router.resolve({ name: 'project', params: { projectId: route.params.projectId } });
  if (router.options.history.state.back === list.fullPath) router.back();
  else void router.replace(list);
}

function openSettings(): void {
  const bot = row.value?.bot;
  if (bot?.host) {
    const botId = bot.id.startsWith(`${bot.host}:`) ? bot.id.slice(bot.host.length + 1) : bot.id;
    void router.push({ name: 'settings', query: { tab: 'bots', host: bot.host, bot: botId } });
  } else {
    void router.push({ name: 'settings', query: { tab: 'bots', bot: bot?.id ?? '' } });
  }
}
</script>
