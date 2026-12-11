<template>
  <div class="-mx-3 space-y-1">
    <article
      v-for="run in runs"
      :key="run.id"
      role="button"
      tabindex="0"
      :aria-label="`${automationOf(run)?.name ?? 'Automation'}, ${automationOutcomeLabel(run.outcome, run)}: open output`"
      class="cursor-pointer rounded-lg px-3 pb-[9px] pt-3 outline-none transition-colors duration-150 hover:bg-white/[0.035] focus-visible:bg-white/[0.035] focus-visible:ring-1 focus-visible:ring-ring"
      @click="open(run, $event)"
      @keydown.enter.self="emit('open', run)"
      @keydown.space.self.prevent="emit('open', run)"
    >
      <header class="mb-1.5 flex items-center gap-2 text-xs text-muted-foreground">
        <Badge variant="outline" class="shrink-0 text-[10px]" :class="automationOutcomeTone(run.outcome, run)">
          {{ automationOutcomeLabel(run.outcome, run) }}
        </Badge>
        <span class="truncate font-medium text-foreground">{{ automationOf(run)?.name ?? 'Automation' }}</span>
        <span v-if="automationOf(run)?.action.type === 'code'" class="shrink-0 rounded bg-white/[0.05] px-1.5 py-0.5 text-[10px]">Script</span>
        <span v-if="run.duration_ms !== null" class="shrink-0 tabular-nums">{{ formatDurationMs(run.duration_ms) }}</span>
        <span v-if="run.state_changed" class="shrink-0 rounded bg-white/[0.06] px-1.5 py-0.5 text-[10px] text-foreground/80">State</span>
        <span class="ml-auto shrink-0 tabular-nums">{{ formatRunWhen(automationRunTime(run), now) }}</span>
      </header>
      <div v-if="previewText(run)" class="max-h-24 overflow-hidden [&_.markdown]:text-[13px] [&_.markdown]:text-muted-foreground">
        <Markdown :source="previewText(run)">
          <template #mention="{ part }"><MentionPart :part="part" /></template>
        </Markdown>
      </div>
      <p v-else class="text-xs text-muted-foreground/70">
        {{ run.status === 'running' ? 'Running now.' : run.outcome === 'quiet' ? 'Quiet check — no prompt returned.' : 'No output.' }}
      </p>
    </article>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue';
import Markdown from '../Markdown.vue';
import MentionPart from '../MentionPart.vue';
import { Badge } from '../ui/badge';
import {
  automationOutcomeLabel,
  automationOutcomeTone,
  automationRunTime,
  formatDurationMs,
  formatRunWhen,
  type AutomationRecord,
  type AutomationRunRecord
} from '../../lib/automations';

const props = defineProps<{
  runs: AutomationRunRecord[];
  automations: AutomationRecord[];
  now: number;
}>();
const emit = defineEmits<{ open: [run: AutomationRunRecord] }>();

const byId = computed(() => new Map(props.automations.map((a) => [a.id, a])));

function automationOf(run: AutomationRunRecord): AutomationRecord | undefined {
  return byId.value.get(run.automation_id);
}

function previewText(run: AutomationRunRecord): string {
  return run.report ?? run.output ?? run.excerpt ?? '';
}

function open(run: AutomationRunRecord, event: MouseEvent): void {
  if ((event.target as HTMLElement | null)?.closest('a,button')) return;
  emit('open', run);
}
</script>
