<template>
  <TooltipProvider :delay-duration="300">
    <CommandPalette v-model:open="paletteOpen"
      :context="commandContext"
      :on-launch="launchHarness"
      @navigate="navigateCommandResult"
      @workspace-search="searchQuery = $event; searchOpen = true"
      @new-conversation="openNewConversation"
      @settings="openSettings"
      @usage="openUsage"
      @routines="openRoutines"
      @refresh="refresh"
      @open-target="navigateSearchResult"
    />

    <WorkspaceSearchDialog v-model:open="searchOpen" :initial-query="searchQuery" @navigate="navigateSearchResult">
      <template #trigger>
        <span class="hidden" />
      </template>
    </WorkspaceSearchDialog>

    <div class="bg-[#080808]">
    <RouterView v-if="showStandalonePage" />

    <div v-else data-workbench class="flex h-dvh min-h-0 flex-col overflow-hidden bg-[#080808] text-foreground">
      <div class="flex min-h-0 flex-1">
      <SidebarModeRail
        v-if="!mobile"
        :projects="projects"
        :sidecar-status="sidecarStatus"
        :sidecar-available="sidecarAvailable"
        @command-palette="paletteOpen = true"
        @settings="openSettings"
        @usage="openUsage"
        @routines="openRoutines"
      />
      <WorkbenchSidebar v-if="!mobile" />

      <main
        id="workbench-main"
        class="relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden rounded-xl"
        :class="[
          !mobile
            ? 'my-2 mr-2 border border-white/[0.06]'
            : ['mx-1.5 mt-1.5 border-t border-white/5', !phoneTabsShown && 'mb-1.5'],
          workspaceTiled ? 'border-transparent' : 'bg-background'
        ]"
      >
        <div v-if="!loaded" class="p-5 text-sm text-muted-foreground">Loading project…</div>
        <!-- A bot isn't part of the project beside it, so it stays mounted, and
             a voice call stays up, while it moves off one that stops listing. -->
        <div v-else-if="!activeProject && route.name !== 'bot'" class="p-5 text-sm text-muted-foreground">{{ missingProjectHost ? `${missingProjectHost} isn't connected. Its projects come back when it reconnects.` : 'Project not found. Select another project from the toolbar.' }}</div>
        <template v-else>
          <PhonePageHeader v-if="mobile && phonePage && activeProject" :project-id="activeProject.project.id" :title="phonePage.title" :up="phonePage.up ?? undefined" />
          <div class="relative min-h-0 flex-1">
            <RouterView v-slot="{ Component }">
              <KeepAlive :include="['TerminalPage', 'BotPage', 'ProjectPage']" :max="4">
                <component :is="Component" />
              </KeepAlive>
            </RouterView>
          </div>
          <TerminalDrawer
            v-if="!mobile && terminalDrawer.open && route.name !== 'process'"
            :processes="drawerProcesses"
            :sessions="activeAgentModeSessions"
            :active-project-id="activeProjectId"
            :owner-project-id="ownerProjectId"
          />
        </template>
        <div
          v-if="navigationMode"
          role="status"
          class="pointer-events-none absolute bottom-4 left-1/2 z-50 flex -translate-x-1/2 items-center gap-3 rounded-lg border border-primary/40 bg-popover/95 px-3 py-1.5 text-xs text-muted-foreground shadow-lg"
        >
          <span class="font-medium text-foreground">Navigate</span>
          <span class="flex items-center gap-1"><kbd class="rounded border border-border/70 px-1 text-[10px]">A</kbd><kbd class="rounded border border-border/70 px-1 text-[10px]">D</kbd> agents</span>
          <span class="flex items-center gap-1"><kbd class="rounded border border-border/70 px-1 text-[10px]">W</kbd><kbd class="rounded border border-border/70 px-1 text-[10px]">S</kbd> subagents</span>
          <span class="flex items-center gap-1"><kbd class="rounded border border-border/70 px-1 text-[10px]">1–9</kbd> jump</span>
          <span class="flex items-center gap-1"><kbd class="rounded border border-border/70 px-1 text-[10px]">Esc</kbd> done</span>
        </div>
      </main>
      </div>
      <PhoneTabBar v-if="phoneTabsShown" />
    </div>
    </div>

    <CloseConfirmDialog />
    <SnoozeDialog />
    <ProjectSnoozeDialog />
    <!-- Row menus open these: the sidebar's, and the agent header's in any layout. -->
    <SidebarDialogs />
    <ProjectActionDialogs />
  </TooltipProvider>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, provide, ref, watch } from 'vue';
import { useEventListener } from '@vueuse/core';
import { RouterView } from 'vue-router';
import CloseConfirmDialog from '../Components/CloseConfirmDialog.vue';
import SnoozeDialog from '../Components/SnoozeDialog.vue';
import ProjectSnoozeDialog from '../Components/ProjectSnoozeDialog.vue';
import { tabSnoozed } from '../lib/snooze';
import { projectSnoozed } from '../lib/projectSnooze';
import { showSnoozed } from '../Composables/useSnooze';
import CommandPalette from '../Components/CommandPalette.vue';
import TerminalDrawer from '../Components/TerminalDrawer.vue';
import PhoneTabBar from '../Components/Phone/PhoneTabBar.vue';
import PhonePageHeader from '../Components/Phone/PhonePageHeader.vue';
import WorkspaceSearchDialog from '../Components/WorkspaceSearchDialog.vue';
import SidebarDialogs from '../Components/Sidebar/SidebarDialogs.vue';
import SidebarModeRail from '../Components/Sidebar/SidebarModeRail.vue';
import ProjectActionDialogs from '../Components/ProjectActionDialogs.vue';
import WorkbenchSidebar from '../Components/Sidebar/WorkbenchSidebar.vue';
import { phoneLayout } from '../lib/phoneLayout';
import { phoneTabFor, phoneThreadsEntry, phoneTyping, rememberPhoneThreads } from '../lib/phoneTabs';
import { provideSidebarContext } from '../Components/Sidebar/sidebarContext';
import { TooltipProvider } from '../Components/ui/tooltip';
import { APPEARANCE_SETTINGS_CHANGED_EVENT, applyUiFont, DEFAULT_APPEARANCE_SETTINGS, lastKnownAppearanceSettings, loadAppearanceSettings, normalizeAppearanceSettings, type AppearanceSettings } from '../appearance/AppearanceSettings';
import { useWorkbench } from '../Composables/useWorkbench';
import { showBotAgents, useBots } from '../Composables/useBots';
import { botHomeProjectId, botLinkTarget } from '../lib/bots';
import { useHarnessLaunch, useHarnessLaunchCleanup } from '../Composables/useHarnessLaunch';
import { closeTerminalDrawer, openTerminalDrawer, terminalDrawer, toggleTerminalDrawer } from '../Composables/useTerminalDrawer';
import { useWorkbenchNavigation } from '../Composables/useWorkbenchNavigation';
import { focusArrivalInput } from '../lib/arrivalFocus';
import { readRecentProjectIds, rememberRecentProject } from '../lib/recentProjects';
import { sidebarLayout } from '../Components/Sidebar/sidebarLayout';
import {
  agentOptionTargetByDelta,
  activeAgentSessions,
  buildAgentTabFamilies,
  matchesAgentTabSelection,
  type AgentTabSelectionTarget,
  type SelectedAgentByRoot
} from '../lib/agentTabs';
import { openCommandPaletteKey } from '../lib/commandPalette';
import { isNavigationModeToggle, navigationModeAction } from '../lib/navigationMode';
import { activeProcesses } from '../lib/processTabs';
import { agentTabKey, buildStripTabs, EMPTY_TAB_LAYOUT, entryTabs, forgetClosedTabs, isFolderKey, layoutEntries, processTabKey, withLiveTabs, type StripTab, type TabLayout } from '../lib/tabStrip';
import { useTabLayouts } from '../Composables/useTabLayouts';
import { ALL_AGENTS_SCOPE, allAgents, allAgentsHiding, buildAllAgentsView, emptyFolderOwner, groupEntriesByProject, listedProjects, projectShown, tabsGroupedByProject } from '../lib/allAgents';
import { useSidebarExpansion } from '../Composables/useSidebarExpansion';
import { workspaceTiled } from '../Composables/usePinnedPanels';
import type { ProcessRecord, ProjectSummary, SessionRecord } from '../types';
import { startPrefetch } from '../lib/prefetch';

const { projects, botProjects, sidecarStatus, sidecarAvailable, loaded, refresh } = useWorkbench();
// Bots list in their own sidebar section and stay out of the agent lists. Their
// helpers list in their projects unless you hide agents started by bots.
const { hidden: botHidden, all: allBots, loaded: botsLoaded } = useBots();
const { router, route, activeProjectId, activeProject, selectedAgent, selectedProcess, activeTerminalId, projectViewMode,
  activeWorkspacePage, selectProject, selectTerminal } = useWorkbenchNavigation();

// Remember the active project so opening `/` restores its composer.
watch(activeProjectId, (projectId) => {
  if (projectId) rememberRecentProject(readRecentProjectIds(globalThis.localStorage), projectId, globalThis.localStorage);
}, { immediate: true });

// Navigating to a full-screen process closes the drawer so only one TerminalPane mounts.
watch(() => route.name, (name) => {
  if (name === 'process') closeTerminalDrawer();
});

// Links into a bot's own project, such as its notification, open the bot
// beside one of your projects it shows in instead.
// A paired host's records leave when its link drops; its project IDs carry
// its name, so the page can say which host went rather than "not found".
const missingProjectHost = computed(() => {
  const id = String(route.params.projectId ?? '');
  const colon = id.indexOf(':');
  return colon > 0 ? id.slice(0, colon) : null;
});

watch([() => route.params.projectId, () => route.params.sessionId, botProjects, projects, botsLoaded], () => {
  const own = botProjects.value.find((project) => project.project.id === route.params.projectId);
  if (!own) return;
  const target = botLinkTarget(own, route.params.sessionId, botsLoaded.value ? allBots.value : null, listedProjects(projects.value).map((project) => project.project.id), loaded.value);
  if (target === 'projects') void router.replace({ name: 'projects' });
  else if (target !== 'wait') void router.replace({ name: 'bot', params: { projectId: target.projectId, botId: target.botId } });
});
// Links to a bot that name no project, such as the assistant's notifications,
// open it beside its home project once the bots and projects are known. So
// does a bot whose project stops listing, as Personal does once you add one.
watch([() => route.name, () => route.params.projectId, () => route.params.botId, projects, botsLoaded, loaded], () => {
  if (!botsLoaded.value || !loaded.value) return;
  const projectIds = listedProjects(projects.value).map((project) => project.project.id);
  if (route.name !== 'botLink' && !(route.name === 'bot' && !projectIds.includes(String(route.params.projectId)))) return;
  const botId = String(route.params.botId);
  const projectId = botHomeProjectId(allBots.value.find((bot) => bot.id === botId), projectIds);
  if (projectId) void router.replace({ name: 'bot', params: { projectId, botId } });
}, { immediate: true });
useHarnessLaunchCleanup();
const { launchHarness } = useHarnessLaunch();
// Reads ahead what the user is likely to open next, as the connection allows.
startPrefetch(() => activeProjectId.value);
const selectedAgentByRoot = ref<SelectedAgentByRoot>({});
const navigationMode = ref(false);
const tabLayouts = useTabLayouts();
const paletteOpen = ref(false);
provide(openCommandPaletteKey, () => { paletteOpen.value = true; });
const searchOpen = ref(false);
const searchQuery = ref('');
const mobile = phoneLayout;
// A phone's tab bar shows under the pages that belong to a tab, and gives a
// text field the bottom of the screen while you type.
const phoneTabsShown = computed(() => mobile.value && !phoneTyping.value && phoneTabFor(route, allAgents.active) !== null);
// On a phone, a project's URL shows Threads or the project's own list as its
// history entry recorded, and switching in place updates the entry.
function syncPhoneThreads(): void {
  if (mobile.value && route.name === 'project') allAgents.active = phoneThreadsEntry();
}
syncPhoneThreads();
onBeforeUnmount(router.afterEach(syncPhoneThreads));
useEventListener(window, 'popstate', syncPhoneThreads);
watch(() => allAgents.active, (threads) => {
  if (mobile.value && route.name === 'project') rememberPhoneThreads(threads);
});
const showStandalonePage = computed(() => !activeProjectId.value || route.name === 'settings' || route.name === 'usage' || route.name === 'routines' || route.name === 'routineLog');
// Pages opened over a phone's list, and where Back goes from each when
// there's nothing in the project to step back to: up to the Library, or from
// a todo or scratchpad, up to its list.
const PHONE_PAGE_TITLES: Partial<Record<string, string>> = { library: 'Library', worktrees: 'Worktrees', history: 'History', todos: 'Todos', scratchpads: 'Scratchpads', media: 'Media', launch: 'New agent', newConversation: 'New conversation' };
const phonePage = computed(() => {
  const projectId = activeProjectId.value;
  const name = typeof route.name === 'string' ? route.name : '';
  const title = PHONE_PAGE_TITLES[name];
  if (!projectId || !title) return null;
  // The Library is a tab of its own, so it has nowhere to go back to.
  const up = name === 'library' ? null
    : name === 'launch' || name === 'newConversation' ? { name: 'project', params: { projectId } }
    : route.params.recordId ? { name, params: { projectId } }
      : { name: 'library', params: { projectId } };
  return { title, up };
});

function newConversationProjectId(): string | null {
  if (activeProjectId.value) return activeProjectId.value;
  const listed = listedSummaries.value;
  if (!listed.length) return null;
  const recent = readRecentProjectIds(globalThis.localStorage).find((id) => listed.some((project) => project.id === id));
  return recent ?? listed[0]?.id ?? null;
}

function openNewConversation(): void {
  const projectId = newConversationProjectId();
  if (!projectId) return;
  sidebarLayout.drawerOpen = false;
  if (mobile.value) {
    if (route.name === 'newConversation' && route.params.projectId === projectId) {
      focusArrivalInput();
      return;
    }
    void router.push({ name: 'newConversation', params: { projectId } });
    return;
  }
  if ((route.name === 'project' || route.name === 'newConversation') && route.params.projectId === projectId) {
    focusArrivalInput();
    return;
  }
  void router.push({ name: 'project', params: { projectId } });
}

function openSettings(): void {
  void router.push({ name: 'settings' });
}

function openUsage(): void {
  void router.push({ name: 'usage' });
}

function openRoutines(): void {
  void router.push({ name: 'routines' });
}

const currentAppearance = ref<AppearanceSettings>(lastKnownAppearanceSettings() ?? DEFAULT_APPEARANCE_SETTINGS);

onMounted(async () => {
  window.addEventListener('keydown', handleAgentTabShortcut, true);
  window.addEventListener('pointerdown', exitNavigationMode, true);
  window.addEventListener('blur', exitNavigationMode);
  // Shared with the terminal pane, which needs the same settings before its first paint.
  const settings = await loadAppearanceSettings();
  currentAppearance.value = settings;
  applyUiFont(settings, mobile.value);
  window.addEventListener(APPEARANCE_SETTINGS_CHANGED_EVENT, handleAppearanceSettingsChanged);
});

watch(mobile, (isMobile) => {
  applyUiFont(currentAppearance.value, isMobile);
});

onBeforeUnmount(() => {
  window.removeEventListener('keydown', handleAgentTabShortcut, true);
  window.removeEventListener('pointerdown', exitNavigationMode, true);
  window.removeEventListener('blur', exitNavigationMode);
  window.removeEventListener(APPEARANCE_SETTINGS_CHANGED_EVENT, handleAppearanceSettingsChanged);
});

function handleAppearanceSettingsChanged(event: Event): void {
  const settings = normalizeAppearanceSettings((event as CustomEvent<AppearanceSettings>).detail);
  currentAppearance.value = settings;
  applyUiFont(settings, mobile.value);
}

function handleAgentTabShortcut(event: KeyboardEvent): void {
  if (event.isComposing) return;
  if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.code === 'Backquote') {
    if (event.repeat || mobile.value || showStandalonePage.value || !activeProject.value) return;
    if (document.querySelector('[role="dialog"][data-state="open"], [role="alertdialog"][data-state="open"]')) return;
    event.preventDefault();
    event.stopPropagation();
    if (route.name === 'process') {
      const projectId = typeof route.params.projectId === 'string' ? route.params.projectId : activeProjectId.value;
      const processId = typeof route.params.processId === 'string' ? route.params.processId : undefined;
      if (projectId) {
        if (showingAll.value && !shownProjectIds.value.includes(projectId)) allAgents.active = false;
        void router.push({ name: 'project', params: { projectId } }).then(() => openTerminalDrawer(processId));
      }
      return;
    }
    toggleTerminalDrawer();
    return;
  }
  if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'n') {
    if (event.repeat) return;
    if (!paletteOpen.value && !searchOpen.value && document.querySelector('[role="dialog"][data-state="open"], [role="alertdialog"][data-state="open"]')) return;
    const projectId = newConversationProjectId();
    if (!projectId) return;
    event.preventDefault();
    event.stopPropagation();
    paletteOpen.value = false;
    searchOpen.value = false;
    navigationMode.value = false;
    openNewConversation();
    return;
  }
  if (!navigationMode.value && (!isNavigationModeToggle(event) || isEditableShortcutTarget(event.target))) return;

  const action = navigationModeAction(event, navigationMode.value);
  if (action.type === 'none') return;
  if (action.type === 'exit') {
    navigationMode.value = false;
    if (!action.consume) return;
  } else if (action.type === 'enter') {
    navigationMode.value = true;
  } else if (action.type === 'option') {
    const target = agentOptionTargetByDelta(currentAgentFamilies.value, activeTerminalId.value, action.delta, selectedAgent.value?.id ?? null);
    if (target) selectAgentTabTarget(target);
  } else {
    selectNavigationTab(action.type === 'jump' ? action.index : null, action.type === 'tab' ? action.delta : 0);
  }
  event.preventDefault();
  event.stopPropagation();
}

// Sidebar agent rows in visual order, each folder's in its place.
function selectNavigationTab(index: number | null, delta: number): void {
  const tabs = shownStripTabs.value.flatMap((tab) => tab.kind === 'agent'
    ? [{
        id: tab.key,
        selected: tab.family.options.some((option) => matchesAgentTabSelection(option.session, activeTerminalId.value, selectedAgent.value?.id ?? null)),
        select: () => selectAgentTabTarget({ rootId: tab.family.rootId, session: tab.family.active })
      }]
    : []);
  if (!tabs.length) return;
  const current = tabs.findIndex((tab) => tab.selected);
  const target = tabs[index ?? (current + delta + tabs.length) % tabs.length];
  if (!target) return;
  const focusedTab = document.activeElement instanceof HTMLElement && document.activeElement.hasAttribute('data-patterm-tab-id');
  target.select();
  if (focusedTab) {
    const button = [...document.querySelectorAll<HTMLButtonElement>('[data-patterm-tab-id]')]
      .find((element) => element.dataset.pattermTabId === target.id);
    button?.focus();
  }
}

function exitNavigationMode(): void {
  navigationMode.value = false;
}

function isEditableShortcutTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  // Agent inputs keep tab shortcuts, matching terminal tabs.
  if (target.dataset.pattermTerminalInput === 'true' || target.hasAttribute('data-patterm-integrated-input')) return false;
  if (target.isContentEditable) return true;
  return Boolean(target.closest('input, textarea, select, [contenteditable="true"]'));
}

function selectAgentTabTarget(target: AgentTabSelectionTarget): void {
  selectedAgentByRoot.value = { ...selectedAgentByRoot.value, [target.rootId]: target.session.id };
  selectAgentSession(target.session);
}

// All agents keeps one order of its own, apart from each project's.
const tabLayoutScope = computed(() => showingAll.value ? ALL_AGENTS_SCOPE : activeProjectId.value);

// Edits apply to the whole saved layout, as the server has it when they
// save, so tabs that don't show here, from projects switched off or started by
// bots, keep their places and folders. Tabs this window knows have closed are
// forgotten; tabs another window added meanwhile are kept.
function updateCurrentTabLayout(edit: (layout: TabLayout) => TabLayout): void {
  const scope = tabLayoutScope.value;
  if (!scope) return;
  const live = everyStripTabs.value.map((tab) => tab.key);
  const kept = new Set([...live, ...(showingAll.value ? hiddenTabKeys.value : []), ...hiddenBotKeys.value]);
  const shown = tabLayouts.layout(scope);
  const closed = new Set([...shown.order, ...Object.keys(shown.filed)].filter((key) => !isFolderKey(key) && !kept.has(key)));
  tabLayouts.save(scope, (layout) => forgetClosedTabs(edit(withLiveTabs(layout, live)), (key) => !closed.has(key)));
}

const currentTabLayout = computed(() => tabLayoutScope.value ? tabLayouts.layout(tabLayoutScope.value) : EMPTY_TAB_LAYOUT);

// All agents lists every shown project's agents instead of the route's
// project's. Opening one goes to its own project and keeps the list.
const showingAll = computed(() => allAgents.active && Boolean(activeProject.value));
const allAgentsHidden = computed(() => allAgentsHiding(allAgents, projects.value));
const allAgentsView = computed(() => buildAllAgentsView(projects.value, allAgentsHidden.value.hidden));
const rawScopeProcesses = computed(() => showingAll.value ? allAgentsView.value.processes : activeProject.value?.processes ?? []);
const scopeProcesses = computed(() => rawScopeProcesses.value
  .filter((process) => !botHidden.value.processes.has(process.id)));
const scopeTimers = computed(() => showingAll.value ? allAgentsView.value.timers : activeProject.value?.timers ?? []);
const listedSummaries = computed(() => listedProjects(projects.value).map((item) => item.project));
// The projects whose agents and starting launches show.
const shownProjectIds = computed(() => showingAll.value
  ? listedSummaries.value.filter((project) => projectShown(allAgentsHidden.value, project.id)).map((project) => project.id)
  : activeProjectId.value ? [activeProjectId.value] : []);
// Tabs of the projects switched off, whose places All agents keeps.
const hiddenTabKeys = computed(() => new Set(listedProjects(projects.value).filter((item) => !projectShown(allAgentsHidden.value, item.project.id))
  .flatMap((item) => item.projectSessions.map((session) => agentTabKey(session.id)))));
function projectOf(id: string): ProjectSummary | null {
  return allAgentsView.value.owners.get(id) ?? null;
}
// The project a session or process opens in.
function ownerProjectId(id: string): string | null {
  return (showingAll.value ? projectOf(id)?.id : null) ?? activeProject.value?.project.id ?? null;
}

const agentModeSessions = computed<SessionRecord[]>(() => (showingAll.value ? allAgentsView.value.sessions : activeProject.value?.projectSessions ?? [])
  .filter((session) => !botHidden.value.sessions.has(session.id)));
const activeAgentModeSessions = computed<SessionRecord[]>(() => activeAgentSessions(agentModeSessions.value));
const activeProjectProcesses = computed(() => activeProcesses(scopeProcesses.value));
// Keep an explicitly opened running shell in the current project scope
// visible in the drawer even if its owning bot helper is hidden.
const drawerProcesses = computed(() => {
  const list = activeProjectProcesses.value;
  const pinnedId = terminalDrawer.activeProcessId;
  if (!pinnedId || list.some((process) => process.id === pinnedId)) return list;
  const pinned = activeProcesses(rawScopeProcesses.value).find((process) => process.id === pinnedId);
  return pinned ? [pinned, ...list] : list;
});
const currentStripTabs = computed(() => buildStripTabs(
  buildAgentTabFamilies(activeAgentModeSessions.value, selectedAgentByRoot.value),
  [],
  currentTabLayout.value
));
const allAgentsOptions = useSidebarExpansion(() => ALL_AGENTS_SCOPE);
const groupedByProject = computed(() => showingAll.value && allAgentsOptions.view.value.groupByDay && allAgentsOptions.view.value.groupByProject);
const shownStripTabs = computed(() => {
  const asleep = currentStripTabs.value.filter(tabSnoozed);
  const listed = showSnoozed.value ? currentStripTabs.value : currentStripTabs.value.filter((tab) => !tabSnoozed(tab));
  const entries = layoutEntries(currentStripTabs.value.filter((tab) => !tabSnoozed(tab)), currentTabLayout.value);
  const awake = groupedByProject.value
    ? groupEntriesByProject(entries, listedSummaries.value, stripTabProject, emptyFolderOwner(currentTabLayout.value, listed, listedSummaries.value, stripTabProject)).flatMap((group) => group.items)
    : entries;
  return [...entryTabs(awake), ...(showSnoozed.value ? groupedByProject.value ? tabsGroupedByProject(asleep, listedSummaries.value, stripTabProject) : asleep : [])];
});
// Tabs of agents started by bots while you hide them.
const hiddenBotKeys = computed(() => new Set(showBotAgents.value ? [] : [...[...botHidden.value.sessions].map(agentTabKey), ...[...botHidden.value.processes].map(processTabKey)]));
function stripTabProject(tab: StripTab): ProjectSummary | null {
  return projectOf(tab.kind === 'agent' ? tab.family.rootId : tab.process.id);
}
const currentAgentFamilies = computed(() => currentStripTabs.value.flatMap((tab) => tab.kind === 'agent' ? [tab.family] : []));
// All agents with snoozed projects' tabs too, which the strip leaves out:
// their tabs keep their slots.
const everyAgentsView = computed(() => showingAll.value ? buildAllAgentsView(projects.value, allAgents.hidden) : null);
const everyStripTabs = computed(() => {
  const view = everyAgentsView.value;
  if (!view) return currentStripTabs.value;
  const sessions = activeAgentSessions(view.sessions.filter((session) => !botHidden.value.sessions.has(session.id)));
  return buildStripTabs(buildAgentTabFamilies(sessions, selectedAgentByRoot.value), [], currentTabLayout.value);
});

const sidebarShown = computed(() => !mobile.value && Boolean(activeProject.value) && !showStandalonePage.value);
const agentPage = computed(() => activeWorkspacePage.value === 'workbench' && projectViewMode.value === 'agents');
provideSidebarContext({
  projectId: () => activeProjectId.value ?? '',
  projectName: () => activeProject.value?.project.name ?? 'Projects',
  projectHost: () => activeProject.value?.project.host,
  shown: () => sidebarShown.value,
  tabs: () => shownStripTabs.value,
  processes: () => scopeProcesses.value,
  timers: () => scopeTimers.value,
  allAgents: () => showingAll.value,
  projects: () => listedSummaries.value,
  projectOf,
  shownProjectIds: () => shownProjectIds.value,
  worktreeCount: () => activeProject.value?.worktrees.length ?? 0,
  repository: () => activeProject.value?.project.kind !== 'personal',
  activeTerminalId: () => agentPage.value ? activeTerminalId.value : null,
  activeSessionId: () => agentPage.value ? selectedAgent.value?.id ?? null : null,
  page: () => route.name === 'worktrees' || route.name === 'history' || route.name === 'todos' || route.name === 'scratchpads' || route.name === 'media' ? route.name : null,
  selectSession: (rootId, session) => selectAgentTabTarget({ rootId, session }),
  selectProcess: selectAgentProcess,
  navigate: (page) => { if (activeProjectId.value) void router.push({ name: page, params: { projectId: activeProjectId.value } }); },
  layout: () => currentTabLayout.value,
  updateLayout: updateCurrentTabLayout,
});

// Integrated agents have no terminal, so the palette also gets the routed agent
// or process. IDs, not records: a record changes on every workbench update.
const activeSessionId = computed(() => selectedAgent.value?.id ?? null);
const activeProcessId = computed(() => selectedProcess.value?.id ?? null);
const commandContext = computed(() => ({
  active_project_id: activeProjectId.value,
  active_terminal_id: activeTerminalId.value,
  active_tab: activeWorkspacePage.value === 'history' ? 'history' : projectViewMode.value,
  active_session_id: activeSessionId.value,
  active_process_id: activeProcessId.value
}));

function selectAgentSession(session: SessionRecord): void {
  const projectId = ownerProjectId(session.id);
  if (!projectId || session.processStatus === 'closed') return;
  void router.push({ name: 'agent', params: { projectId, sessionId: session.id } });
}

async function openDesktopProcess(projectId: string, processId: string): Promise<void> {
  if (route.name === 'process') {
    if (showingAll.value && !shownProjectIds.value.includes(projectId)) allAgents.active = false;
    await router.push({ name: 'process', params: { projectId, processId } });
    return;
  }
  const outsideScope = showingAll.value ? !shownProjectIds.value.includes(projectId) : activeProjectId.value !== projectId;
  if (outsideScope) {
    if (showingAll.value) allAgents.active = false;
    if (activeProjectId.value !== projectId) await router.push({ name: 'project', params: { projectId } });
  }
  if (activeProjectProcesses.value.some((process) => process.id === processId)) {
    openTerminalDrawer(processId);
  } else {
    await router.push({ name: 'process', params: { projectId, processId } });
  }
}

function selectAgentProcess(process: ProcessRecord): void {
  if (process.status !== 'running') return;
  const projectId = ownerProjectId(process.id);
  if (!projectId) return;
  if (!mobile.value) {
    void openDesktopProcess(projectId, process.id);
    return;
  }
  if (process.ptyProcessId) void selectTerminal(projectId, process.ptyProcessId);
}

async function openDesktopTerminal(projectId: string, terminalId: string): Promise<void> {
  let project = projects.value.find((item) => item.project.id === projectId);
  if (!project?.processes.some((item) => item.ptyProcessId === terminalId && item.status === 'running')) {
    await refresh();
    project = projects.value.find((item) => item.project.id === projectId);
  }
  const process = project?.processes.find((item) => item.ptyProcessId === terminalId && item.status === 'running');
  if (process) await openDesktopProcess(projectId, process.id);
}

interface SearchResultTarget {
  project_id: string | null;
  tab: string | null;
  terminal_process_id: string | null;
  record_id?: string;
  conversation_id?: string | null;
  conversation_message_id?: string | null;
  host?: string | null;
}

function navigateSearchResult(target: SearchResultTarget): void {
  const projectId = target.project_id ?? activeProjectId.value;
  if (!projectId) return;
  if (target.tab === 'history') {
    void router.push({ name: 'history', params: { projectId }, query: {
      conversation: target.conversation_id ?? undefined, message: target.conversation_message_id ?? undefined,
      ...(target.host ? { host: target.host } : {})
    } });
  } else if (target.terminal_process_id) {
    if (!mobile.value) void openDesktopTerminal(projectId, target.terminal_process_id);
    else void selectTerminal(projectId, target.terminal_process_id);
  } else if (target.tab === 'worktrees' || target.tab === 'todos' || target.tab === 'scratchpads' || target.tab === 'media') {
    void router.push({ name: target.tab, params: { projectId, ...((target.tab === 'todos' || target.tab === 'scratchpads') && target.record_id ? { recordId: target.record_id } : {}) } });
  } else {
    void selectProject(projectId);
  }
}

interface CommandNavigateTarget {
  projectId?: string | undefined;
  tab?: string | undefined;
  terminalProcessId?: string | undefined;
  sessionId?: string | undefined;
  processId?: string | undefined;
  recordId?: string | undefined;
}

function navigateCommandResult(target: CommandNavigateTarget): void {
  if (target.projectId && target.sessionId) {
    void router.push({ name: 'agent', params: { projectId: target.projectId, sessionId: target.sessionId } });
    return;
  }
  if (target.projectId && target.processId) {
    if (!mobile.value) {
      void openDesktopProcess(target.projectId, target.processId);
      return;
    }
    void router.push({ name: 'process', params: { projectId: target.projectId, processId: target.processId } });
    return;
  }
  navigateSearchResult({ project_id: target.projectId ?? null, tab: target.tab ?? null, terminal_process_id: target.terminalProcessId ?? null, ...(target.recordId ? { record_id: target.recordId } : {}) });
}
</script>
