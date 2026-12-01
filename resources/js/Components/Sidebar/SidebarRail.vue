<template>
  <!-- The collapsed sidebar: bots, waiting filter, and one button per agent/folder. -->
  <div class="flex h-full min-h-0 w-12 flex-col items-center">
    <div class="flex shrink-0 flex-col items-center gap-1 py-0.5">
      <Tooltip>
        <TooltipTrigger as-child>
          <Button
            variant="ghost"
            size="icon"
            :class="cn('h-8 w-8 rounded-tab text-muted-foreground', launchPointed && 'launch-pulse')"
            aria-label="New conversation"
            @click="openNewConversation"
          >
            <Plus class="h-4 w-4" />
          </Button>
        </TooltipTrigger>
        <TooltipContent side="right" class="bg-popover text-popover-foreground">New conversation<kbd v-if="showNewChatShortcut" class="ml-1 rounded border border-border/70 px-1 text-[10px]">Ctrl N</kbd></TooltipContent>
      </Tooltip>

      <Tooltip>
        <TooltipTrigger as-child>
          <button
            type="button"
            class="relative flex h-8 w-8 items-center justify-center rounded-tab transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
            :class="onlyWaiting ? 'bg-amber-400/15 text-amber-300' : 'text-muted-foreground hover:bg-muted/50 hover:text-foreground'"
            :aria-pressed="onlyWaiting"
            aria-label="Needs you"
            @click="onlyWaiting = !onlyWaiting"
          >
            <BellRing class="h-4 w-4" aria-hidden="true" />
            <span
              v-if="waitingCount > 0"
              class="absolute -bottom-0.5 right-0 rounded-sm bg-[#080808] px-0.5 text-[9px] font-medium leading-3 tabular-nums text-amber-400"
            >{{ waitingCount }}</span>
          </button>
        </TooltipTrigger>
        <TooltipContent side="right" class="bg-popover text-popover-foreground">
          Needs you<span v-if="waitingCount > 0" class="ml-1.5 tabular-nums text-amber-400">{{ waitingCount }}</span>
        </TooltipContent>
      </Tooltip>
    </div>

    <div ref="list" class="flex min-h-0 w-full flex-1 flex-col items-center gap-1 overflow-y-auto overflow-x-hidden py-1 [scrollbar-width:none]">
      <template v-if="shownBots.length">
        <Tooltip v-for="botRow in shownBots" :key="botRow.bot.id">
          <TooltipTrigger as-child>
            <button
              type="button"
              class="relative flex h-8 w-8 shrink-0 items-center justify-center rounded-tab transition-colors hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
              :class="activeBotId === botRow.bot.id && 'bg-primary/10'"
              :aria-label="botRow.bot.name"
              :aria-current="activeBotId === botRow.bot.id ? 'page' : undefined"
              @click="openBot(botRow.bot.id)"
            >
              <BotAvatar :avatar="botRow.bot.avatar" :size="20" :activity="botRow.activity" />
              <UnreadDot v-if="botUnread(botRow)" class="absolute right-0.5 top-0.5" :urgency="botUnread(botRow)" />
              <span v-if="botRow.waitingHelper" class="absolute bottom-0.5 right-0.5 h-1.5 w-1.5 rounded-full bg-amber-400" aria-hidden="true" />
            </button>
          </TooltipTrigger>
          <TooltipContent side="right" class="bg-popover text-popover-foreground">
            <p class="font-medium">{{ botRow.bot.name }}</p>
            <p class="text-xs text-muted-foreground">{{ botLine(botRow) }}</p>
          </TooltipContent>
        </Tooltip>
        <div class="my-1 w-5 shrink-0 border-t border-white/10" />
      </template>

      <HarnessLaunchTabs v-for="projectId in sidebar.shownProjectIds.value" :key="projectId" :project-id="projectId" vertical compact />
      <template v-for="(item, index) in items" :key="item.key">
        <!-- A rule sets each folder, and an open folder's tabs, apart. -->
        <div v-if="ruleBefore(index)" class="my-1 w-5 border-t border-white/10" />
        <!-- Showing all agents, a project's logo heads each run of its tabs and folders. -->
        <ProjectLogo v-if="projectStarts(index)" :project="item.project!" :size="12" :title="item.project!.name" class="mt-1 opacity-70" />
        <div
          v-if="item.kind === 'folder'"
          :ref="(element) => setElement(item.key, element)"
          class="relative"
          :class="draggingKey === item.key && 'z-10'"
          @pointerdown="onPointerDown($event, item.key)"
          @click.capture="consumeClick($event, item.key)"
        >
          <span v-if="dropLine?.key === item.key" class="pointer-events-none absolute inset-x-1 h-0.5 rounded-full bg-primary/70" :class="dropLine.edge === 'before' ? '-top-[3px]' : '-bottom-[3px]'" aria-hidden="true" />
          <ContextMenu>
            <ContextMenuTrigger as-child>
              <button
                type="button"
                :aria-label="`${item.folder.name}, folder, ${item.tabs.length} ${item.tabs.length === 1 ? 'agent' : 'agents'}`"
                :aria-expanded="item.open"
                :title="item.folder.name"
                class="relative flex h-8 w-8 items-center justify-center rounded-tab text-muted-foreground transition-[color,background-color,box-shadow] hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                :class="[!item.open && item.tabs.some(tabActive) && 'bg-primary/10', dropInto === item.key && 'bg-primary/15 ring-1 ring-inset ring-primary/60', draggingKey === item.key && 'bg-[hsl(0_0%_14%)] shadow-lg']"
                @click="expansion.setOpen(item.key, !item.open)"
              >
                <FolderOpen v-if="item.open" class="h-4 w-4" :stroke-width="1.75" />
                <Folder v-else class="h-4 w-4" :stroke-width="1.75" />
                <UnreadDot v-if="!item.open" class="absolute right-1 top-1" :urgency="folderUnread(item.tabs)" />
                <span v-if="item.tabs.length && !item.open" class="absolute -bottom-0.5 right-0 rounded-sm bg-[#080808] px-0.5 text-[9px] font-medium leading-3 tabular-nums">{{ item.tabs.length }}</span>
              </button>
            </ContextMenuTrigger>
            <ContextMenuContent class="w-52">
              <ContextMenuItem @select="openRenameFolder(item.folder)"><Pencil class="h-4 w-4" /><span>Rename</span></ContextMenuItem>
              <ContextMenuItem @select="openNewFolder()"><FolderPlus class="h-4 w-4" /><span>New folder…</span></ContextMenuItem>
              <ContextMenuSeparator />
              <ContextMenuItem @select="sidebar.deleteFolder(item.folder.id)"><FolderX class="h-4 w-4" /><span>Delete folder</span></ContextMenuItem>
            </ContextMenuContent>
          </ContextMenu>
        </div>
        <template v-else>
        <div
          v-for="tab in [item.tab]"
          :key="tab.key"
          :ref="(element) => setElement(tab.key, element)"
          class="relative"
          :class="draggingKey === tab.key && 'z-10'"
          @pointerdown="onPointerDown($event, tab.key)"
          @click.capture="consumeClick($event, tab.key)"
          @mouseenter="hover.open(tab.key)"
          @mouseleave="hover.scheduleClose"
          @focusin="hover.open(tab.key)"
          @focusout="hover.scheduleClose"
        >
          <span v-if="dropLine?.key === tab.key" class="pointer-events-none absolute inset-x-1 h-0.5 rounded-full bg-primary/70" :class="dropLine.edge === 'before' ? '-top-[3px]' : '-bottom-[3px]'" aria-hidden="true" />
          <Popover :open="openKey === tab.key && !draggingKey" @update:open="hover.update(tab.key, $event)">
            <PopoverAnchor as="template" :reference="anchor(tab.key)" />
            <SidebarItemMenu :session="tab.kind === 'agent' ? tab.family.root.session : undefined" :tab="tab">
              <button
                type="button"
                :data-patterm-tab-id="tab.key"
                :aria-label="`${tabLabel(tab)}, ${describeActivity(activityOf(tab))}`"
                class="relative isolate flex h-8 w-8 items-center justify-center gap-0.5 rounded-tab transition-[color,background-color,box-shadow] hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                :class="[tabActive(tab) && 'bg-primary/10', draggingKey === tab.key && 'bg-[hsl(0_0%_14%)] shadow-lg', mention?.tabKey === tab.key && 'mention-glow']"
                @click="select(tab)"
              >
                <TabWash :activity="activityOf(tab)" />
                <RowStatus :activity="activityOf(tab)" :count="tab.kind === 'agent' ? sidebar.memberCount(tab.family) : 0" :count-label="tab.kind === 'agent' ? memberLabel(tab.family.options.length - 1, 0) : undefined" />
                <UnreadDot class="absolute right-1 top-1" :urgency="tabUnread(tab)" />
                <span v-if="tab.kind === 'agent' && sidebar.memberCount(tab.family) && !countInRing(activityOf(tab))" :class="cn('absolute -bottom-0.5 right-0 rounded-sm bg-[#080808] px-0.5 text-[9px] font-medium leading-3 tabular-nums', subagentCountClass(activityOf(tab)))">
                  {{ sidebar.memberCount(tab.family) }}
                </span>
                <span v-if="tabActive(tab)" class="absolute -left-2 top-1.5 h-5 w-0.5 rounded-full bg-foreground" aria-hidden="true" />
              </button>
            </SidebarItemMenu>
            <PopoverContent
              side="right"
              align="start"
              class="max-h-80 w-auto min-w-56 overflow-y-auto p-1 shadow-lg"
              @mouseenter="hover.cancelClose"
              @mouseleave="hover.scheduleClose"
              @focusin="hover.cancelClose"
              @focusout="hover.scheduleClose"
              @open-auto-focus.prevent
            >
              <AgentFamilyMenu
                v-if="tab.kind === 'agent'"
                :family="tab.family"
                :processes="sidebar.ownedProcesses(tab.family)"
                :timers="sidebar.familyTimers(tab.family)"
                :now="sidebar.now.value"
                show-label
                :activity="sidebar.activity"
                :session-active="sidebar.sessionActive"
                :process-active="sidebar.processActive"
                @select-session="selectMember(tab.family.rootId, $event)"
                @select-process="selectProcess"
                @rename="openRename({ session: $event })"
                @set-timer="openTimer"
                @copy-id="copyId($event.processId)"
                @close="closeSession"
                @menu="hover.holdForMenu(tab.key, $event)"
              />
            </PopoverContent>
          </Popover>
        </div>
        </template>
      </template>
    </div>
    <div class="flex shrink-0 flex-col items-center gap-1 border-t border-white/5 pb-1 pt-2">
      <LibraryMenu v-if="!sidebar.allAgents.value" rail />
      <Tooltip>
        <TooltipTrigger as-child>
          <button
            type="button"
            class="relative flex h-8 w-8 items-center justify-center rounded-tab text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
            :class="terminalDrawer.open && 'bg-primary/10 text-foreground'"
            aria-label="Toggle terminals drawer"
            :aria-pressed="terminalDrawer.open"
            @click="toggleTerminals"
          >
            <TerminalSquare class="h-4 w-4" aria-hidden="true" />
            <span v-if="sidebar.processes.value.length" class="absolute -bottom-0.5 right-0 rounded-sm bg-[#080808] px-0.5 text-[9px] font-medium leading-3 tabular-nums text-muted-foreground">{{ sidebar.processes.value.length }}</span>
          </button>
        </TooltipTrigger>
        <TooltipContent side="right" class="bg-popover text-popover-foreground">Terminals <kbd class="ml-1 rounded border border-border/70 px-1 text-[10px]">Ctrl `</kbd></TooltipContent>
      </Tooltip>
      <Tooltip>
        <TooltipTrigger as-child>
          <button type="button" data-sidebar-drawer-toggle aria-label="Expand sidebar" class="mt-1 flex h-8 w-8 items-center justify-center rounded-tab text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring" @click="emit('expand')">
            <PanelLeftOpen class="h-4 w-4" />
          </button>
        </TooltipTrigger>
        <TooltipContent side="right" class="bg-popover text-popover-foreground">Expand sidebar <kbd class="ml-1 rounded border border-border/70 px-1 text-[10px]">Ctrl ⇧ B</kbd></TooltipContent>
      </Tooltip>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { toast } from 'vue-sonner';
import { BellRing, Folder, FolderOpen, FolderPlus, FolderX, PanelLeftOpen, Pencil, Plus, TerminalSquare } from 'lucide-vue-next';
import { agentLabel } from '../../lib/agentTabs';
import { focusArrivalInput } from '../../lib/arrivalFocus';
import { listedProjects } from '../../lib/allAgents';
import { botHomeProjectId, botLine, botShownIn, type BotRow } from '../../lib/bots';
import { hostLabel } from '../../lib/hosts';
import { launchPointed } from '../../lib/launchPointer';
import { cn } from '@/lib/utils';
import { Button } from '../ui/button';
import { countInRing, describeActivity, memberLabel, subagentCountClass, type RowActivity } from '../../lib/rowActivity';
import { familyStatus } from '../../lib/sidebarTree';
import { folderKey, layoutEntries, type StripTab, type TabFolder } from '../../lib/tabStrip';
import { allAgents, emptyFolderOwner, groupEntriesByProject } from '../../lib/allAgents';
import { tabSnoozed } from '../../lib/snooze';
import { useBots } from '../../Composables/useBots';
import { useSidebarExpansion } from '../../Composables/useSidebarExpansion';
import { closeTerminalDrawer, openTerminalDrawer, spawnDrawerShell, terminalDrawer } from '../../Composables/useTerminalDrawer';
import { useWorkbench } from '../../Composables/useWorkbench';
import { ContextMenu, ContextMenuContent, ContextMenuItem, ContextMenuSeparator, ContextMenuTrigger } from '../ui/context-menu';
import { dropSidebarRow } from './sidebarDrop';
import type { ProcessRecord, ProjectSummary, SessionRecord } from '../../types';
import { unreadUrgency, type NotificationUrgency } from '../../Composables/useNotifications';
import AgentFamilyMenu from '../AgentFamilyMenu.vue';
import BotAvatar from '../BotAvatar.vue';
import HarnessLaunchTabs from '../HarnessLaunchTabs.vue';
import LibraryMenu from './LibraryMenu.vue';
import RowStatus from '../RowStatus.vue';
import TabWash from '../TabWash.vue';
import UnreadDot from '../UnreadDot.vue';
import ProjectLogo from '../ProjectLogo.vue';
import { Popover, PopoverAnchor, PopoverContent } from '../ui/popover';
import { Tooltip, TooltipContent, TooltipTrigger } from '../ui/tooltip';
import SidebarItemMenu from './SidebarItemMenu.vue';
import { closeSession, copyId, openNewFolder, openRename, openRenameFolder, openTimer } from './sidebarActions';
import { useSidebar } from './sidebarContext';
import { useHoverPopover } from '../../Composables/useHoverPopover';
import { useSidebarReorder } from '../../Composables/useSidebarReorder';
import { useSidebarMention } from './sidebarMention';

const emit = defineEmits<{ expand: [] }>();
const route = useRoute();
const router = useRouter();
const sidebar = useSidebar();
const { projects, refresh } = useWorkbench();
const { rows: botRows } = useBots();
const onlyWaiting = ref(false);
const waitingCount = computed(() => sidebar.tabs.value.filter((tab) => !tabSnoozed(tab) && tab.kind === 'agent' && Boolean(sidebar.familyAttention(tab.family))).length);

const activeBotId = computed(() => route.name === 'bot' ? String(route.params.botId) : null);
const shownBots = computed(() => {
  if (sidebar.allAgents.value) return botRows.value;
  const projectId = sidebar.projectId.value;
  return projectId ? botRows.value.filter((row) => botShownIn(row.bot, projectId)) : [];
});
function botUnread(row: BotRow): NotificationUrgency | null {
  return activeBotId.value === row.bot.id ? null : unreadUrgency(row.session?.processId);
}
function openBot(botId: string): void {
  const projectIds = listedProjects(projects.value).map((project) => project.project.id);
  const projectId = sidebar.projectId.value || botHomeProjectId(botRows.value.find((row) => row.bot.id === botId)?.bot, projectIds);
  void router.push(projectId ? { name: 'bot', params: { projectId, botId } } : { name: 'botLink', params: { botId } });
}

const showNewChatShortcut = window.patterm.runtime !== 'browser' || Boolean(window.matchMedia?.('(display-mode: standalone)').matches);
function openNewConversation(): void {
  const projectId = sidebar.projectId.value;
  if (!projectId) return;
  if ((route.name === 'project' || route.name === 'newConversation') && route.params.projectId === projectId) {
    focusArrivalInput();
    return;
  }
  void router.push({ name: 'project', params: { projectId } });
}
function toggleTerminals(): void {
  if (route.name === 'process') {
    const projectId = typeof route.params.projectId === 'string' ? route.params.projectId : sidebar.projectId.value;
    const processId = typeof route.params.processId === 'string' ? route.params.processId : undefined;
    if (projectId) {
      if (sidebar.allAgents.value && !sidebar.shownProjectIds.value.includes(projectId)) allAgents.active = false;
      void router.push({ name: 'project', params: { projectId } }).then(() => openTerminalDrawer(processId));
      return;
    }
  }
  if (terminalDrawer.open) {
    closeTerminalDrawer();
    return;
  }
  if (sidebar.processes.value.length > 0 || !sidebar.projectId.value) {
    openTerminalDrawer();
    return;
  }
  void spawnDrawerShell(sidebar.projectId.value, refresh).catch((caught) => {
    toast.error(caught instanceof Error ? caught.message : 'Could not open terminal');
  });
}

const expansion = useSidebarExpansion(() => sidebar.expansionScope.value);
const tabs = computed(() => sidebar.tabs.value.filter((tab) => tab.kind === 'agent'
  && (!onlyWaiting.value || Boolean(sidebar.familyAttention(tab.family)))
  && (!expansion.view.value.hideWorking || tabSnoozed(tab) || familyStatus(sidebar, tab.family, sidebar.activity(tab.family.root.session)) !== 'working')));

type RailItem =
  | { kind: 'tab'; key: string; tab: StripTab; member: string | null; project: ProjectSummary | null }
  | { kind: 'folder'; key: string; folder: TabFolder; tabs: StripTab[]; open: boolean; project: ProjectSummary | null };
const grouped = computed(() => sidebar.allAgents.value && expansion.view.value.groupByProject);
const items = computed<RailItem[]>(() => {
  const shown = tabs.value.filter((tab) => !tabSnoozed(tab));
  const hiddenFolders = new Set(sidebar.tabs.value
    .filter((tab) => !tabSnoozed(tab) && tab.kind === 'agent' && tab.folder && !shown.includes(tab))
    .map((tab) => tab.folder!));
  const entries = layoutEntries(shown, sidebar.layout.value)
    .filter((entry) => entry.kind !== 'folder' || entry.tabs.length > 0 || !hiddenFolders.has(entry.folder.id));
  const groups = grouped.value
    ? groupEntriesByProject(entries, sidebar.projects.value, sidebar.projectOf, emptyFolderOwner(sidebar.layout.value, tabs.value, sidebar.projects.value, sidebar.projectOf))
    : [{ project: null, items: entries }];
  const own = (tab: StripTab) => sidebar.allAgents.value ? sidebar.projectOf(tab) : null;
  return [
    ...groups.flatMap(({ project, items: grouped }) => grouped.flatMap((entry): RailItem[] => {
      if (entry.kind === 'tab') return [{ kind: 'tab', key: entry.key, tab: entry.tab, member: null, project: project ?? own(entry.tab) }];
      const open = expansion.isOpen(entry.key);
      return [
        { kind: 'folder', key: entry.key, folder: entry.folder, tabs: entry.tabs, open, project },
        ...(open ? entry.tabs.map((tab) => ({ kind: 'tab' as const, key: tab.key, tab, member: entry.folder.id, project })) : [])
      ];
    })),
    ...(onlyWaiting.value ? [] : tabs.value.filter(tabSnoozed).map((tab) => ({ kind: 'tab' as const, key: tab.key, tab, member: null, project: null })))
  ];
});
const inFolder = (item: RailItem | undefined) => Boolean(item && (item.kind === 'folder' || item.member));
function ruleBefore(index: number): boolean {
  const item = items.value[index], previous = items.value[index - 1];
  return Boolean(item && previous && (item.kind === 'folder' || (inFolder(previous) && !inFolder(item))));
}

const list = ref<HTMLElement>();
const mention = useSidebarMention(
  () => tabs.value,
  () => list.value,
  ({ tabKey }) => list.value?.querySelector<HTMLElement>(`[data-patterm-tab-id="${CSS.escape(tabKey)}"]`)
);

const hover = useHoverPopover(() => Boolean(draggingKey.value));
const openKey = computed(() => {
  const current = mention.value;
  const tab = current && tabs.value.find((candidate) => candidate.key === current.tabKey);
  if (tab?.kind === 'agent' && tab.family.rootId !== current!.sessionId && element(tab.key)?.getClientRects().length) return tab.key;
  return hover.hoverKey.value;
});

function projectStarts(index: number): boolean {
  const item = items.value[index];
  if (!item?.project || (item.kind === 'tab' && item.member)) return false;
  return items.value[index - 1]?.project?.id !== item.project.id;
}
function folderUnread(tabs: readonly StripTab[]): NotificationUrgency | null {
  const urgencies = tabs.map(tabUnread);
  return urgencies.includes('high') ? 'high' : urgencies.find(Boolean) ?? null;
}
function tabLabel(tab: StripTab): string {
  return tab.kind === 'agent' ? hostLabel(agentLabel(tab.family.root.session), tab.family.root.session.host) : hostLabel(tab.process.name, tab.process.host);
}
function activityOf(tab: StripTab): RowActivity {
  return sidebar.activity((tab as Extract<StripTab, { kind: 'agent' }>).family.root.session);
}
function tabActive(tab: StripTab): boolean {
  return tab.kind === 'agent' && sidebar.familyActive(tab.family);
}
function tabUnread(tab: StripTab): NotificationUrgency | null {
  if (tab.kind !== 'agent') return null;
  const ids = [...tab.family.options.map((option) => option.session.processId), ...sidebar.ownedProcesses(tab.family).map((process) => process.id)];
  const urgencies = ids.map((id) => unreadUrgency(id));
  return urgencies.includes('high') ? 'high' : urgencies.find(Boolean) ?? null;
}
function anchor(key: string): HTMLElement {
  return element(key) ?? document.body;
}
function selectMember(rootId: string, session: SessionRecord): void {
  sidebar.selectSession(rootId, session);
  hover.close();
}
function selectProcess(process: ProcessRecord): void {
  sidebar.selectProcess(process);
  hover.close();
}
function select(tab: StripTab): void {
  if (tab.kind === 'agent') sidebar.selectSession(tab.family.rootId, tab.family.root.session);
}

const { setElement, element, draggingKey, dropLine, dropInto, onPointerDown, consumeClick } = useSidebarReorder(
  () => items.value.flatMap((item) => item.kind === 'tab' && tabSnoozed(item.tab) ? [] : [{
    key: item.key,
    group: item.kind === 'tab' && item.member ? folderKey(item.member) : grouped.value && item.project ? `project:${item.project.id}` : 'open',
    folder: item.kind === 'folder',
    sortable: true
  }]),
  (key, drop) => dropSidebarRow(sidebar, key, drop, (folder) => {
    const item = items.value.find((candidate) => candidate.key === folder);
    return item?.kind === 'folder' && item.open ? item.tabs[0]?.key ?? null : null;
  })
);
</script>
