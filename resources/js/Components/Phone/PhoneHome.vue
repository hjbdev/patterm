<template>
  <!-- A phone's home screen: the project's agents, as in the sidebar, with
       Library, Terminals, and a new conversation at the foot, within thumb reach. -->
  <div data-phone-list class="flex h-full min-h-0 flex-col">
    <SidebarList placement="phone" class="min-h-0 flex-1">
      <template #footer>
        <div class="flex shrink-0 items-center gap-1 border-t border-white/5 px-2 pb-[calc(0.5rem+env(safe-area-inset-bottom))] pt-2">
          <RouterLink
            :to="{ name: 'library', params: { projectId: sidebar.projectId.value } }"
            class="relative flex h-11 items-center gap-2 rounded-lg px-3 text-sm text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
          >
            <Library class="h-4 w-4" />Library
            <span v-if="updateAvailable" class="absolute right-1.5 top-2.5 h-1.5 w-1.5 rounded-full bg-primary" aria-label="An update is available" />
          </RouterLink>
          <button
            type="button"
            class="relative flex h-11 items-center gap-2 rounded-lg px-3 text-sm text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
            @click="terminalsOpen = true"
          >
            <TerminalSquare class="h-4 w-4" />
            <span>Terminals</span>
            <span v-if="sidebar.processes.value.length" class="tabular-nums text-xs text-muted-foreground">{{ sidebar.processes.value.length }}</span>
          </button>
          <span class="flex-1" />
          <Button
            size="icon"
            :class="cn('h-11 w-11 rounded-full bg-primary text-primary-foreground hover:bg-primary/90 hover:text-primary-foreground [&_svg]:h-5 [&_svg]:w-5', launchPointed && 'launch-pulse')"
            title="New conversation"
            aria-label="New conversation"
            @click="openNewConversation"
          >
            <Plus class="h-5 w-5" />
          </Button>
        </div>
      </template>
    </SidebarList>

    <Sheet v-model:open="terminalsOpen">
      <SheetContent side="bottom" hide-close class="flex max-h-[80dvh] flex-col gap-0 p-0 pb-[env(safe-area-inset-bottom)]">
        <SheetHeader class="flex flex-row items-center justify-between border-b border-border/50 px-4 py-3 text-left">
          <SheetTitle class="text-base">Terminals</SheetTitle>
          <div class="flex shrink-0 items-center gap-1.5">
            <Button size="sm" variant="outline" class="h-8 gap-1.5 text-xs" :disabled="spawning" @click="spawnTerminal">
              <Plus class="h-3.5 w-3.5" />New terminal
            </Button>
            <SheetClose as-child>
              <Button variant="ghost" size="icon" class="h-8 w-8 shrink-0 text-muted-foreground" aria-label="Close terminals">
                <X class="h-4 w-4" />
              </Button>
            </SheetClose>
          </div>
        </SheetHeader>
        <div class="min-h-0 flex-1 overflow-y-auto p-2">
          <p v-if="!sidebar.processes.value.length" class="px-3 py-6 text-center text-sm text-muted-foreground">No terminals running.</p>
          <button
            v-for="process in sidebar.processes.value"
            :key="process.id"
            type="button"
            class="flex min-h-12 w-full items-center gap-3 rounded-lg px-3 py-2 text-left text-[15px] transition-colors hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
            @click="openProcess(process)"
          >
            <RowStatus :activity="processActivity(process)" />
            <span class="min-w-0 flex-1 truncate">{{ serverLabel(process.name, processPort(process)) }}</span>
            <span v-if="processPort(process)" class="shrink-0 font-mono text-xs text-muted-foreground">:{{ processPort(process) }}</span>
            <HostBadge v-if="process.host" :host="process.host" />
          </button>
        </div>
      </SheetContent>
    </Sheet>
  </div>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue';
import { RouterLink, useRouter } from 'vue-router';
import { toast } from 'vue-sonner';
import { Library, Plus, TerminalSquare, X } from 'lucide-vue-next';
import { Button } from '../ui/button';
import { Sheet, SheetClose, SheetContent, SheetHeader, SheetTitle } from '../ui/sheet';
import HostBadge from '../HostBadge.vue';
import RowStatus from '../RowStatus.vue';
import SidebarList from '../Sidebar/SidebarList.vue';
import { useSidebar } from '../Sidebar/sidebarContext';
import { useWorkbench } from '../../Composables/useWorkbench';
import { launchPointed } from '../../lib/launchPointer';
import { processActivity } from '../../lib/rowActivity';
import { processPort, serverLabel } from '../../lib/servers';
import { useUpdates } from '../../lib/updates';
import { cn } from '../../lib/utils';
import type { ProcessRecord } from '../../types';

const router = useRouter();
const sidebar = useSidebar();
const { projects, refresh } = useWorkbench();
const updates = useUpdates();
// Settings waits in the Library, so an update marks it there.
const updateAvailable = computed(() => updates.value?.status === 'available');
const terminalsOpen = ref(false);
const spawning = ref(false);

function openNewConversation(): void {
  if (sidebar.projectId.value) void router.push({ name: 'newConversation', params: { projectId: sidebar.projectId.value } });
}

function ownerProjectId(processId: string): string | null {
  if (sidebar.allAgents.value) {
    const owner = projects.value.find((item) => item.processes.some((candidate) => candidate.id === processId));
    if (owner) return owner.project.id;
  }
  return sidebar.projectId.value || null;
}

function openProcess(process: ProcessRecord): void {
  terminalsOpen.value = false;
  const projectId = ownerProjectId(process.id);
  if (projectId) void router.push({ name: 'process', params: { projectId, processId: process.id } });
}

async function spawnTerminal(): Promise<void> {
  const projectId = sidebar.projectId.value;
  if (!projectId || spawning.value) return;
  spawning.value = true;
  try {
    const result = await window.patterm.call('process_create', { project_id: projectId }) as { process_id?: string } | null;
    await refresh();
    terminalsOpen.value = false;
    if (result?.process_id) void router.push({ name: 'process', params: { projectId, processId: result.process_id } });
  } catch (caught) {
    toast.error(caught instanceof Error ? caught.message : 'Could not open terminal');
  } finally {
    spawning.value = false;
  }
}
</script>
