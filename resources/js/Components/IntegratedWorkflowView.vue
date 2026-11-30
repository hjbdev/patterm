<template>
  <div class="min-h-0 flex-1 overflow-auto overscroll-contain" data-component="integrated-workflow-view">
    <div class="mx-auto w-full max-w-[var(--patterm-conversation-max-width,50rem)] space-y-4 px-4 py-4 text-xs">
      <section class="rounded-lg border border-border/60 bg-muted/20 p-3 space-y-2">
        <div class="flex flex-wrap items-center gap-2">
          <IntegratedTaskStatusIcon :status="drawerStatus(workflow.status)" />
          <h3 class="text-sm font-[460] text-foreground">{{ workflow.title || 'Workflow' }}</h3>
          <Badge variant="outline" class="h-5 px-1.5 text-[11px] font-normal capitalize">{{ workflow.status }}</Badge>
          <div class="ml-auto flex flex-wrap items-center gap-2 text-muted-foreground">
            <span v-if="workflow.agents.length">{{ doneAgents }}/{{ workflow.agents.length }} agents</span>
            <span v-if="workflow.durationMs !== undefined">{{ formatDuration(workflow.durationMs) }}</span>
            <span v-if="workflow.totalTokens !== undefined">{{ formatNumber(workflow.totalTokens) }} tok</span>
            <span v-if="workflow.totalToolCalls !== undefined">{{ workflow.totalToolCalls }} tool calls</span>
          </div>
        </div>
        <p v-if="workflow.summary" class="text-muted-foreground">{{ workflow.summary }}</p>
      </section>

      <section v-for="group in phaseGroups" :key="group.key" class="overflow-hidden rounded-lg border border-border/60 bg-background/60">
        <header class="flex items-center gap-2 border-b border-border/50 bg-muted/20 px-3 py-2">
          <IntegratedTaskStatusIcon :status="phaseIconStatus(group.status)" />
          <span class="font-[460] text-foreground">{{ group.title }}</span>
          <span v-if="group.agents.length" class="ml-auto text-muted-foreground">
            {{ group.agents.filter((a) => a.state === 'completed').length }}/{{ group.agents.length }} done
          </span>
        </header>
        <div v-if="group.agents.length" class="divide-y divide-border/50">
          <component
            :is="agent.inspectable && agent.taskId ? 'button' : 'div'"
            v-for="agent in group.agents"
            :key="agent.id"
            :type="agent.inspectable && agent.taskId ? 'button' : undefined"
            class="flex w-full min-w-0 items-start gap-2.5 px-3 py-2.5 text-left outline-none"
            :class="agent.inspectable && agent.taskId ? 'hover:bg-muted/35 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50 cursor-pointer' : ''"
            @click="agent.inspectable && agent.taskId && emit('openAgent', {
              id: agent.taskId,
              label: agent.label,
              kind: 'Agent',
              status: agentTaskStatus(agent.state),
              terminal: agent.state === 'completed' || agent.state === 'failed'
            })"
          >
            <IntegratedTaskStatusIcon :status="agentTaskStatus(agent.state)" class="mt-0.5" />
            <div class="min-w-0 flex-1 space-y-1">
              <div class="flex flex-wrap items-center gap-1.5">
                <span class="font-[440] text-foreground">{{ agent.label }}</span>
                <Badge v-if="agent.model" variant="secondary" class="h-4 px-1.5 text-[10px] font-normal">{{ agent.model }}</Badge>
                <span class="ml-auto flex items-center gap-2 text-[11px] text-muted-foreground">
                  <span v-if="agent.durationMs !== undefined">{{ formatDuration(agent.durationMs) }}</span>
                  <span v-if="agent.tokens !== undefined">{{ formatNumber(agent.tokens) }} tok</span>
                  <span v-if="agent.toolCalls !== undefined">{{ agent.toolCalls }} tools</span>
                </span>
              </div>
              <p v-if="agent.prompt" class="line-clamp-2 text-muted-foreground">{{ agent.prompt }}</p>
              <p v-if="agent.result" class="line-clamp-3 whitespace-pre-wrap break-words text-foreground/90">{{ agent.result }}</p>
            </div>
            <ChevronRight v-if="agent.inspectable && agent.taskId" class="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          </component>
        </div>
        <p v-else class="px-3 py-2 text-muted-foreground">No agents recorded in this phase.</p>
      </section>

      <section v-if="workflow.logs?.length" class="overflow-hidden rounded-lg border border-border/60 bg-background/60">
        <header class="border-b border-border/50 bg-muted/20 px-3 py-2 font-[460] text-foreground">Logs</header>
        <pre class="max-h-56 overflow-auto px-3 py-2 font-mono text-[11px] leading-5 text-muted-foreground whitespace-pre-wrap break-words">{{ workflow.logs.join('\n') }}</pre>
      </section>

      <section v-if="workflow.result" class="overflow-hidden rounded-lg border border-border/60 bg-background/60">
        <header class="flex items-center border-b border-border/50 bg-muted/20 px-3 py-2">
          <span class="font-[460] text-foreground">Output</span>
          <Button variant="ghost" size="sm" class="ml-auto h-6 gap-1 px-2 text-[11px]" @click="copyResult">
            <Check v-if="copied" class="h-3 w-3" aria-hidden="true" />
            <Copy v-else class="h-3 w-3" aria-hidden="true" />
            {{ copied ? 'Copied' : 'Copy' }}
          </Button>
        </header>
        <div class="px-3 py-2.5">
          <Markdown :source="workflow.result" />
        </div>
      </section>

      <p v-if="!phaseGroups.length && !workflow.logs?.length && !workflow.result" class="py-4 text-center text-muted-foreground">
        {{ workflow.status === 'running' ? 'Waiting for workflow phases…' : 'No workflow details captured.' }}
      </p>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from 'vue';
import { Check, ChevronRight, Copy } from 'lucide-vue-next';
import { Badge } from './ui/badge';
import { Button } from './ui/button';
import IntegratedTaskStatusIcon from './IntegratedTaskStatusIcon.vue';
import Markdown from './Markdown.vue';
import type { IntegratedTask, IntegratedWorkflowAgent, IntegratedWorkflowOutput, IntegratedWorkflowPhase } from '../lib/integratedConversation';

export interface WorkflowDrillTarget {
  id: string;
  label: string;
  kind?: string;
  status?: IntegratedTask['status'];
  terminal?: boolean;
}

const props = defineProps<{ workflow: IntegratedWorkflowOutput }>();
const emit = defineEmits<{ openAgent: [target: WorkflowDrillTarget] }>();

const copied = ref(false);
let copyTimer: ReturnType<typeof setTimeout> | undefined;
onBeforeUnmount(() => { clearTimeout(copyTimer); });

const doneAgents = computed(() => props.workflow.agents.filter((a) => a.state === 'completed' || a.state === 'failed').length);

const phaseGroups = computed(() => {
  const groups = props.workflow.phases.map((phase) => ({
    key: `phase-${phase.index}`,
    title: `Phase ${phase.index} · ${phase.title}`,
    status: phase.status ?? 'pending',
    agents: props.workflow.agents.filter((agent) => agent.phaseIndex === phase.index)
  }));
  const phaseIndices = new Set(props.workflow.phases.map((phase) => phase.index));
  const unphased = props.workflow.agents.filter((agent) => agent.phaseIndex === undefined || !phaseIndices.has(agent.phaseIndex));
  if (unphased.length) {
    groups.push({
      key: 'phase-unphased',
      title: groups.length ? 'Other agents' : 'Agents',
      status: unphased.some((a) => a.state === 'failed') ? 'failed'
        : unphased.some((a) => a.state === 'running') ? 'running'
          : unphased.every((a) => a.state === 'completed') ? 'completed' : 'pending',
      agents: unphased
    });
  }
  return groups;
});

function drawerStatus(status: IntegratedWorkflowOutput['status']): IntegratedTask['status'] {
  return status;
}

function phaseIconStatus(status: IntegratedWorkflowPhase['status'] | undefined): IntegratedTask['status'] {
  return status ?? 'pending';
}

function agentTaskStatus(state: IntegratedWorkflowAgent['state']): IntegratedTask['status'] {
  if (state === 'running') return 'running';
  if (state === 'completed') return 'completed';
  if (state === 'failed') return 'failed';
  return 'pending';
}

function formatDuration(ms: number): string {
  if (ms < 1_000) return `${Math.round(ms)}ms`;
  const seconds = ms / 1_000;
  return seconds < 60 ? `${seconds.toFixed(1)}s` : `${Math.floor(seconds / 60)}m ${Math.round(seconds % 60)}s`;
}

function formatNumber(value: number): string {
  return value.toLocaleString();
}

function copyResult(): void {
  const value = props.workflow.result;
  if (!value || typeof navigator === 'undefined' || !navigator.clipboard) return;
  void navigator.clipboard.writeText(value).then(() => {
    copied.value = true;
    clearTimeout(copyTimer);
    copyTimer = setTimeout(() => { copied.value = false; }, 1_200);
  }).catch(() => {});
}
</script>
