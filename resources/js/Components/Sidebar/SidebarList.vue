<template>
  <div class="flex h-full min-h-0 flex-col">
    <!-- On a project's history page the list holds its past conversations. -->
    <HistorySidebarPanel v-if="historyPanel" :project-id="sidebar.projectId.value" />
    <template v-else>
    <!-- Desktop header: project/All-agents title (opens view options), one-click
         "Needs you" filter, and + launch button. On a phone the top bar and
         scrollable triage strip own these instead. -->
    <div v-if="placement !== 'phone'" class="flex h-11 shrink-0 items-center gap-1 px-1.5">
      <div class="min-w-0 flex-1">
        <SidebarViewOptions
          :label="title ?? (sidebar.allAgents.value ? 'All agents' : sidebar.projectName.value)"
          trigger-class="max-w-full h-8 px-2 text-[15px] font-semibold text-foreground hover:bg-white/[0.06]"
        />
      </div>
      <button
        type="button"
        class="flex h-7 shrink-0 items-center gap-1 rounded-md px-2 text-[12.5px] font-medium transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
        :class="onlyWaiting ? 'bg-amber-400/15 text-amber-300' : 'text-muted-foreground hover:bg-white/[0.06] hover:text-foreground'"
        :aria-pressed="onlyWaiting"
        title="Show only agents needing you"
        @click="onlyWaiting = !onlyWaiting"
      >
        <span>Needs you</span>
        <span v-if="waitingCount > 0" class="tabular-nums text-[12px]" :class="onlyWaiting ? 'text-amber-200' : 'text-amber-400'">{{ waitingCount }}</span>
      </button>
      <Button
        variant="ghost"
        size="icon"
        :class="cn('h-8 w-8 rounded-lg text-muted-foreground hover:bg-white/[0.06]', launchPointed && 'launch-pulse')"
        :title="newConversationTitle"
        aria-label="New conversation"
        @click="openNewConversation()"
      >
        <Plus class="h-4 w-4" />
      </Button>
    </div>

    <div ref="list" class="min-h-0 flex-1 overflow-y-auto overflow-x-hidden px-0.5 pb-2 [scrollbar-width:thin]" :data-phone-scroll="placement === 'phone' ? '' : undefined" @keydown="onKeydown">
      <!-- A phone's controls: one row that scrolls with the list. The list's
           title opens its view options, as on desktop; a project opened from
           Projects goes back to them. Needs you sits on the list's first line. -->
      <div v-if="placement === 'phone'" class="flex items-center px-1">
        <button v-if="!sidebar.allAgents.value" type="button" :class="PHONE_ACTION" aria-label="Back to Projects" @click="router.push({ name: 'projects' })">
          <ChevronLeft class="h-6 w-6" />
        </button>
        <div class="min-w-0">
          <SidebarViewOptions :label="sidebar.allAgents.value ? 'Threads' : sidebar.projectName.value" trigger-class="h-11 max-w-full px-2 text-[15px] font-semibold text-foreground" />
        </div>
        <span class="min-w-1 flex-1" />
        <button type="button" :class="PHONE_ACTION" aria-label="Search or jump to" @click="openCommandPalette?.()">
          <Search class="h-[19px] w-[19px]" />
        </button>
        <NotificationTray trigger-class="h-11 w-11 rounded-lg [&_svg]:h-[19px] [&_svg]:w-[19px]" />
        <button type="button" :class="[PHONE_ACTION, 'text-foreground', launchPointed && 'launch-pulse']" aria-label="New conversation" @click="openNewConversation()">
          <SquarePen class="h-[19px] w-[19px]" />
        </button>
      </div>
      <div v-if="placement === 'phone' && entries[0]?.kind !== 'day'" class="flex items-center pl-3">
        <span class="flex-1 text-[13px] text-muted-foreground">{{ onlyWaiting ? 'Needs you' : sidebar.allAgents.value ? 'All threads' : 'Agents' }}</span>
        <button type="button" :class="PHONE_NEEDS" :aria-pressed="onlyWaiting" :aria-label="`Needs you, ${waitingCount}`" @click="onlyWaiting = !onlyWaiting">
          <StatusIcon :spec="activityIcon('question')" class="h-3.5 w-3.5" />{{ onlyWaiting ? 'Show all' : 'Needs you' }}<span v-if="waitingCount > 0 && !onlyWaiting" class="tabular-nums text-amber-400">{{ waitingCount }}</span>
        </button>
      </div>

      <!-- Bots come first and scroll naturally with the list. -->
      <BotList v-if="bots" :phone="placement === 'phone'" :compact="placement !== 'phone'" :project-id="sidebar.projectId.value" :all="sidebar.allAgents.value" class="pt-0.5" />
      <GetStarted v-if="placement === 'phone'" placement="phone" class="mx-1.5 mb-2 mt-1" />
      <HarnessLaunchTabs v-for="projectId in sidebar.shownProjectIds.value" :key="projectId" :project-id="projectId" vertical />
      <p v-if="!entries.length && !pendingLaunches.length" class="px-2.5 py-2 text-[14px] text-muted-foreground">
        {{ onlyWaiting ? 'Nothing needs you right now'
          : hiddenWorkingCount > 0 ? (hiddenWorkingCount === 1 ? '1 agent is working' : `${hiddenWorkingCount} agents are working`)
            : 'No agents running' }}
      </p>
      <!-- One list, headings included, so a row that changes group keeps its
           element and slides there instead of leaving one group and entering another. -->
      <TransitionGroup tag="div" :css="false" @enter="expandIn" @leave="collapseOut">
        <template v-for="entry in entries" :key="entry.key">
          <div v-if="entry.kind === 'divider'" data-sidebar-slide class="mx-2 my-2 border-t border-white/[0.06]" />
          <!-- Grouped by day, All agents splits by day of last activity.
               A day folds to its count, its projects' logos, and who needs you.
               On a phone, the first day's line also holds Needs you. -->
          <div v-else-if="entry.kind === 'day'" data-sidebar-slide class="flex items-center" :class="entry.first ? '' : 'mt-2'">
          <button
            type="button"
            data-sidebar-row
            data-day
            :data-row-key="entry.key"
            :data-node="entry.key"
            data-expandable="true"
            :data-expanded="String(entry.open)"
            class="group/day flex min-w-0 flex-1 items-center gap-1.5 rounded-tab px-2 text-left text-[13.5px] font-semibold transition-colors hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
            :class="placement === 'phone' ? 'h-11' : 'h-8'"
            :aria-expanded="entry.open"
            @click="setDayOpen(entry.day.id, !entry.open)"
          >
            <!-- A folded day steps back, all of it, until you point at it. -->
            <ChevronRight class="h-3.5 w-3.5 shrink-0 text-muted-foreground transition-[transform,opacity] duration-200" :class="[entry.open && 'rotate-90', !entry.open && FOLDED_DAY]" aria-hidden="true" />
            <span class="flex-1 truncate text-foreground/90 transition-opacity" :class="!entry.open && FOLDED_DAY">{{ entry.day.label }}</span>
            <span v-if="!entry.open && entry.waiting" class="text-[12px] font-normal tabular-nums text-amber-400 transition-opacity" :class="FOLDED_DAY">{{ entry.waiting }} need you</span>
            <span v-if="!entry.open" class="flex items-center gap-0.5 transition-opacity" :class="FOLDED_DAY">
              <ProjectLogo v-for="project in entry.projects.slice(0, 3)" :key="project.id" :project="project" :size="14" :title="project.name" />
            </span>
            <span class="text-[12px] font-normal tabular-nums text-muted-foreground transition-opacity" :class="!entry.open && FOLDED_DAY">{{ entry.count }}</span>
          </button>
          <button v-if="placement === 'phone' && entry.first" type="button" :class="PHONE_NEEDS" :aria-pressed="onlyWaiting" :aria-label="`Needs you, ${waitingCount}`" @click="onlyWaiting = !onlyWaiting">
            <StatusIcon :spec="activityIcon('question')" class="h-3.5 w-3.5" />{{ onlyWaiting ? 'Show all' : 'Needs you' }}<span v-if="waitingCount > 0 && !onlyWaiting" class="tabular-nums text-amber-400">{{ waitingCount }}</span>
          </button>
          </div>
          <div v-else-if="entry.kind === 'heading'" data-sidebar-slide class="flex h-7 items-center gap-2 px-2 text-[12.5px] font-medium text-muted-foreground" :class="entry.first ? '' : 'mt-3'">
            <span class="flex-1">{{ entry.label }}</span>
            <span class="tabular-nums">{{ entry.count }}</span>
          </div>
          <div
            v-else-if="entry.kind === 'folder'"
            :ref="(element) => setElement(entry.key, element)"
            data-sidebar-block
            data-sidebar-slide
            :data-sidebar-group="entry.group"
            class="relative"
            :class="[draggingKey === entry.key && 'z-10 rounded-tab bg-[hsl(0_0%_12%)] shadow-lg', entry.gap]"
            @pointerdown="onPointerDown($event, entry.key)"
            @click.capture="consumeClick($event, entry.key)"
          >
            <span v-if="dropLine?.key === entry.key" class="pointer-events-none absolute inset-x-1 z-10 h-0.5 rounded-full bg-primary/70" :class="dropLine.edge === 'before' ? '-top-px' : '-bottom-px'" aria-hidden="true" />
            <SidebarFolderRow :folder="entry.folder" :tabs="entry.tabs" :open="entry.open" :drop-target="dropInto === entry.key" @toggle="setExpanded(entry.key, !entry.open)" />
          </div>
          <div
            v-else
            :ref="(element) => setElement(entry.key, element)"
            data-sidebar-block
            data-sidebar-slide
            :data-sidebar-group="entry.group"
            :data-last="entry.last ? '' : undefined"
            class="relative"
            :class="[draggingKey === entry.key && 'z-10 rounded-tab bg-[hsl(0_0%_12%)] shadow-lg', entry.member ? 'sidebar-folder-member' : entry.gap, entry.member && dropInto === entry.group && 'rounded-tab bg-primary/10']"
            @pointerdown="onPointerDown($event, entry.key)"
            @click.capture="consumeClick($event, entry.key)"
          >
            <span v-if="dropLine?.key === entry.key" class="pointer-events-none absolute inset-x-1 z-10 h-0.5 rounded-full bg-primary/70" :class="dropLine.edge === 'before' ? '-top-px' : '-bottom-px'" aria-hidden="true" />
            <SidebarFamily
              v-if="entry.tab.kind === 'agent'"
              :tab="entry.tab"
              :expanded="expansion.membersShown(entry.tab.family.rootId) && (expanded(entry.tab) || revealed(entry.tab.family.rootId))"
              :members-shown="expansion.membersShown(entry.tab.family.rootId)"
              :subtitle="subtitle(entry.tab)"
              :waiting="Boolean(familyWaitingOn(sidebar, entry.tab.family))"
              :project="rowProject(entry.tab)"
              :parent-host="parentHost"
              expand-on-select
              @toggle="setExpanded(entry.tab.family.rootId, !expanded(entry.tab))"
              @expand="(open) => setFamilyOpen(entry.tab, open)"
            />
          </div>
        </template>
      </TransitionGroup>
      <!-- Snoozed projects fold to their names until they wake. -->
      <div v-if="snoozedProjects.length" class="mt-3 space-y-0.5">
        <SnoozedProjectHeader v-for="project in snoozedProjects" :key="project.id" :project="project" />
      </div>
    </div>
    <GetStarted v-if="placement !== 'phone'" placement="docked" class="mx-0.5 mb-2" />
    </template>
    <slot v-if="placement === 'phone'" name="footer" />
    <!-- The project terminal drawer lives in the sidebar footer. -->
    <div v-else class="flex shrink-0 items-center gap-0.5 border-t border-white/[0.06] px-1 pt-2">
      <button
        type="button"
        class="flex h-8 items-center gap-1.5 rounded-tab px-2 text-[13.5px] text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
        :class="terminalDrawer.open && 'bg-primary/10 text-foreground'"
        title="Terminals (Ctrl+`)"
        aria-label="Toggle terminals drawer"
        :aria-pressed="terminalDrawer.open"
        @click="toggleTerminals"
      >
        <TerminalSquare class="h-4 w-4 shrink-0" aria-hidden="true" />
        <span>Terminals</span>
        <span v-if="sidebar.processes.value.length" class="tabular-nums text-[12px] opacity-75">{{ sidebar.processes.value.length }}</span>
      </button>
      <span class="flex-1" />
      <SidebarCollapseButton v-if="placement === 'docked'" />
    </div>
    <!-- The agent you point at gets a card beside it. -->
    <SidebarAgentCard v-if="placement !== 'phone'" :list="list" />
  </div>
</template>

<script setup lang="ts">
import { computed, inject, nextTick, onBeforeUnmount, provide, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { useHarnessLaunchesFor } from '../../Composables/useHarnessLaunch';
import { ChevronLeft, ChevronRight, Plus, Search, SquarePen, TerminalSquare } from 'lucide-vue-next';
import NotificationTray from '../NotificationTray.vue';
import StatusIcon from '../StatusIcon.vue';
import { activityIcon } from '../../lib/statusIcons';
import { openCommandPaletteKey } from '../../lib/commandPalette';
import { isFolderKey, layoutEntries, type LayoutEntry, type StripTab, type TabFolder } from '../../lib/tabStrip';
import { launchPointed } from '../../lib/launchPointer';
import { newConversationShortcut } from '../../lib/newConversation';
import { focusArrivalInput } from '../../lib/arrivalFocus';
import { phoneLayout } from '../../lib/phoneLayout';
import { cn } from '@/lib/utils';
import { Button } from '../ui/button';
import { sidebarLayout } from './sidebarLayout';
import { useSidebarTerminals } from './sidebarTerminals';
import GetStarted from '../GetStarted.vue';
import BotList from '../BotList.vue';
import HarnessLaunchTabs from '../HarnessLaunchTabs.vue';
import SidebarAgentCard from './SidebarAgentCard.vue';
import SidebarCollapseButton from './SidebarCollapseButton.vue';
import SidebarFamily from './SidebarFamily.vue';
import SidebarFolderRow from './SidebarFolderRow.vue';
import SidebarViewOptions from './SidebarViewOptions.vue';
import { useSidebar, type AgentTab } from './sidebarContext';
import { terminalDrawer } from '../../Composables/useTerminalDrawer';
import { activityDay, entryActivityAt, familyStatus, familyWaitingOn, selectedThread, sortByActivity, sortEntriesByActivity, startOfDay, SIDEBAR_STATUSES, type ActivityDay, type SidebarStatus } from '../../lib/sidebarTree';
import ProjectLogo from '../ProjectLogo.vue';
import { collapseOut, expandIn, rowTops, slideFrom } from '../../lib/sidebarMotion';
import { sidebarNodesKey } from './sidebarNodes';
import { useSidebarMention } from './sidebarMention';
import { useSidebarExpansion } from '../../Composables/useSidebarExpansion';
import { useSidebarKeys } from '../../Composables/useSidebarKeys';
import { useSidebarReorder } from '../../Composables/useSidebarReorder';
import { dropSidebarRow, moveSidebarRow } from './sidebarDrop';
import { useSettledValues } from '../../Composables/useSettledValues';
import { allAgents as allAgentsState, emptyFolderOwner, groupEntriesByProject, projectShown } from '../../lib/allAgents';
import { tabSnoozed } from '../../lib/snooze';
import { projectSnoozed } from '../../lib/projectSnooze';
import SnoozedProjectHeader from '../SnoozedProjectHeader.vue';
import HistorySidebarPanel from '../history/HistorySidebarPanel.vue';
import type { ProjectSummary } from '../../types';

// The sidebar's list. Subtitles show on every row or none, and which families
// are open is the user's choice, remembered on this device. Selecting an agent
// opens it.
const route = useRoute();
const router = useRouter();
const sidebar = useSidebar();
const newConversationTitle = newConversationShortcut() ? 'New conversation (Ctrl+N)' : 'New conversation';

function openNewConversation(projectId = sidebar.projectId.value): void {
  if (!projectId) return;
  sidebarLayout.drawerOpen = false;
  if (phoneLayout.value) {
    void router.push({ name: 'newConversation', params: { projectId } });
    return;
  }
  if ((route.name === 'project' || route.name === 'newConversation') && route.params.projectId === projectId) {
    focusArrivalInput();
    return;
  }
  void router.push({ name: 'project', params: { projectId } });
}

const toggleTerminals = useSidebarTerminals();
const openCommandPalette = inject(openCommandPaletteKey, null);
const PHONE_ACTION = 'relative flex h-11 w-11 shrink-0 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring';
const PHONE_NEEDS = 'flex h-11 shrink-0 items-center gap-1.5 rounded-lg px-2.5 text-[13px] font-medium text-muted-foreground transition-colors aria-pressed:text-amber-300 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring';

// `bots: false` leaves bots to their own list; `title` names the list instead
// of the project or All agents.
const props = withDefaults(defineProps<{ placement?: 'docked' | 'drawer' | 'phone' | undefined; bots?: boolean | undefined; title?: string | undefined }>(), { placement: 'docked', bots: true, title: undefined });
// History lists one project's conversations, so Threads keeps its own list.
const historyPanel = computed(() => props.placement !== 'phone' && sidebar.page.value === 'history' && Boolean(sidebar.projectId.value) && !sidebar.allAgents.value);

const pendingLaunches = useHarnessLaunchesFor(() => sidebar.shownProjectIds.value);
const expansion = useSidebarExpansion(() => sidebar.expansionScope.value);
const onlyWaiting = ref(false);
const waitingCount = computed(() => sidebar.tabs.value.filter((tab) => !tabSnoozed(tab) && tab.kind === 'agent' && Boolean(sidebar.familyAttention(tab.family))).length);
const isWorkingTab = (tab: AgentTab) => familyStatus(sidebar, tab.family, sidebar.activity(tab.family.root.session)) === 'working';
const hiddenWorkingCount = computed(() => expansion.view.value.hideWorking
  ? sidebar.tabs.value.filter((tab) => tab.kind === 'agent' && isWorkingTab(tab)).length
  : 0);

// Grouped by status, a family moves once its new status has lasted a moment,
// so output blips don't bounce it between groups. Needing you moves at once.
const liveStatuses = computed(() => new Map<string, SidebarStatus>(expansion.view.value.groupByStatus
  ? sidebar.tabs.value.flatMap((tab) => tab.kind === 'agent' && !tabSnoozed(tab) ? [[tab.key, familyStatus(sidebar, tab.family, sidebar.activity(tab.family.root.session))] as const] : [])
  : []));
const status = useSettledValues(() => liveStatuses.value, {
  minimumMs: 2_000,
  immediate: (next) => next === 'attention',
  delayFor: (next) => next === 'working' ? 1_500 : 2_500
});

// In All agents, snoozed projects you haven't switched off.
const snoozedProjects = computed(() => sidebar.allAgents.value
  ? sidebar.projects.value.filter((project) => projectSnoozed(project) && projectShown(allAgentsState, project.id))
  : []);

// All agents groups by day of last activity, and optionally project within
// each day, unless you'd rather sort them yourself.
const byDay = computed(() => sidebar.allAgents.value && expansion.view.value.groupByDay);
const byProject = computed(() => byDay.value && expansion.view.value.groupByProject);
const sorted = computed(() => expansion.view.value.sortByActivity);
// Checked each minute, so the days roll over at midnight and after sleep.
const today = ref(startOfDay(Date.now()));
const dayClock = setInterval(() => { today.value = startOfDay(Date.now()); }, 60_000);
onBeforeUnmount(() => clearInterval(dayClock));
// Days fold, remembered on this device. Today, yesterday, and the newest day
// start open. Triage (Needs you) opens every day and folds only for the
// moment, keeping your saved folds; a day holding an agent highlighted in a
// composer's @ menu opens while it is highlighted.
const triageFolds = ref<Record<string, boolean>>({});
watch(onlyWaiting, () => { triageFolds.value = {}; });
function dayOpen(id: string, newest: boolean): boolean {
  if (mentionDay.value === id) return true;
  if (onlyWaiting.value) return triageFolds.value[id] ?? true;
  return expansion.state.value.overrides[`day:${id}`] ?? (newest || id === 'today' || id === 'yesterday');
}
const FOLDED_DAY = 'opacity-30 group-hover/day:opacity-80 group-focus-visible/day:opacity-80';
function setDayOpen(id: string, open: boolean): void {
  if (onlyWaiting.value) triageFolds.value = { ...triageFolds.value, [id]: open };
  else expansion.setOpen(`day:${id}`, open);
}
const mentionDay = computed(() => {
  const key = mention.value?.tabKey;
  return key ? groups.value.find((group) => group.day && group.items.some((item) => itemTabs(item).some((tab) => tab.key === key)))?.day?.id ?? null : null;
});

type FolderItem = Extract<LayoutEntry, { kind: 'folder' }>;
type Item = StripTab | FolderItem;
interface Group { id: string; label: string | null; items: Item[]; sortable: boolean; project?: ProjectSummary; day?: ActivityDay }
const STATUS_RANK: Record<SidebarStatus, number> = { attention: 2, working: 1, idle: 0 };
function entryStatus(entry: LayoutEntry): SidebarStatus {
  const of = (tab: StripTab): SidebarStatus => {
    const value = status(tab.key) ?? 'idle';
    return expansion.view.value.hideWorking && value === 'working' ? 'idle' : value;
  };
  if (entry.kind === 'tab') return of(entry.tab);
  return entry.tabs.map(of).reduce<SidebarStatus>((worst, next) => STATUS_RANK[next] > STATUS_RANK[worst] ? next : worst, 'idle');
}
const groups = computed<Group[]>(() => {
  const hideWorking = expansion.view.value.hideWorking;
  const openAgents = sidebar.tabs.value.filter((tab): tab is AgentTab => !tabSnoozed(tab) && tab.kind === 'agent');
  const listed = openAgents.filter((tab) => (!onlyWaiting.value || Boolean(sidebar.familyAttention(tab.family)))
    && (!hideWorking || !isWorkingTab(tab)));
  const hiddenFolders = new Set(openAgents.filter((tab) => tab.folder && !listed.includes(tab)).map((tab) => tab.folder!));
  const placed = layoutEntries(listed, sidebar.layout.value)
    .filter((entry) => entry.kind !== 'folder' || entry.tabs.length > 0 || !hiddenFolders.has(entry.folder.id));
  const open = sorted.value ? sortEntriesByActivity(placed) : placed;
  const item = (entry: LayoutEntry): Item => entry.kind === 'tab' ? entry.tab : entry;
  const rest: Group[] = byDay.value
    ? groupsByDay(open).map(({ day, project, items }) => ({ id: project ? `project:${project.id}@${day.id}` : `day@${day.id}`, label: null, ...(project ? { project } : {}), day, items: items.map(item), sortable: !sorted.value }))
    : expansion.view.value.groupByStatus
    ? SIDEBAR_STATUSES.map(({ id, label }) => ({ id, label, items: open.filter((entry) => entryStatus(entry) === id).map(item), sortable: !sorted.value }))
    : [{ id: 'open', label: null, items: open.map(item), sortable: !sorted.value }];
  const snoozed = { id: 'snoozed', label: 'Snoozed', items: onlyWaiting.value ? [] : sidebar.tabs.value.filter((tab) => tab.kind === 'agent' && tabSnoozed(tab) && (!hideWorking || !isWorkingTab(tab))), sortable: false };
  return [...rest, snoozed].filter((group) => group.items.length);
});
// Newest day first; within each day, the rows in the order given, or split
// into projects in their order.
function groupsByDay(entries: LayoutEntry[]): Array<{ day: ActivityDay; project?: ProjectSummary; items: LayoutEntry[] }> {
  const owner = emptyFolderOwner(sidebar.layout.value, sidebar.tabs.value, sidebar.projects.value, sidebar.projectOf);
  const dayOf = new Map(entries.map((entry) => [entry.key, activityDay(entryActivityAt(entry), today.value)]));
  const days = [...new Map([...dayOf.values()].sort((a, b) => a.rank - b.rank).map((day) => [day.id, day])).values()];
  return days.flatMap((day) => {
    const items = entries.filter((entry) => dayOf.get(entry.key)?.id === day.id);
    if (!byProject.value) return [{ day, items }];
    return groupEntriesByProject(items, sidebar.projects.value, sidebar.projectOf, owner).map(({ project, items }) => ({ day, project, items }));
  });
}

type Entry =
  | { kind: 'divider'; key: string }
  | { kind: 'day'; key: string; day: ActivityDay; count: number; waiting: number; first: boolean; open: boolean; projects: ProjectSummary[] }
  | { kind: 'heading'; key: string; label: string; count: number; first: boolean }
  | { kind: 'folder'; key: string; folder: TabFolder; tabs: StripTab[]; open: boolean; group: string; gap: string | false }
  | { kind: 'tab'; key: string; tab: StripTab; group: string; gap: string | false; member: boolean; last: boolean };
function folderMembers(item: FolderItem, open: boolean): StripTab[] {
  if (open) return sorted.value ? sortByActivity(item.tabs) : item.tabs;
  return item.tabs.filter((tab) => tab.kind === 'agent'
    && (Boolean(sidebar.familyAttention(tab.family)) || sidebar.familyActive(tab.family)));
}
const itemTabs = (item: Item): StripTab[] => item.kind === 'folder' ? item.tabs : [item];
function dayEntry(day: ActivityDay, first: boolean, open: boolean): Entry {
  const sameDay = groups.value.filter((group) => group.day?.id === day.id);
  const tabs = sameDay.flatMap((group) => group.items.flatMap(itemTabs));
  return {
    kind: 'day',
    key: `day:${day.id}`,
    day,
    count: tabs.length,
    waiting: tabs.filter((tab) => tab.kind === 'agent' && Boolean(sidebar.familyAttention(tab.family))).length,
    first,
    open,
    // A folded day shows its projects' logos, in list order.
    projects: [...new Map(tabs.flatMap((tab) => {
      const project = sidebar.projectOf(tab);
      return project ? [[project.id, project] as const] : [];
    })).values()]
  };
}
// The newest day holding agents, which starts open; an empty folder's day
// doesn't count.
const newestDay = computed(() => groups.value.find((group) => group.day && group.items.some((item) => itemTabs(item).length > 0))?.day?.id ?? null);
const entries = computed<Entry[]>(() => groups.value.flatMap((group, groupIndex): Entry[] => {
  const previous = groups.value[groupIndex - 1];
  // A day's projects follow on evenly under one heading; each row carries
  // its project's logo instead of a heading of its own.
  if (group.day) {
    const starts = group.day.id !== previous?.day?.id;
    const open = dayOpen(group.day.id, newestDay.value === group.day.id);
    return [
      ...(starts ? [dayEntry(group.day, groupIndex === 0, open)] : []),
      ...(open ? groupItems(group, starts ? false : 'mt-0.5') : [])
    ];
  }
  return [
    ...(group.label ? [{ kind: 'heading' as const, key: `heading:${group.id}`, label: group.label, count: group.items.length, first: groupIndex === 0 }]
      : groupIndex > 0 ? [{ kind: 'divider' as const, key: `divider:${group.id}` }] : []),
    ...groupItems(group, false)
  ];
}));
function groupItems(group: Group, firstGap: string | false): Entry[] {
  return group.items.flatMap((item, index): Entry[] => {
    const gap = index > 0 ? 'mt-0.5' : firstGap;
    if (item.kind === 'folder') {
      const open = expansion.isOpen(item.key);
      const members = folderMembers(item, open);
      return [
        { kind: 'folder', key: item.key, folder: item.folder, tabs: item.tabs, open, group: group.id, gap },
        ...members.map((tab, at) => ({ kind: 'tab' as const, key: tab.key, tab, group: item.key, gap: false as const, member: true, last: at === members.length - 1 }))
      ];
    }
    return [{ kind: 'tab', key: item.key, tab: item, group: group.id, gap, member: false, last: false }];
  });
}
// Rows from several projects mix in All agents, so each names its own.
const rowProject = (tab: StripTab) => sidebar.allAgents.value ? sidebar.projectOf(tab) : null;
// One project's host goes unsaid on its own rows; in All agents each row says it.
const parentHost = computed(() => sidebar.allAgents.value ? undefined : sidebar.projectHost.value);

const list = ref<HTMLElement | null>(null);
// Folded days read the highlighted agent, and the slide watch below reads
// the list as soon as it is set up, so the highlight comes first.
const mention = useSidebarMention(
  () => sidebar.tabs.value,
  () => list.value,
  ({ sessionId }) => list.value?.querySelector<HTMLElement>(`[data-family="${CSS.escape(sessionId)}"], [data-row-key="${CSS.escape(`session:${sessionId}`)}"]`)
);
watch(() => `${sorted.value}|${entries.value.flatMap((entry) => {
  if (entry.kind !== 'tab' && entry.kind !== 'folder') return [];
  return [`${entry.key}:${entry.group}`];
}).sort().join()}|${entries.value.filter((entry) => entry.kind === 'tab' && !groupSortable(entry.group)).map((entry) => entry.key).join()}`, () => {
  if (!list.value) return;
  const before = rowTops(list.value.querySelectorAll<HTMLElement>('[data-sidebar-slide]'));
  void nextTick(() => slideFrom(before));
}, { flush: 'pre' });

function groupSortable(group: string): boolean {
  if (isFolderKey(group)) return !sorted.value;
  return groups.value.find((candidate) => candidate.id === group)?.sortable ?? false;
}

function expanded(tab: AgentTab): boolean {
  return expansion.isOpen(tab.family.rootId);
}
function setExpanded(rootId: string, open: boolean): void {
  expansion.setOpen(rootId, open);
}
function setFamilyOpen(tab: StripTab, open: boolean): void {
  if (tab.kind === 'agent') setExpanded(tab.family.rootId, open);
}
const thread = computed(() => selectedThread(sidebar, sidebar.tabs.value));
provide(sidebarNodesKey, {
  isOpen: (sessionId: string) => revealed(sessionId) || expansion.isNodeOpen(sessionId),
  setOpen: expansion.setOpen,
  expandOnSelect: true,
  dimmed: (id: string) => Boolean(thread.value && !thread.value.has(id))
});

function revealed(sessionId: string): boolean {
  return Boolean(mention.value?.ancestors.has(sessionId));
}

function subtitle(tab: AgentTab): string | null {
  return familyWaitingOn(sidebar, tab.family) ?? tab.family.root.session.snooze?.reminder ?? null;
}

function firstIn(key: string): string | null {
  const folder = entries.value.find((entry) => entry.kind === 'folder' && entry.key === key);
  return folder?.kind === 'folder' && folder.open ? folder.tabs[0]?.key ?? null : null;
}
function groupOf(key: string): string | undefined {
  const entry = entries.value.find((candidate) => candidate.key === key);
  return entry && (entry.kind === 'tab' || entry.kind === 'folder') ? entry.group : undefined;
}
const { onKeydown } = useSidebarKeys({ toggle: (node, open) => node.startsWith('day:') ? setDayOpen(node.slice('day:'.length), open) : setExpanded(node, open), move: (key, beforeKey, afterKey) => moveSidebarRow(sidebar, key, beforeKey, afterKey, groupOf(key)) });
const { setElement, draggingKey, dropLine, dropInto, onPointerDown, consumeClick } = useSidebarReorder(
  () => entries.value.flatMap((entry) => entry.kind === 'tab' || entry.kind === 'folder'
    ? entry.group === 'snoozed' ? [] : [{ key: entry.key, group: entry.group, folder: entry.kind === 'folder', sortable: groupSortable(entry.group) }]
    : []),
  (key, drop) => dropSidebarRow(sidebar, key, drop, firstIn)
);
</script>
