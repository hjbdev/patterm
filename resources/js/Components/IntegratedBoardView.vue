<template>
  <div class="min-h-0 flex-1 overflow-auto overscroll-contain" data-component="integrated-board-view">
    <div class="mx-auto w-full max-w-[var(--patterm-conversation-max-width,50rem)] space-y-4 px-4 py-4 text-xs">
      <section class="rounded-lg border border-border/60 bg-muted/20 p-3 space-y-2.5">
        <div class="flex flex-wrap items-center gap-2">
          <Users class="h-3.5 w-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
          <h3 class="text-sm font-[460] text-foreground">{{ board.title || 'Swarm' }}</h3>
          <Badge v-if="board.backend" variant="outline" class="h-5 px-1.5 text-[11px] font-normal">{{ board.backend }}</Badge>
          <span class="ml-auto text-muted-foreground">
            {{ board.members.length }} {{ board.members.length === 1 ? 'member' : 'members' }} · {{ board.messages.length }} {{ board.messages.length === 1 ? 'message' : 'messages' }}
          </span>
        </div>

        <div v-if="board.members.length" class="flex flex-wrap gap-2">
          <component
            :is="member.inspectable && member.taskId ? 'button' : 'div'"
            v-for="member in board.members"
            :key="member.name"
            :type="member.inspectable && member.taskId ? 'button' : undefined"
            class="flex items-center gap-1.5 rounded-md border border-border/60 bg-background/70 px-2.5 py-1.5 text-left outline-none"
            :class="member.inspectable && member.taskId ? 'hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring/50 cursor-pointer' : ''"
            @click="member.inspectable && member.taskId && emit('openMember', {
              id: member.taskId,
              label: member.name,
              kind: member.role || 'Worker',
              status: memberTaskStatus(member.status),
              terminal: member.status === 'killed'
            })"
          >
            <span class="h-2 w-2 shrink-0 rounded-full" :class="memberDotClass(member.status)" aria-hidden="true" />
            <span class="font-[440] text-foreground">{{ member.name }}</span>
            <span v-if="member.role && member.role !== member.name" class="text-muted-foreground">{{ member.role }}</span>
            <Badge v-if="member.model" variant="secondary" class="h-4 px-1.5 text-[10px] font-normal">{{ member.model }}</Badge>
            <span v-if="member.workspaceMode && member.workspaceMode !== 'inherit'" class="text-[11px] text-muted-foreground">({{ member.workspaceMode }})</span>
            <span class="text-[11px] capitalize" :class="memberStatusClass(member.status)">{{ member.status }}</span>
            <ChevronRight v-if="member.inspectable && member.taskId" class="h-3 w-3 shrink-0 text-muted-foreground" aria-hidden="true" />
          </component>
        </div>
      </section>

      <section v-if="board.messages.length" class="space-y-2">
        <article
          v-for="message in board.messages"
          :key="message.seq"
          class="rounded-lg border border-border/60 bg-background/60 px-3 py-2.5 space-y-1.5"
        >
          <header class="flex flex-wrap items-center gap-1.5">
            <span class="font-mono text-[11px] text-muted-foreground">#{{ message.seq }}</span>
            <span class="font-[460] text-foreground">@{{ message.agent }}</span>
            <Badge v-if="message.kind" variant="outline" class="h-4 px-1.5 text-[10px] font-normal">{{ message.kind }}</Badge>
            <span v-if="message.time" class="ml-auto text-[11px] text-muted-foreground">{{ message.time }}</span>
          </header>
          <Markdown :source="message.text" />
        </article>
      </section>

      <p v-else class="py-4 text-center text-muted-foreground">No board messages posted yet.</p>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ChevronRight, Users } from 'lucide-vue-next';
import { Badge } from './ui/badge';
import Markdown from './Markdown.vue';
import type { IntegratedBoardMember, IntegratedBoardOutput, IntegratedTask } from '../lib/integratedConversation';

export interface BoardDrillTarget {
  id: string;
  label: string;
  kind?: string;
  status?: IntegratedTask['status'];
  terminal?: boolean;
}

defineProps<{ board: IntegratedBoardOutput }>();
const emit = defineEmits<{ openMember: [target: BoardDrillTarget] }>();

function memberDotClass(status: IntegratedBoardMember['status']): string {
  if (status === 'working') return 'bg-primary animate-pulse motion-reduce:animate-none';
  if (status === 'killed') return 'bg-destructive';
  return 'bg-muted-foreground/60';
}

function memberStatusClass(status: IntegratedBoardMember['status']): string {
  if (status === 'working') return 'text-primary';
  if (status === 'killed') return 'text-destructive';
  return 'text-muted-foreground';
}

function memberTaskStatus(status: IntegratedBoardMember['status']): IntegratedTask['status'] {
  if (status === 'working') return 'running';
  if (status === 'killed' || status === 'stopped') return 'stopped';
  return 'completed';
}
</script>
