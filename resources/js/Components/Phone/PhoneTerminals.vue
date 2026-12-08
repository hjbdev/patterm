<template>
  <!-- The Library's Terminals row on a phone, and the sheet it opens: the
       project's terminals, and a new one. -->
  <button type="button" :class="rowClass" @click="open = true">
    <TerminalSquare :class="iconClass" />
    <span class="min-w-0 flex-1 truncate">Terminals</span>
    <span v-if="sidebar.processes.value.length" :class="countClass">{{ sidebar.processes.value.length }}</span>
  </button>

  <Sheet v-model:open="open">
    <SheetContent side="bottom" hide-close class="flex max-h-[80dvh] flex-col gap-0 p-0 pb-[env(safe-area-inset-bottom)]">
      <SheetHeader class="flex flex-row items-center justify-between border-b border-border/50 px-4 py-3 text-left">
        <SheetTitle class="text-base">Terminals</SheetTitle>
        <SheetDescription class="sr-only">The project's terminals.</SheetDescription>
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
</template>

<script setup lang="ts">
import { processesApi } from '../../api/client';
import { ref } from 'vue';
import { useRouter } from 'vue-router';
import { toast } from 'vue-sonner';
import { Plus, TerminalSquare, X } from 'lucide-vue-next';
import { Button } from '../ui/button';
import { Sheet, SheetClose, SheetContent, SheetDescription, SheetHeader, SheetTitle } from '../ui/sheet';
import HostBadge from '../HostBadge.vue';
import RowStatus from '../RowStatus.vue';
import { useSidebar } from '../Sidebar/sidebarContext';
import { useWorkbench } from '../../Composables/useWorkbench';
import { processActivity } from '../../lib/rowActivity';
import { processPort, serverLabel } from '../../lib/servers';
import type { ProcessRecord } from '../../types';

defineProps<{ rowClass: string; iconClass: string; countClass: string }>();
const router = useRouter();
const sidebar = useSidebar();
const { projects, refresh } = useWorkbench();
const open = ref(false);
const spawning = ref(false);

function ownerProjectId(processId: string): string | null {
  if (sidebar.allAgents.value) {
    const owner = projects.value.find((item) => item.processes.some((candidate) => candidate.id === processId));
    if (owner) return owner.project.id;
  }
  return sidebar.projectId.value || null;
}

function openProcess(process: ProcessRecord): void {
  open.value = false;
  const projectId = ownerProjectId(process.id);
  if (projectId) void router.push({ name: 'process', params: { projectId, processId: process.id } });
}

async function spawnTerminal(): Promise<void> {
  const projectId = sidebar.projectId.value;
  if (!projectId || spawning.value) return;
  spawning.value = true;
  try {
    const { process_id: processId } = await processesApi.create({ project_id: projectId });
    await refresh();
    open.value = false;
    void router.push({ name: 'process', params: { projectId, processId } });
  } catch (caught) {
    toast.error(caught instanceof Error ? caught.message : 'Could not open terminal');
  } finally {
    spawning.value = false;
  }
}
</script>
