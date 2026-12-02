<template>
  <!-- The Projects sidebar: the project you're in, named by a switcher that
       lists the rest, then its pages and its threads. -->
  <div class="flex h-full min-h-0 flex-col">
    <div class="flex h-11 shrink-0 items-center gap-0.5 px-1.5">
      <Popover v-model:open="pickerOpen">
        <!-- The anchor places the list: the trigger sits inside the right-click menu's. -->
        <PopoverAnchor as-child>
          <div class="flex min-w-0 flex-1">
            <ProjectContextMenu v-if="current" :project="current.project" :live-agents="current.agents.length" @new-conversation="projects.newConversation">
              <PopoverTrigger as-child>
                <button
                  type="button"
                  class="flex h-10 min-w-0 flex-1 items-center gap-2.5 rounded-lg px-2 text-left transition-colors hover:bg-white/[0.06] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring data-[state=open]:bg-white/[0.06]"
                  :aria-label="`${current.project.name}, switch project`"
                >
                  <ProjectStatusLogo :project="current.project" :states="current.agents.map((agent) => agent.state)" :size="24" />
                  <span class="min-w-0 truncate text-[15px] font-semibold">{{ current.project.name }}</span>
                  <HostBadge v-if="current.project.host" :host="current.project.host" />
                  <ChevronsUpDown class="ml-auto h-3.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                </button>
              </PopoverTrigger>
            </ProjectContextMenu>
            <PopoverTrigger v-else as-child>
              <button type="button" class="flex h-10 min-w-0 flex-1 items-center gap-2.5 rounded-lg px-2 text-left text-[15px] font-semibold transition-colors hover:bg-white/[0.06] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring">
                <span class="min-w-0 truncate">Choose a project</span>
                <ChevronsUpDown class="ml-auto h-3.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
              </button>
            </PopoverTrigger>
          </div>
        </PopoverAnchor>
        <PopoverContent align="start" :side-offset="4" class="w-[min(22rem,calc(100vw-5rem))] p-1.5">
          <SearchField v-model="projects.query.value" label="Find a project" placeholder="Find a project" class="mb-1" @keydown.enter="pickFirst" />
          <div class="max-h-[min(60vh,32rem)] overflow-y-auto overflow-x-hidden [scrollbar-width:thin]">
            <ProjectRows
              :overviews="projects.overviews.value"
              :active-id="projects.currentId.value"
              :now="projects.now.value"
              @select="pick"
              @new-conversation="(id) => { pickerOpen = false; projects.newConversation(id); }"
            />
            <p v-if="!projects.overviews.value.length" class="px-2.5 py-2 text-[14px] text-muted-foreground">No projects match</p>
          </div>
          <div class="mt-1 space-y-px border-t border-white/[0.06] pt-1">
            <NewProjectDialog @created="created">
              <template #trigger>
                <button type="button" :class="MENU_ROW"><Plus class="h-4 w-4 text-muted-foreground" />New project…</button>
              </template>
            </NewProjectDialog>
            <button type="button" :class="MENU_ROW" @click="pickerOpen = false; router.push({ name: 'projects' })"><LayoutGrid class="h-4 w-4 text-muted-foreground" />All projects</button>
          </div>
        </PopoverContent>
      </Popover>
      <ProjectMenu v-if="current" :project="current.project" :live-agents="current.agents.length" trigger-class="h-8 w-8" />
    </div>

    <nav aria-label="Project pages" class="flex shrink-0 flex-wrap gap-1 px-2 pb-1 pt-1">
      <button
        v-for="link in projectPages(sidebar)"
        :key="link.page"
        type="button"
        class="flex h-7 items-center gap-1.5 rounded-md px-2 text-[12.5px] transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
        :class="sidebar.page.value === link.page ? 'bg-primary/10 text-foreground' : 'bg-white/[0.035] text-muted-foreground hover:bg-white/[0.07] hover:text-foreground'"
        :aria-current="sidebar.page.value === link.page ? 'page' : undefined"
        @click="sidebar.navigate(link.page)"
      >
        <component :is="link.icon" class="h-3.5 w-3.5" aria-hidden="true" />
        <span>{{ link.label }}</span>
        <span v-if="link.count" class="tabular-nums opacity-70">{{ link.count }}</span>
      </button>
    </nav>

    <SidebarList :placement="placement" title="Threads" :bots="false" class="min-h-0 flex-1" />
  </div>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { useRouter } from 'vue-router';
import { ChevronsUpDown, LayoutGrid, Plus } from 'lucide-vue-next';
import { useWorkbench } from '../../Composables/useWorkbench';
import HostBadge from '../HostBadge.vue';
import NewProjectDialog from '../NewProjectDialog.vue';
import ProjectContextMenu from '../ProjectContextMenu.vue';
import ProjectMenu from '../ProjectMenu.vue';
import ProjectStatusLogo from '../ProjectStatusLogo.vue';
import SearchField from '../SearchField.vue';
import { Popover, PopoverAnchor, PopoverContent, PopoverTrigger } from '../ui/popover';
import ProjectRows from './ProjectRows.vue';
import { useSidebar } from './sidebarContext';
import SidebarList from './SidebarList.vue';
import { projectPages } from './sidebarPages';
import { useSidebarProjects } from './useSidebarProjects';

withDefaults(defineProps<{ placement?: 'docked' | 'drawer' | undefined }>(), { placement: 'docked' });
const MENU_ROW = 'flex h-9 w-full items-center gap-2.5 rounded-md px-2 text-left text-[14px] transition-colors hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring';
const router = useRouter();
const sidebar = useSidebar();
const { refresh } = useWorkbench();
const projects = useSidebarProjects();
const pickerOpen = ref(false);
watch(pickerOpen, (open) => { if (!open) projects.query.value = ''; });

const current = computed(() => projects.all.value.find((overview) => overview.project.id === sidebar.projectId.value) ?? null);

function pick(projectId: string): void {
  pickerOpen.value = false;
  projects.open(projectId);
}
function pickFirst(): void {
  const first = projects.overviews.value[0];
  if (first) pick(first.project.id);
}
async function created(projectId: string): Promise<void> {
  pickerOpen.value = false;
  await refresh();
  projects.open(projectId);
}
</script>
