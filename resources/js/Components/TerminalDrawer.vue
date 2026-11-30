<template>
  <section
    aria-label="Terminals"
    class="relative flex shrink-0 flex-col border-t border-white/[0.08] bg-background"
    :style="{ height: `${shownHeight}px` }"
  >
    <div
      role="separator"
      tabindex="0"
      aria-label="Resize terminals drawer"
      aria-orientation="horizontal"
      :aria-valuenow="shownHeight"
      :aria-valuemin="160"
      :aria-valuemax="640"
      class="group/resize absolute inset-x-0 -top-1 z-10 flex h-2 cursor-row-resize items-center justify-center outline-none"
      @pointerdown="startResize"
      @pointermove="resize"
      @pointerup="endResize"
      @pointercancel="endResize"
      @dblclick="resetDrawerHeight()"
      @keydown.up.prevent="nudge(20)"
      @keydown.down.prevent="nudge(-20)"
    >
      <span class="h-px w-full bg-transparent transition-colors group-hover/resize:bg-white/20 group-focus-visible/resize:bg-primary/60" :class="drag && 'bg-white/30'" aria-hidden="true" />
    </div>

    <header class="flex h-9 shrink-0 items-center gap-1 border-b border-white/[0.06] px-2">
      <div class="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto [scrollbar-width:none]">
        <ContextMenu v-for="process in processes" :key="process.id">
          <ContextMenuTrigger as-child>
            <div
              class="group/tab relative flex h-7 max-w-56 shrink-0 items-center rounded-tab transition-colors"
              :class="activeProcess?.id === process.id ? 'bg-primary/10 text-foreground' : 'text-muted-foreground hover:bg-muted/50 hover:text-foreground'"
            >
              <button
                type="button"
                class="flex h-full min-w-0 items-center gap-1.5 pl-2 pr-6 text-left text-[12.5px] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                :aria-current="activeProcess?.id === process.id ? 'page' : undefined"
                @click="selectDrawerProcess(process.id)"
              >
                <RowStatus :activity="processActivity(process)" class="shrink-0" />
                <span class="truncate">{{ processDisplayName(process) }}</span>
                <span v-if="portOf(process)" class="shrink-0 font-mono text-[11px] text-muted-foreground">:{{ portOf(process) }}</span>
                <span v-if="ownerOf(process)" class="shrink-0 truncate text-[11px] text-muted-foreground">· {{ ownerOf(process) }}</span>
                <HostBadge v-if="process.host" :host="process.host" />
              </button>
              <CloseRowButton
                :class="`absolute right-0.5 top-1 transition-opacity focus-visible:opacity-100 ${activeProcess?.id === process.id ? 'opacity-70' : 'opacity-0 group-hover/tab:opacity-100'}`"
                :label="process.name"
                @close="closeProcess(process)"
              />
            </div>
          </ContextMenuTrigger>
          <ContextMenuContent class="w-48">
            <ContextMenuItem @select="openRename({ process })"><Pencil class="h-4 w-4" /><span>Rename</span></ContextMenuItem>
            <ContextMenuItem @select="openFullPage(process)"><Maximize2 class="h-4 w-4" /><span>Open full page</span></ContextMenuItem>
            <ContextMenuItem @select="copyId(process.id)"><Copy class="h-4 w-4" /><span>Copy process ID</span></ContextMenuItem>
            <ContextMenuSeparator />
            <ContextMenuItem class="text-destructive focus:text-destructive" @select="closeProcess(process)"><X class="h-4 w-4" /><span>Close</span></ContextMenuItem>
          </ContextMenuContent>
        </ContextMenu>

        <Button
          variant="ghost"
          size="icon"
          class="h-7 w-7 shrink-0 rounded-tab text-muted-foreground hover:bg-muted/50 hover:text-foreground"
          :disabled="!targetProjectId || spawning"
          title="New terminal"
          aria-label="New terminal"
          @click="spawn"
        >
          <Plus class="h-3.5 w-3.5" />
        </Button>
      </div>

      <div class="flex shrink-0 items-center gap-0.5">
        <Button
          v-if="activeProcess"
          variant="ghost"
          size="icon"
          class="h-7 w-7 rounded-tab text-muted-foreground hover:text-foreground"
          title="Open full page"
          aria-label="Open terminal full page"
          @click="openFullPage(activeProcess)"
        >
          <Maximize2 class="h-3.5 w-3.5" />
        </Button>
        <Button
          variant="ghost"
          size="icon"
          class="h-7 w-7 rounded-tab text-muted-foreground hover:text-foreground"
          title="Hide terminals (Ctrl+`)"
          aria-label="Hide terminals"
          @click="closeTerminalDrawer"
        >
          <ChevronDown class="h-4 w-4" />
        </Button>
      </div>
    </header>

    <div class="relative min-h-0 flex-1">
      <TerminalPane
        v-if="activeProcess"
        title="Terminal"
        :process-id="activeProcess.ptyProcessId"
        :capture-enabled="Boolean(targetProjectId)"
        @capture-selection="captureSelection"
      />
      <div v-else class="flex h-full flex-col items-center justify-center gap-2.5 p-4 text-center">
        <p class="text-[13px] text-muted-foreground">No terminals running in this view.</p>
        <Button v-if="targetProjectId" size="sm" variant="outline" class="h-8 gap-1.5 text-xs" :disabled="spawning" @click="spawn">
          <TerminalSquare class="h-3.5 w-3.5" />Open a terminal
        </Button>
      </div>
    </div>
  </section>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { useRouter } from 'vue-router';
import { toast } from 'vue-sonner';
import { ChevronDown, Copy, Maximize2, Pencil, Plus, TerminalSquare, X } from 'lucide-vue-next';
import CloseRowButton from './CloseRowButton.vue';
import HostBadge from './HostBadge.vue';
import RowStatus from './RowStatus.vue';
import TerminalPane from './TerminalPane.vue';
import { closeProcess, copyId, openRename } from './Sidebar/sidebarActions';
import { Button } from './ui/button';
import { ContextMenu, ContextMenuContent, ContextMenuItem, ContextMenuSeparator, ContextMenuTrigger } from './ui/context-menu';
import {
  clampDrawerHeight,
  closeTerminalDrawer,
  resetDrawerHeight,
  selectDrawerProcess,
  spawnDrawerShell,
  terminalDrawer
} from '../Composables/useTerminalDrawer';
import { useWorkbench } from '../Composables/useWorkbench';
import { agentLabel } from '../lib/agentTabs';
import type { LiveProcessRecord } from '../lib/processTabs';
import { contextCall, type Scratchpad } from '../lib/projectContext';
import { processActivity } from '../lib/rowActivity';
import { processPort, serverLabel } from '../lib/servers';
import type { ProcessRecord, SessionRecord } from '../types';

const props = defineProps<{
  processes: LiveProcessRecord[];
  sessions: SessionRecord[];
  activeProjectId: string | null;
  ownerProjectId: (processId: string) => string | null;
}>();

const router = useRouter();
const { refresh } = useWorkbench();
const spawning = ref(false);

const shownHeight = computed(() => clampDrawerHeight(terminalDrawer.heightPx));
const activeProcess = computed(() =>
  props.processes.find((process) => process.id === terminalDrawer.activeProcessId) ?? props.processes[0] ?? null
);
const targetProjectId = computed(() => {
  if (activeProcess.value) return props.ownerProjectId(activeProcess.value.id) ?? props.activeProjectId;
  return props.activeProjectId;
});

watch([() => props.processes, () => terminalDrawer.open], ([list, open]) => {
  if (!open) return;
  if (!list.length) {
    terminalDrawer.activeProcessId = null;
    return;
  }
  if (!list.some((process) => process.id === terminalDrawer.activeProcessId)) {
    terminalDrawer.activeProcessId = list[0]!.id;
  }
}, { immediate: true });

function portOf(process: ProcessRecord): string | null {
  return processPort(process);
}

function processDisplayName(process: ProcessRecord): string {
  return serverLabel(process.name, portOf(process));
}

function ownerOf(process: ProcessRecord): string | null {
  if (!process.parentProcessId) return null;
  const session = props.sessions.find((candidate) => candidate.processId === process.parentProcessId);
  return session ? agentLabel(session) : null;
}

async function spawn(): Promise<void> {
  const projectId = targetProjectId.value;
  if (!projectId || spawning.value) return;
  spawning.value = true;
  try {
    await spawnDrawerShell(projectId, refresh);
  } catch (caught) {
    toast.error(caught instanceof Error ? caught.message : 'Could not open terminal');
  } finally {
    spawning.value = false;
  }
}

function openFullPage(process: ProcessRecord): void {
  const projectId = props.ownerProjectId(process.id) ?? props.activeProjectId;
  if (!projectId) return;
  closeTerminalDrawer();
  void router.push({ name: 'process', params: { projectId, processId: process.id } });
}

async function captureSelection(text: string): Promise<void> {
  const projectId = targetProjectId.value;
  if (!projectId || !text) return;
  try {
    const note = await contextCall<Scratchpad>('scratchpad_create', projectId, { title: text.split('\n')[0]?.trim().slice(0, 120) || 'Terminal selection', body: text });
    await router.push({ name: 'scratchpads', params: { projectId, recordId: note.id } });
  } catch (caught) {
    toast.error(caught instanceof Error ? caught.message : String(caught));
  }
}

const drag = ref<{ y: number; height: number } | null>(null);
function startResize(event: PointerEvent): void {
  drag.value = { y: event.clientY, height: shownHeight.value };
  (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
  event.preventDefault();
}
function resize(event: PointerEvent): void {
  if (!drag.value) return;
  terminalDrawer.heightPx = clampDrawerHeight(drag.value.height + (drag.value.y - event.clientY));
}
function nudge(delta: number): void {
  terminalDrawer.heightPx = clampDrawerHeight(shownHeight.value + delta);
}
function endResize(): void {
  drag.value = null;
}
</script>
