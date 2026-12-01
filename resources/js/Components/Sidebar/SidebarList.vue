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
          :label="sidebar.allAgents.value ? 'All agents' : sidebar.projectName.value"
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

    <div ref="list" class="min-h-0 flex-1 overflow-y-auto overflow-x-hidden px-0.5 pb-2 [scrollbar-width:thin]" @keydown="onKeydown">
      <!-- Mobile triage controls scroll with the list so nothing crowds the list. -->
      <div v-if="placement === 'phone'" class="flex items-center gap-1.5 px-1.5 pb-2 pt-1">
        <button
          type="button"
          class="flex h-8 items-center rounded-lg px-2.5 text-[13px] font-medium transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
          :class="!onlyWaiting ? 'bg-white/[0.1] text-foreground' : 'text-muted-foreground hover:bg-white/[0.06] hover:text-foreground'"
          :aria-pressed="!onlyWaiting"
          @click="onlyWaiting = false"
        >
          All
        </button>
        <button
          type="button"
          class="flex h-8 items-center gap-1.5 rounded-lg px-2.5 text-[13px] font-medium transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
          :class="onlyWaiting ? 'bg-amber-400/15 text-amber-300' : 'text-muted-foreground hover:bg-white/[0.06] hover:text-foreground'"
          :aria-pressed="onlyWaiting"
          @click="onlyWaiting = true"
        >
          <span>Needs you</span>
          <span v-if="waitingCount > 0" class="tabular-nums text-[12px]" :class="onlyWaiting ? 'text-amber-200' : 'text-amber-400'">{{ waitingCount }}</span>
        </button>
        <span class="flex-1" />
        <SidebarViewOptions trigger-class="h-8 w-8 rounded-lg" />
      </div>

      <!-- Bots come first and scroll naturally with the list. -->
      <BotList :phone="placement === 'phone'" :compact="placement !== 'phone'" :project-id="sidebar.projectId.value" :all="sidebar.allAgents.value" class="pt-0.5" />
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
          <!-- Grouped by project, a calm heading names each project with its count and hover +. -->
          <div v-else-if="entry.kind === 'rule'" data-sidebar-slide class="group/rule flex h-7 items-center gap-2 pl-2 pr-0.5 text-[12.5px] font-medium text-muted-foreground" :class="entry.first ? '' : 'mt-3'">
            <span class="min-w-0 flex-1 truncate">{{ entry.label }}</span>
            <HostBadge v-if="entry.project.host" :host="entry.project.host" />
            <span class="text-[12px] tabular-nums opacity-60 group-hover/rule:hidden">{{ entry.count }}</span>
            <Button
              variant="ghost"
              size="icon"
              class="hidden h-6 w-6 rounded-tab text-muted-foreground group-hover/rule:inline-flex focus-visible:inline-flex [&_svg]:h-3.5 [&_svg]:w-3.5"
              :title="`New conversation in ${entry.project.name}`"
              :aria-label="`New conversation in ${entry.project.name}`"
              @click="openNewConversation(entry.project.id, true)"
            >
              <Plus class="h-3.5 w-3.5" />
            </Button>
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
              :parent-host="rowParentHost(entry.tab)"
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
    <!-- Project pages and the project terminal drawer live in the sidebar footer. -->
    <div v-else class="flex shrink-0 items-center gap-0.5 border-t border-white/[0.06] px-1 pt-2">
      <LibraryMenu v-if="!sidebar.allAgents.value" />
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
import { computed, nextTick, provide, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { toast } from 'vue-sonner';
import { useHarnessLaunchesFor } from '../../Composables/useHarnessLaunch';
import { Plus, TerminalSquare } from 'lucide-vue-next';
import { isFolderKey, layoutEntries, type LayoutEntry, type StripTab, type TabFolder } from '../../lib/tabStrip';
import { launchPointed } from '../../lib/launchPointer';
import { focusArrivalInput } from '../../lib/arrivalFocus';
import { phoneLayout } from '../../lib/phoneLayout';
import { cn } from '@/lib/utils';
import { Button } from '../ui/button';
import { sidebarLayout } from './sidebarLayout';
import GetStarted from '../GetStarted.vue';
import BotList from '../BotList.vue';
import HarnessLaunchTabs from '../HarnessLaunchTabs.vue';
import LibraryMenu from './LibraryMenu.vue';
import SidebarAgentCard from './SidebarAgentCard.vue';
import SidebarCollapseButton from './SidebarCollapseButton.vue';
import SidebarFamily from './SidebarFamily.vue';
import SidebarFolderRow from './SidebarFolderRow.vue';
import SidebarViewOptions from './SidebarViewOptions.vue';
import { useSidebar, type AgentTab } from './sidebarContext';
import { closeTerminalDrawer, openTerminalDrawer, spawnDrawerShell, terminalDrawer } from '../../Composables/useTerminalDrawer';
import { useWorkbench } from '../../Composables/useWorkbench';
import { familyStatus, familyWaitingOn, selectedThread, sortByActivity, sortEntriesByActivity, SIDEBAR_STATUSES, type SidebarStatus } from '../../lib/sidebarTree';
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
import HostBadge from '../HostBadge.vue';
import HistorySidebarPanel from '../history/HistorySidebarPanel.vue';
import type { ProjectSummary } from '../../types';

// The sidebar's list. Subtitles show on every row or none, and which families
// are open is the user's choice, remembered on this device. Selecting an agent
// opens it.
const route = useRoute();
const router = useRouter();
const sidebar = useSidebar();
const { refresh } = useWorkbench();
const newConversationTitle = window.patterm.runtime !== 'browser' || Boolean(window.matchMedia?.('(display-mode: standalone)').matches)
  ? 'New conversation (Ctrl+N)' : 'New conversation';

function openNewConversation(projectId = sidebar.projectId.value, leaveAllAgents = false): void {
  if (!projectId) return;
  sidebarLayout.drawerOpen = false;
  if (phoneLayout.value) {
    void router.push({ name: 'newConversation', params: { projectId } });
    return;
  }
  if (leaveAllAgents) allAgentsState.active = false;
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
      if (sidebar.allAgents.value && !sidebar.shownProjectIds.value.includes(projectId)) allAgentsState.active = false;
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

const props = withDefaults(defineProps<{ placement?: 'docked' | 'drawer' | 'phone' }>(), { placement: 'docked' });
const historyPanel = computed(() => props.placement !== 'phone' && sidebar.page.value === 'history' && Boolean(sidebar.projectId.value));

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

// All agents groups by project unless you'd rather sort them yourself.
const byProject = computed(() => sidebar.allAgents.value && expansion.view.value.groupByProject);
const sorted = computed(() => expansion.view.value.sortByActivity);

type FolderItem = Extract<LayoutEntry, { kind: 'folder' }>;
type Item = StripTab | FolderItem;
interface Group { id: string; label: string | null; items: Item[]; sortable: boolean; project?: ProjectSummary }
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
  const rest: Group[] = byProject.value
    ? groupEntriesByProject(open, sidebar.projects.value, sidebar.projectOf, emptyFolderOwner(sidebar.layout.value, sidebar.tabs.value, sidebar.projects.value, sidebar.projectOf)).map(({ project, items }) => ({ id: `project:${project.id}`, label: project.name, project, items: items.map(item), sortable: !sorted.value }))
    : expansion.view.value.groupByStatus
    ? SIDEBAR_STATUSES.map(({ id, label }) => ({ id, label, items: open.filter((entry) => entryStatus(entry) === id).map(item), sortable: !sorted.value }))
    : [{ id: 'open', label: null, items: open.map(item), sortable: !sorted.value }];
  const snoozed = { id: 'snoozed', label: 'Snoozed', items: onlyWaiting.value ? [] : sidebar.tabs.value.filter((tab) => tab.kind === 'agent' && tabSnoozed(tab) && (!hideWorking || !isWorkingTab(tab))), sortable: false };
  return [...rest, snoozed].filter((group) => group.items.length);
});

type Entry =
  | { kind: 'divider'; key: string }
  | { kind: 'heading'; key: string; label: string; count: number; first: boolean }
  | { kind: 'rule'; key: string; label: string; count: number; first: boolean; project: ProjectSummary }
  | { kind: 'folder'; key: string; folder: TabFolder; tabs: StripTab[]; open: boolean; group: string; gap: string | false }
  | { kind: 'tab'; key: string; tab: StripTab; group: string; gap: string | false; member: boolean; last: boolean };
function folderMembers(item: FolderItem, open: boolean): StripTab[] {
  if (open) return sorted.value ? sortByActivity(item.tabs) : item.tabs;
  return item.tabs.filter((tab) => tab.kind === 'agent'
    && (Boolean(sidebar.familyAttention(tab.family)) || sidebar.familyActive(tab.family)));
}
const entries = computed<Entry[]>(() => groups.value.flatMap((group, groupIndex): Entry[] => [
  ...(group.project ? [{ kind: 'rule' as const, key: `heading:${group.id}`, label: group.project.name, count: group.items.length, first: groupIndex === 0, project: group.project }]
    : group.label ? [{ kind: 'heading' as const, key: `heading:${group.id}`, label: group.label, count: group.items.length, first: groupIndex === 0 }]
      : groupIndex > 0 ? [{ kind: 'divider' as const, key: `divider:${group.id}` }] : []),
  ...group.items.flatMap((item, index): Entry[] => {
    const gap = index > 0 && 'mt-0.5';
    if (item.kind === 'folder') {
      const open = expansion.isOpen(item.key);
      const members = folderMembers(item, open);
      return [
        { kind: 'folder', key: item.key, folder: item.folder, tabs: item.tabs, open, group: group.id, gap },
        ...members.map((tab, at) => ({ kind: 'tab' as const, key: tab.key, tab, group: item.key, gap: false as const, member: true, last: at === members.length - 1 }))
      ];
    }
    return [{ kind: 'tab', key: item.key, tab: item, group: group.id, gap, member: false, last: false }];
  })
]));
const rowProject = (tab: StripTab) => sidebar.allAgents.value && (!byProject.value || tab.folder) ? sidebar.projectOf(tab) : null;
const rowParentHost = (tab: StripTab) => sidebar.allAgents.value
  ? (byProject.value && !tab.folder ? sidebar.projectOf(tab)?.host : undefined)
  : sidebar.projectHost.value;

const list = ref<HTMLElement | null>(null);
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

const mention = useSidebarMention(
  () => sidebar.tabs.value,
  () => list.value,
  ({ sessionId }) => list.value?.querySelector<HTMLElement>(`[data-family="${CSS.escape(sessionId)}"], [data-row-key="${CSS.escape(`session:${sessionId}`)}"]`)
);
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
const { onKeydown } = useSidebarKeys({ toggle: setExpanded, move: (key, beforeKey, afterKey) => moveSidebarRow(sidebar, key, beforeKey, afterKey, groupOf(key)) });
const { setElement, draggingKey, dropLine, dropInto, onPointerDown, consumeClick } = useSidebarReorder(
  () => entries.value.flatMap((entry) => entry.kind === 'tab' || entry.kind === 'folder'
    ? entry.group === 'snoozed' ? [] : [{ key: entry.key, group: entry.group, folder: entry.kind === 'folder', sortable: groupSortable(entry.group) }]
    : []),
  (key, drop) => dropSidebarRow(sidebar, key, drop, firstIn)
);
</script>
