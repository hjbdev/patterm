<template>
  <header data-titlebar class="flex h-12 shrink-0 items-center gap-1.5 overflow-hidden bg-transparent px-2.5 sm:gap-2">
    <ResponsiveMenu v-model:open="projectMenuOpen" title="Projects" desktop-class="w-72">
      <template #trigger>
        <Button variant="ghost" size="sm" class="h-8 max-w-[60vw] shrink-0 justify-between gap-1.5 rounded-tab px-2.5 py-0.5 text-[14px] sm:max-w-64 sm:gap-2">
          <template v-if="allAgents">
            <Layers class="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />
            <span class="truncate">All agents</span>
          </template>
          <template v-else>
            <ProjectStatusLogo v-if="activeProject" :project="activeProject.project" :states="agentStates(activeProject.project.id)" :size="15" />
            <span class="truncate">{{ activeProject?.project.name ?? 'Projects' }}</span>
            <HostBadge v-if="activeProject?.project.host" :host="activeProject.project.host" />
            <!-- A phone shows one project's list, so another waiting shows here. -->
            <span v-if="phoneLayout && elsewhereWaiting" class="h-1.5 w-1.5 shrink-0 rounded-full bg-amber-400" aria-label="An agent in another project is waiting" />
          </template>
          <Badge v-if="shownAgentCount > 0" variant="secondary" class="ml-auto h-5 px-1.5 text-[11px] tabular-nums">
            {{ shownAgentCount }}
          </Badge>
          <ChevronDown class="h-4 w-4 shrink-0 opacity-70" />
        </Button>
      </template>
      <!-- On a phone: the projects, a ? on any with an agent waiting, then the
           ways out to every project. -->
      <template #mobile>
        <div class="space-y-1">
          <button v-for="projectGroup in switcherProjects" :key="projectGroup.project.id" type="button" :class="[MOBILE_ROW, !allAgents && projectGroup.project.id === activeProjectId ? 'bg-primary/10' : '', projectSnoozed(projectGroup.project) && 'text-muted-foreground opacity-70']" @click="selectMobileProject(projectGroup.project.id)">
            <ProjectStatusLogo :project="projectGroup.project" :states="agentStates(projectGroup.project.id)" :size="16" />
            <span class="min-w-0 flex-1 truncate">{{ projectGroup.project.name }}</span>
            <StatusIcon v-if="waiting(projectGroup.project.id)" :spec="activityIcon('question')" class="h-3.5 w-3.5" />
            <SnoozeIcon v-if="projectSnoozed(projectGroup.project)" class="h-4 w-4 shrink-0" />
            <HostBadge v-if="projectGroup.project.host" :host="projectGroup.project.host" />
            <UnreadDot :urgency="projectUnread(projectGroup.project.id) ? 'normal' : null" />
            <span v-if="openAgentCount(projectGroup, botHidden.sessions) > 0" class="min-w-5 text-right text-[13px] tabular-nums text-muted-foreground">{{ openAgentCount(projectGroup, botHidden.sessions) }}</span>
          </button>
          <div v-if="projects.length" class="my-2 border-t border-border" />
          <button type="button" :class="[MOBILE_ROW, allAgents ? 'bg-primary/10' : '']" @click="selectMobileAllAgents">
            <Layers class="h-4 w-4 text-muted-foreground" />
            <span class="min-w-0 flex-1 truncate">All agents</span>
            <span v-if="totalAgentCount > 0" class="min-w-5 text-right text-[13px] tabular-nums text-muted-foreground">{{ totalAgentCount }}</span>
          </button>
          <button type="button" :class="MOBILE_ROW" @click="selectMobileProject(null)">
            <LayoutGrid class="h-4 w-4 text-muted-foreground" />All projects
          </button>
          <NewProjectDialog @created="selectMobileProject">
            <template #trigger>
              <button type="button" :class="[MOBILE_ROW, 'text-muted-foreground']"><Plus class="h-4 w-4" />New project</button>
            </template>
          </NewProjectDialog>
        </div>
      </template>
    </ResponsiveMenu>

    <div class="ml-auto flex shrink-0 items-center gap-1.5">
      <Button variant="ghost" size="sm" class="h-8 gap-2 rounded-tab px-2.5 text-[13px] text-muted-foreground" aria-label="Search or jump to" @click="emit('commandPalette')">
        <Search class="h-4 w-4" />
      </Button>
      <NotificationTray />
      <Tooltip v-if="!sidecarAvailable">
        <TooltipTrigger as-child>
          <Badge variant="outline" class="h-6 cursor-help border-destructive/40 bg-destructive/10 px-2 text-[11px] text-destructive">
            {{ sidecarStatus }}
          </Badge>
        </TooltipTrigger>
        <TooltipContent align="end" class="max-w-72 bg-popover text-popover-foreground">
          <p class="font-medium">Terminal core unavailable</p>
          <p class="mt-1 text-muted-foreground">Agent and process terminals cannot launch until the native terminal sidecar starts.</p>
        </TooltipContent>
      </Tooltip>
    </div>
  </header>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { ChevronDown, Layers, LayoutGrid, Plus, Search } from 'lucide-vue-next';
import HostBadge from './HostBadge.vue';
import NewProjectDialog from './NewProjectDialog.vue';
import NotificationTray from './NotificationTray.vue';
import ProjectStatusLogo from './ProjectStatusLogo.vue';
import ResponsiveMenu from './ResponsiveMenu.vue';
import SnoozeIcon from './SnoozeIcon.vue';
import StatusIcon from './StatusIcon.vue';
import UnreadDot from './UnreadDot.vue';
import { Badge } from './ui/badge';
import { Button } from './ui/button';
import { Tooltip, TooltipContent, TooltipTrigger } from './ui/tooltip';
import { useBots } from '../Composables/useBots';
import { projectUnread } from '../Composables/useNotifications';
import { allAgents as allAgentsState, listedProjects, openAgentCount, projectShown } from '../lib/allAgents';
import { phoneLayout } from '../lib/phoneLayout';
import { prefetchProject, Tier } from '../lib/prefetch';
import { projectOverviews, type AgentState } from '../lib/projectOverview';
import { projectSnoozed, snoozedProjectsLast } from '../lib/projectSnooze';
import { activityIcon } from '../lib/statusIcons';
import type { ProjectWorkbench } from '../types';

const props = defineProps<{
  projects: ProjectWorkbench[];
  activeProjectId: string | null;
  sidecarStatus: string;
  sidecarAvailable: boolean;
  allAgents?: boolean;
  allAgentsCount?: number;
}>();
const { uncounted: botHidden } = useBots();

const emit = defineEmits<{
  selectProject: [projectId: string | null];
  selectAllAgents: [];
  commandPalette: [];
}>();

const projectAgentStates = computed(() => new Map(projectOverviews(props.projects, botHidden.value.sessions).map((overview) => [overview.project.id, overview.agents.map((agent) => agent.state)])));
const NO_AGENTS: AgentState[] = [];
function agentStates(projectId: string): AgentState[] {
  return projectAgentStates.value.get(projectId) ?? NO_AGENTS;
}
const MOBILE_ROW = 'flex min-h-11 w-full items-center gap-3 rounded-lg px-3 text-left text-sm hover:bg-muted/60 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';
function waiting(projectId: string): boolean {
  return agentStates(projectId).includes('waiting');
}
// Another awake project with an agent waiting on you.
const elsewhereWaiting = computed(() => props.projects.some((item) => item.project.id !== props.activeProjectId && !projectSnoozed(item.project) && waiting(item.project.id)));

const projectMenuOpen = ref(false);
watch(projectMenuOpen, (open) => {
  if (open) for (const projectGroup of props.projects) prefetchProject(projectGroup.project.id, Tier.Other);
});

function selectMobileAllAgents(): void {
  projectMenuOpen.value = false;
  emit('selectAllAgents');
}
function selectMobileProject(projectId: string | null): void {
  projectMenuOpen.value = false;
  emit('selectProject', projectId);
}

const activeProject = computed(() => props.projects.find((project) => project.project.id === props.activeProjectId) ?? null);
const shownAgentCount = computed(() => props.allAgents ? props.allAgentsCount ?? 0 : activeProject.value ? openAgentCount(activeProject.value, botHidden.value.sessions) : 0);
const switcherProjects = computed(() => snoozedProjectsLast(props.projects, (item) => item.project));
const totalAgentCount = computed(() => listedProjects(props.projects).filter((project) => projectShown(allAgentsState, project.project.id) && !projectSnoozed(project.project)).reduce((total, project) => total + openAgentCount(project, botHidden.value.sessions), 0));
</script>
