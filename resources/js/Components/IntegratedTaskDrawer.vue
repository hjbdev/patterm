<template>
  <section
    ref="root"
    tabindex="-1"
    role="dialog"
    :aria-label="`Background task: ${currentTarget.label}`"
    class="absolute inset-0 z-30 flex min-h-0 flex-col bg-background outline-none"
    data-component="integrated-task-drawer"
    @keydown.esc.stop.prevent="handleEscape"
  >
    <header class="shrink-0 border-b border-border/60">
      <div class="mx-auto flex h-11 w-full max-w-[var(--patterm-conversation-max-width,50rem)] min-w-0 items-center gap-2 px-4">
        <Button
          variant="ghost"
          size="sm"
          class="-ml-2 h-7 shrink-0 gap-1 px-2 text-xs text-muted-foreground"
          :aria-label="drillStack.length ? 'Back to previous task' : 'Back to conversation'"
          @click="handleBack"
        >
          <ArrowLeft class="h-3.5 w-3.5" aria-hidden="true" />
          {{ drillStack.length ? 'Back' : 'Conversation' }}
        </Button>
        <template v-if="drillStack.length">
          <span class="text-muted-foreground/60" aria-hidden="true">/</span>
          <button
            type="button"
            class="max-w-[10rem] truncate text-xs text-muted-foreground hover:text-foreground outline-none focus-visible:underline"
            @click="drillToRoot"
          >{{ task.label }}</button>
          <template v-for="(entry, index) in drillStack.slice(0, -1)" :key="entry.id">
            <span class="text-muted-foreground/60" aria-hidden="true">/</span>
            <button
              type="button"
              class="max-w-[10rem] truncate text-xs text-muted-foreground hover:text-foreground outline-none focus-visible:underline"
              @click="drillTo(index + 1)"
            >{{ entry.label }}</button>
          </template>
        </template>
        <span class="text-muted-foreground/60" aria-hidden="true">/</span>
        <Loader2 v-if="active" class="h-3.5 w-3.5 shrink-0 animate-spin text-primary motion-reduce:animate-none" aria-hidden="true" />
        <X v-else-if="currentTarget.status === 'failed'" class="h-3.5 w-3.5 shrink-0 text-destructive" aria-hidden="true" />
        <Check v-else-if="currentTarget.status === 'completed'" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
        <Circle v-else class="h-2.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
        <h2 class="min-w-0 truncate text-sm font-[440]">{{ currentTarget.label }}</h2>
        <span v-if="currentTarget.kind" class="shrink-0 text-xs text-muted-foreground">{{ currentTarget.kind }}</span>
        <span class="sr-only">{{ currentTarget.status }}</span>
        <Button v-if="!drillStack.length && task.stoppable" size="sm" variant="ghost" class="ml-auto h-7 shrink-0 px-2 text-xs" :title="task.stopsAll ? 'Stops every background command' : undefined" :disabled="!canStop || stopping" @click="emit('stop')">{{ task.stopsAll ? 'Stop all' : 'Stop' }}</Button>
      </div>
    </header>
    <div class="relative flex min-h-0 flex-1 flex-col">
      <LoadingBar :active="loading" label="Loading task output" />
      <IntegratedWorkflowView v-if="format === 'workflow' && workflow" :workflow="workflow" @open-agent="drillInto" />
      <IntegratedBoardView v-else-if="format === 'board' && board" :board="board" @open-member="drillInto" />
      <ConversationTranscript v-else-if="format === 'transcript'" :messages="messages" :has-older="Boolean(olderCursor)" :loading-older="loadingOlder" :history-error="olderError" :process-id="`${processId}:task:${currentTaskId}`" :live="active" auto-load-older class="min-h-0 flex-1" @load-older="loadOlder" />
      <div v-else-if="format === 'text'" ref="textViewport" class="min-h-0 flex-1 overflow-auto overscroll-contain">
        <div class="mx-auto w-full max-w-[var(--patterm-conversation-max-width,50rem)] px-4 py-4">
          <p v-if="truncated" class="mb-2 text-xs text-muted-foreground">Showing the end of the output.</p>
          <pre class="whitespace-pre-wrap break-words font-mono text-xs leading-5 text-foreground">{{ text || 'No output yet.' }}</pre>
        </div>
      </div>
      <p v-else-if="format === 'missing'" role="status" class="mx-auto w-full max-w-[var(--patterm-conversation-max-width,50rem)] px-4 py-6 text-sm text-muted-foreground">
        {{ active ? 'Waiting for the task to write output…' : 'No output was kept for this task.' }}
      </p>
      <p v-if="error" role="alert" class="mx-auto w-full max-w-[var(--patterm-conversation-max-width,50rem)] shrink-0 break-words px-4 pb-3 text-sm text-destructive">{{ error }}</p>
    </div>
  </section>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue';
import { ArrowLeft, Check, Circle, Loader2, X } from 'lucide-vue-next';
import { Button } from './ui/button';
import ConversationTranscript from './ConversationTranscript.vue';
import IntegratedBoardView from './IntegratedBoardView.vue';
import IntegratedWorkflowView from './IntegratedWorkflowView.vue';
import LoadingBar from './LoadingBar.vue';
import {
  mergeTranscriptWindows,
  normaliseMessages,
  stripAnsi,
  taskIsActive,
  type IntegratedBoardOutput,
  type IntegratedTask,
  type IntegratedWorkflowOutput,
  type TranscriptMessage
} from '../lib/integratedConversation';

// A running task's output file grows between reads; the service skips
// unchanged files, so a short interval stays cheap.
const POLL_MS = 2_000;

interface DrillTarget {
  id: string;
  label: string;
  kind?: string;
  status?: IntegratedTask['status'];
  terminal?: boolean;
}

const props = defineProps<{ processId: string; task: IntegratedTask; projectPath?: string | null; canStop: boolean; stopping: boolean }>();
const emit = defineEmits<{ close: []; stop: [] }>();

const root = ref<HTMLElement>();
const textViewport = ref<HTMLElement>();
const drillStack = ref<DrillTarget[]>([]);
const active = computed(() => {
  const leaf = drillStack.value.at(-1);
  if (!leaf) return taskIsActive(props.task);
  return !leaf.terminal && taskIsActive(props.task);
});
const currentTarget = computed(() => {
  const leaf = drillStack.value.at(-1);
  if (!leaf) return props.task;
  const leafStatus = leaf.status ?? 'completed';
  const status = !active.value && leafStatus === 'running' ? props.task.status : leafStatus;
  return {
    id: leaf.id,
    label: leaf.label,
    ...(leaf.kind ? { kind: leaf.kind } : {}),
    status,
    stoppable: false
  } satisfies IntegratedTask;
});
const currentTaskId = computed(() => currentTarget.value.id);
const format = ref<'transcript' | 'text' | 'workflow' | 'board' | 'missing' | null>(null);
// Replaced on each read, never mutated, so no deep proxying of rows.
const messages = shallowRef<TranscriptMessage[]>([]);
const workflow = shallowRef<IntegratedWorkflowOutput | null>(null);
const board = shallowRef<IntegratedBoardOutput | null>(null);
const text = ref('');
const truncated = ref(false);
// The page before the oldest loaded message. Set by the first read only:
// later reads keep every row already shown, so the newest page moving on
// never leaves a gap.
const olderCursor = ref<string | null>(null);
const loadingOlder = ref(false);
const olderError = ref('');
const loading = ref(false);
const error = ref('');
let version: string | null = null;
let timer: ReturnType<typeof setTimeout> | null = null;
let generation = 0;

function drillInto(target: DrillTarget): void {
  if (!target.id || target.id === currentTaskId.value) return;
  drillStack.value = [...drillStack.value, target];
}

function drillToRoot(): void {
  drillStack.value = [];
}

function drillTo(length: number): void {
  drillStack.value = drillStack.value.slice(0, length);
}

function handleBack(): void {
  if (drillStack.value.length) drillStack.value = drillStack.value.slice(0, -1);
  else emit('close');
}

function handleEscape(): void {
  handleBack();
}

async function read(): Promise<void> {
  const current = generation;
  loading.value = format.value === null;
  try {
    const result = await window.patterm.call('integrated_task_output', { process_id: props.processId, task_id: currentTaskId.value, since: version }) as Record<string, unknown>;
    if (current !== generation || result.format === 'unchanged') return;
    version = typeof result.version === 'string' ? result.version : null;
    truncated.value = result.truncated === true;
    error.value = '';
    const page = pageMessages(result);
    if (page) {
      if (format.value !== 'transcript') olderCursor.value = typeof result.cursor === 'string' ? result.cursor : null;
      messages.value = mergeTranscriptWindows(messages.value, page);
      format.value = 'transcript';
    } else if (result.format === 'workflow' && result.workflow && typeof result.workflow === 'object') {
      workflow.value = result.workflow as IntegratedWorkflowOutput;
      format.value = 'workflow';
    } else if (result.format === 'board' && result.board && typeof result.board === 'object') {
      board.value = result.board as IntegratedBoardOutput;
      format.value = 'board';
    } else if (result.format === 'text') {
      const viewport = textViewport.value;
      const following = !viewport || viewport.scrollHeight - viewport.scrollTop - viewport.clientHeight < 24;
      text.value = stripAnsi(String(result.text ?? ''));
      format.value = 'text';
      if (following) {
        await nextTick();
        textViewport.value?.scrollTo({ top: textViewport.value.scrollHeight });
      }
    } else {
      format.value = 'missing';
    }
  } catch (cause) {
    if (current === generation) error.value = cause instanceof Error ? cause.message : String(cause);
  } finally {
    if (current === generation) loading.value = false;
  }
}

async function loadOlder(): Promise<void> {
  const cursor = olderCursor.value;
  if (!cursor || loadingOlder.value) return;
  const current = generation;
  loadingOlder.value = true;
  olderError.value = '';
  try {
    const result = await window.patterm.call('integrated_task_output', { process_id: props.processId, task_id: currentTaskId.value, cursor }) as Record<string, unknown>;
    if (current !== generation) return;
    const page = pageMessages(result) ?? [];
    messages.value = mergeTranscriptWindows(page, messages.value);
    olderCursor.value = typeof result.cursor === 'string' ? result.cursor : null;
  } catch (cause) {
    if (current === generation) olderError.value = cause instanceof Error ? cause.message : String(cause);
  } finally {
    if (current === generation) loadingOlder.value = false;
  }
}

// All providers project subagent task output into canonical messages.
function pageMessages(result: Record<string, unknown>): TranscriptMessage[] | null {
  if (result.format === 'messages' && Array.isArray(result.messages)) return normaliseMessages(result.messages);
  return null;
}

function schedule(): void {
  if (timer) clearTimeout(timer);
  timer = null;
  if (!active.value) return;
  timer = setTimeout(() => void read().finally(schedule), POLL_MS);
}

function reset(): void {
  generation++;
  version = null;
  format.value = null;
  messages.value = [];
  workflow.value = null;
  board.value = null;
  olderCursor.value = null;
  loadingOlder.value = false;
  olderError.value = '';
  text.value = '';
  error.value = '';
  void read().finally(schedule);
}

watch(() => props.task.id, () => {
  drillStack.value = [];
});
watch(currentTaskId, (id, oldId) => {
  if (id !== oldId) reset();
});
// Refresh immediately when active transitions in either direction (settling or waking).
watch(active, (running, wasRunning) => {
  if (wasRunning !== running) void read();
  schedule();
});

onMounted(() => {
  reset();
  void nextTick(() => (root.value?.querySelector<HTMLElement>('header button') ?? root.value)?.focus());
});
onBeforeUnmount(() => {
  generation++;
  if (timer) clearTimeout(timer);
});
</script>
