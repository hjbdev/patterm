<template>
  <Dialog :open="Boolean(run)" @update:open="(open) => { if (!open) emit('close') }">
    <DialogScrollContent class="max-w-2xl grid-cols-[minmax(0,1fr)] gap-0 border-white/[0.06] bg-background p-0">
      <template v-if="run">
        <header class="px-5 pb-3 pr-12 pt-4">
          <DialogTitle class="text-sm font-semibold">{{ title }}</DialogTitle>
          <DialogDescription class="mt-0.5 flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
            <Badge variant="outline" class="text-[10px]" :class="automationOutcomeTone(run.outcome, run)">
              {{ automationOutcomeLabel(run.outcome, run) }}
            </Badge>
            <span>{{ formatRunWhen(automationRunTime(run), now) }}</span>
            <span v-if="run.duration_ms !== null" class="tabular-nums">{{ formatDurationMs(run.duration_ms) }}</span>
            <span v-if="run.state_changed" class="rounded bg-white/[0.06] px-1.5 py-0.5 text-[10px] text-foreground/80">State updated</span>
          </DialogDescription>
        </header>
        <div class="space-y-3 px-5 pb-5">
          <Markdown v-if="text" :source="text">
            <template #mention="{ part }"><MentionPart :part="part" /></template>
          </Markdown>
          <p v-else class="text-sm text-muted-foreground">
            {{ run.status === 'running' ? 'The run is still in progress.' : 'No output recorded for this run.' }}
          </p>
        </div>
        <footer v-if="run.live && run.process_id" class="flex items-center justify-end gap-3 border-t border-white/[0.06] px-5 py-3">
          <p class="min-w-0 flex-1 text-xs text-muted-foreground">The spawned agent is still running.</p>
          <Button variant="outline" size="sm" class="h-8 text-xs" @click="emit('openConversation', run)">Open conversation</Button>
        </footer>
      </template>
    </DialogScrollContent>
  </Dialog>
</template>

<script setup lang="ts">
import { computed } from 'vue';
import Markdown from '../Markdown.vue';
import MentionPart from '../MentionPart.vue';
import { Badge } from '../ui/badge';
import { Button } from '../ui/button';
import { Dialog, DialogDescription, DialogScrollContent, DialogTitle } from '../ui/dialog';
import {
  automationOutcomeLabel,
  automationOutcomeTone,
  automationRunTime,
  formatDurationMs,
  formatRunWhen,
  type AutomationRunRecord
} from '../../lib/automations';

const props = defineProps<{ run: AutomationRunRecord | null; title: string; now: number }>();
const emit = defineEmits<{ close: []; openConversation: [run: AutomationRunRecord] }>();

const text = computed(() => props.run?.report ?? props.run?.output ?? props.run?.excerpt ?? '');
</script>
