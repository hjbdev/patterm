<template>
  <!-- An agent's request for the user, laid out like a rendered figure so it
       stays visible in the conversation, not only in notifications. -->
  <section class="w-full min-w-0 py-1" data-component="notify-user-card" :aria-label="request.title">
    <div class="mb-1.5 flex min-w-0 items-baseline gap-2">
      <h3 class="min-w-0 flex-1 break-words text-sm font-medium">{{ request.title }}</h3>
      <span v-if="request.urgency === 'high'" class="shrink-0 text-xs text-warning">Urgent</span>
      <time v-if="when" :datetime="message.createdAt" :title="formatTimestamp(message.createdAt!)" class="shrink-0 text-xs text-muted-foreground">{{ when }}</time>
    </div>
    <div class="rounded-[var(--radius)] border bg-card p-4" :class="request.urgency === 'high' ? 'border-warning/40' : 'border-border'">
      <Markdown v-if="request.message" :source="request.message" />
      <p v-if="request.routedToParent" class="flex items-center gap-1.5 text-xs text-muted-foreground" :class="request.message && 'mt-3'">
        <GitFork class="size-3.5 shrink-0" aria-hidden="true" />Sent to the parent agent
      </p>
    </div>
  </section>
</template>

<script setup lang="ts">
import { computed } from 'vue';
import { GitFork } from 'lucide-vue-next';
import Markdown from './Markdown.vue';
import { notifyUserRequest } from '../lib/pattermToolDisplay';
import { formatMessageTime, formatTimestamp } from '../lib/format';
import type { TranscriptMessage } from '../lib/integratedConversation';

const props = defineProps<{ message: TranscriptMessage }>();

const request = computed(() => notifyUserRequest(props.message.tool!));
const when = computed(() => props.message.createdAt ? formatMessageTime(props.message.createdAt) : '');
</script>
