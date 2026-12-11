<template>
  <!-- Far-left rail in desktop sidebar mode: what the sidebar shows (Threads,
       Bots, Projects), then Search, Notifications, and the app's own pages
       pinned at the foot. -->
  <nav aria-label="Sidebar" class="flex h-full min-h-0 w-[56px] shrink-0 flex-col items-center pb-2 pt-2.5">
    <div class="flex w-full flex-col items-center gap-1.5">
      <Tooltip v-for="item in modes" :key="item.mode">
        <TooltipTrigger as-child>
          <button
            type="button"
            class="relative flex h-10 w-10 shrink-0 items-center justify-center rounded-xl transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
            :class="active(item.mode) ? 'bg-white/[0.12] text-foreground' : 'text-muted-foreground hover:bg-white/[0.06] hover:text-foreground'"
            :aria-label="item.label"
            :aria-current="active(item.mode) ? 'page' : undefined"
            @click="choose(item.mode)"
          >
            <span v-if="active(item.mode)" class="absolute -left-2 top-1/2 h-5 w-1 -translate-y-1/2 rounded-r-full bg-white" aria-hidden="true" />
            <component :is="item.icon" class="h-[18px] w-[18px]" :stroke-width="active(item.mode) ? 2.1 : 1.85" aria-hidden="true" />
            <span
              v-if="item.badge"
              class="absolute -right-0.5 -top-0.5 flex h-4 min-w-4 items-center justify-center rounded-full px-1 text-[10px] font-semibold tabular-nums leading-none"
              :class="item.badge.tone === 'amber' ? 'bg-amber-400 text-black' : 'bg-primary text-primary-foreground'"
            >{{ item.badge.count }}</span>
            <span v-else-if="item.dot" class="absolute right-1.5 top-1.5 h-2 w-2 rounded-full" :class="item.dot === 'amber' ? 'bg-amber-400' : 'bg-primary'" aria-hidden="true" />
          </button>
        </TooltipTrigger>
        <TooltipContent side="right" class="bg-popover text-popover-foreground">
          {{ item.label }}<span v-if="item.hint" class="ml-1.5 text-muted-foreground">{{ item.hint }}</span>
        </TooltipContent>
      </Tooltip>
    </div>

    <template v-if="pinnedBots.length">
      <div class="my-2 h-px w-6 shrink-0 bg-white/[0.08]" aria-hidden="true" />
      <div aria-label="Pinned bots" class="flex min-h-0 w-full flex-1 flex-col items-center gap-1.5 overflow-y-auto overflow-x-hidden py-0.5 [scrollbar-width:none]">
        <ContextMenu v-for="row in pinnedBots" :key="row.bot.id">
          <ContextMenuTrigger as-child :disabled="Boolean(row.bot.host)">
            <div class="flex shrink-0 items-center justify-center">
              <Tooltip>
                <TooltipTrigger as-child>
                  <button
                    type="button"
                    :data-pinned-bot-id="row.bot.id"
                    class="relative flex h-10 w-10 shrink-0 items-center justify-center rounded-xl transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                    :class="activeBotId === row.bot.id ? 'bg-white/[0.12] text-foreground ring-1 ring-inset ring-white/[0.16]' : 'text-muted-foreground hover:bg-white/[0.06] hover:text-foreground'"
                    :aria-label="row.bot.name"
                    :aria-current="activeBotId === row.bot.id ? 'page' : undefined"
                    @click="openBot(row.bot.id)"
                  >
                    <span v-if="activeBotId === row.bot.id" class="absolute -left-2 top-1/2 h-4 w-1 -translate-y-1/2 rounded-r-full bg-primary" aria-hidden="true" />
                    <BotAvatar :avatar="row.bot.avatar" :size="24" :activity="row.activity" :responding="row.responding" />
                    <UnreadDot v-if="botUnread(row)" class="absolute right-1 top-1" :urgency="botUnread(row)" />
                    <span v-if="row.waitingHelper" class="absolute bottom-1 right-1 h-2 w-2 rounded-full bg-amber-400" aria-hidden="true" />
                  </button>
                </TooltipTrigger>
                <TooltipContent side="right" class="bg-popover text-popover-foreground">
                  <p class="font-medium">{{ row.bot.name }}<span v-if="row.bot.host" class="ml-1.5 font-normal text-muted-foreground">{{ row.bot.host }}</span></p>
                  <p class="text-xs text-muted-foreground">{{ botLine(row) }}</p>
                </TooltipContent>
              </Tooltip>
            </div>
          </ContextMenuTrigger>
          <ContextMenuContent class="w-44">
            <ContextMenuItem @select="unpinBot(row.bot.id)">
              <PinOff class="h-4 w-4" />
              <span>Unpin from rail</span>
            </ContextMenuItem>
            <ContextMenuItem @select="openBotSettings(row.bot.id)">
              <Settings2 class="h-4 w-4" />
              <span>Bot settings</span>
            </ContextMenuItem>
          </ContextMenuContent>
        </ContextMenu>
      </div>
    </template>
    <span v-else class="flex-1" />

    <!-- Bottom utility actions -->
    <div class="flex shrink-0 flex-col items-center gap-1 border-t border-white/[0.06] pt-2">
      <Tooltip v-if="!sidecarAvailable">
        <TooltipTrigger as-child>
          <span class="flex h-9 w-9 cursor-help items-center justify-center rounded-xl text-destructive" :aria-label="`Terminal core: ${sidecarStatus}`">
            <AlertTriangle class="h-[18px] w-[18px]" aria-hidden="true" />
          </span>
        </TooltipTrigger>
        <TooltipContent side="right" class="max-w-72 bg-popover text-popover-foreground">
          <p class="font-medium">Terminal core unavailable ({{ sidecarStatus }})</p>
          <p class="mt-1 text-muted-foreground">Agent and process terminals cannot launch until the native terminal sidecar starts.</p>
        </TooltipContent>
      </Tooltip>

      <Tooltip>
        <TooltipTrigger as-child>
          <button type="button" :class="UTILITY" aria-label="Search or jump to" @click="emit('commandPalette')">
            <Search class="h-[18px] w-[18px]" aria-hidden="true" />
          </button>
        </TooltipTrigger>
        <TooltipContent side="right" class="bg-popover text-popover-foreground">Search <kbd class="ml-1 rounded border border-border/70 px-1 text-[10px]">Ctrl K</kbd></TooltipContent>
      </Tooltip>

      <NotificationTray side="right" align="end" trigger-class="h-9 w-9 rounded-xl hover:bg-white/[0.06] hover:text-foreground" />

      <Tooltip v-if="onboarding.status.value?.dismissed">
        <TooltipTrigger as-child>
          <button type="button" :class="UTILITY" aria-label="Reopen Get started" @click="void onboarding.restore()">
            <ListChecks class="h-[18px] w-[18px]" aria-hidden="true" />
          </button>
        </TooltipTrigger>
        <TooltipContent side="right" class="bg-popover text-popover-foreground">Get started</TooltipContent>
      </Tooltip>

      <Tooltip>
        <TooltipTrigger as-child>
          <button type="button" :class="UTILITY" aria-label="Scheduled" @click="emit('routines')">
            <CalendarClock class="h-[18px] w-[18px]" aria-hidden="true" />
          </button>
        </TooltipTrigger>
        <TooltipContent side="right" class="bg-popover text-popover-foreground">Scheduled</TooltipContent>
      </Tooltip>

      <Tooltip>
        <TooltipTrigger as-child>
          <button type="button" :class="UTILITY" aria-label="Usage" @click="emit('usage')">
            <Gauge class="h-[18px] w-[18px]" aria-hidden="true" />
          </button>
        </TooltipTrigger>
        <TooltipContent side="right" class="bg-popover text-popover-foreground">Usage</TooltipContent>
      </Tooltip>

      <Tooltip>
        <TooltipTrigger as-child>
          <button type="button" :class="[UTILITY, 'relative']" :aria-label="menuLabel" @click="emit('settings')">
            <Settings class="h-[18px] w-[18px]" aria-hidden="true" />
            <span v-if="updateAvailable" class="absolute right-2 top-2 h-1.5 w-1.5 rounded-full bg-primary" aria-hidden="true" />
          </button>
        </TooltipTrigger>
        <TooltipContent side="right" class="bg-popover text-popover-foreground">{{ menuLabel }}</TooltipContent>
      </Tooltip>
    </div>
  </nav>
</template>

<script setup lang="ts">
import { computed, watch, type Component } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { AlertTriangle, Bot, CalendarClock, Folders, Gauge, ListChecks, MessagesSquare, PinOff, Search, Settings, Settings2 } from 'lucide-vue-next';
import { toast } from 'vue-sonner';
import { useBots } from '../../Composables/useBots';
import { unreadUrgency, type NotificationUrgency } from '../../Composables/useNotifications';
import { useOnboarding } from '../../Composables/useOnboarding';
import { activeAgentSessions, buildAgentTabFamilies, type AgentTabFamily } from '../../lib/agentTabs';
import { allAgents as allAgentsState, allAgentsHiding, buildAllAgentsView, listedProjects } from '../../lib/allAgents';
import { botHomeProjectId, botLine, type BotRow } from '../../lib/bots';
import { activeProcesses, ownedProcessesForSessions } from '../../lib/processTabs';
import { familyAttention } from '../../lib/sidebarTree';
import { isSnoozed } from '../../lib/snooze';
import { useUpdates } from '../../lib/updates';
import type { ProjectWorkbench } from '../../types';
import BotAvatar from '../BotAvatar.vue';
import NotificationTray from '../NotificationTray.vue';
import UnreadDot from '../UnreadDot.vue';
import { ContextMenu, ContextMenuContent, ContextMenuItem, ContextMenuTrigger } from '../ui/context-menu';
import { Tooltip, TooltipContent, TooltipTrigger } from '../ui/tooltip';
import { showSidebar, useSidebarFit } from './sidebarLayout';
import { setSidebarMode, sidebarMode, type SidebarMode } from './sidebarMode';

const props = defineProps<{
  projects: ProjectWorkbench[];
  sidecarStatus: string;
  sidecarAvailable: boolean;
}>();

const emit = defineEmits<{
  commandPalette: [];
  settings: [];
  usage: [];
  routines: [];
}>();

const UTILITY = 'flex h-9 w-9 items-center justify-center rounded-xl text-muted-foreground transition-colors hover:bg-white/[0.06] hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring';

const route = useRoute();
const router = useRouter();
const { rows: botRows, hidden: botListHidden, setBotPinned } = useBots();
const { narrow } = useSidebarFit();
const onboarding = useOnboarding();

// What Threads lists, counted as its "Needs you" counts it: families in
// shown, awake projects with anyone at a prompt, stopped, asking to close, or
// with an urgent unread on them or a process they own.
const threads = computed(() => {
  const view = buildAllAgentsView(props.projects, allAgentsHiding(allAgentsState, props.projects).hidden);
  const sessions = activeAgentSessions(view.sessions.filter((session) => !botListHidden.value.sessions.has(session.id)));
  return { families: buildAgentTabFamilies(sessions, {}).filter((family) => !isSnoozed(family.root.session)), processes: activeProcesses(view.processes) };
});
const attentionView = {
  sessionActive: () => false,
  processActive: () => false,
  ownedProcesses: (family: AgentTabFamily) => ownedProcessesForSessions(family.options.map((option) => option.session), threads.value.processes),
  unreadUrgency
};
const waiting = computed(() => threads.value.families.filter((family) => familyAttention(attentionView, family)).length);
const open = computed(() => threads.value.families.length);
const activeBotId = computed(() => route.name === 'bot' ? String(route.params.botId) : null);
const pinnedBots = computed(() => botRows.value.filter((row) => row.bot.pinned));
const unpinnedBots = computed(() => botRows.value.filter((row) => !row.bot.pinned));
function botUnread(row: BotRow): NotificationUrgency | null {
  return activeBotId.value === row.bot.id ? null : unreadUrgency(row.session?.processId);
}
const botsWaiting = computed(() => unpinnedBots.value.filter((row) => row.session?.asking || row.waitingHelper).length);
const botsUnread = computed(() => unpinnedBots.value.some((row) => Boolean(botUnread(row))));

function openBot(botId: string): void {
  const currentProjectId = typeof route.params.projectId === 'string' ? route.params.projectId : null;
  const projectIds = listedProjects(props.projects).map((project) => project.project.id);
  const bot = botRows.value.find((row) => row.bot.id === botId)?.bot;
  const projectId = (currentProjectId && projectIds.includes(currentProjectId) ? currentProjectId : null) || botHomeProjectId(bot, projectIds);
  void router.push(projectId ? { name: 'bot', params: { projectId, botId } } : { name: 'botLink', params: { botId } });
}

function unpinBot(botId: string): void {
  void setBotPinned(botId, false).catch((caught) => {
    toast.error(caught instanceof Error ? caught.message : String(caught));
  });
}

function openBotSettings(botId: string): void {
  void router.push({ name: 'settings', query: { tab: 'bots', bot: botId } });
}

interface ModeItem { mode: SidebarMode; label: string; icon: Component; hint?: string; badge?: { count: number; tone: 'amber' | 'primary' }; dot?: 'amber' | 'primary' }
const modes = computed<ModeItem[]>(() => [
  {
    mode: 'threads',
    label: 'Threads',
    icon: MessagesSquare,
    ...(waiting.value ? { hint: `${waiting.value} need${waiting.value === 1 ? 's' : ''} you`, badge: { count: waiting.value, tone: 'amber' as const } }
      : open.value ? { hint: `${open.value} open` } : {})
  },
  {
    mode: 'bots',
    label: 'Bots',
    icon: Bot,
    ...(botsWaiting.value ? { dot: 'amber' as const } : botsUnread.value ? { dot: 'primary' as const } : {})
  },
  { mode: 'projects', label: 'Projects', icon: Folders, hint: `${listedProjects(props.projects).length}` }
]);

function active(mode: SidebarMode): boolean {
  return sidebarMode.mode === mode;
}

// Choosing a mode shows the sidebar if it's folded away.
function choose(mode: SidebarMode): void {
  setSidebarMode(mode);
  showSidebar(narrow.value);
}

// History lists one project's conversations, so going there from anywhere,
// such as the command palette or a search result, opens it in Projects.
// Choosing Threads while there still shows the threads.
watch(() => route.name, (name) => {
  if (name === 'history' && sidebarMode.mode === 'threads') setSidebarMode('projects');
}, { immediate: true });

const updates = useUpdates();
const updateAvailable = computed(() => updates.value?.status === 'available');
const menuLabel = computed(() => updateAvailable.value ? `Settings (${updates.value?.latest?.version} available)` : 'Settings');
</script>
