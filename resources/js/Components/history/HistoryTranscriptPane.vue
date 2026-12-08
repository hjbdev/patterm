<template>
  <div class="relative flex h-full min-h-0 flex-col bg-background">
    <LoadingBar :active="positioning" label="Loading conversation" />
    <div v-if="!conversationId" class="flex flex-1 items-center justify-center text-[14px] text-muted-foreground">Choose a conversation to read it.</div>
    <template v-else-if="conversation">
      <!-- Lined up with the transcript across, and with the sidebar down: the
           title shares the "History" header's baseline and the details the
           search field's. The card's border and the larger title would sit
           them lower, so the title row is 41px where the sidebar's is 44. -->
      <header class="relative z-10 shrink-0 bg-background pb-3">
        <div class="mx-auto w-full max-w-[var(--patterm-conversation-max-width,50rem)] px-4">
          <div class="flex h-[41px] items-center gap-3">
            <h1 class="min-w-0 flex-1 truncate text-[15.5px] font-medium" :title="title">{{ title }}</h1>
            <Button v-if="hasReasoning" variant="ghost" size="sm" class="h-8 shrink-0 gap-1.5 text-muted-foreground" :aria-pressed="showReasoning" @click="showReasoning = !showReasoning">
              <Brain class="h-3.5 w-3.5" aria-hidden="true" />{{ showReasoning ? 'Hide reasoning' : 'Show reasoning' }}
            </Button>
            <Button v-if="canResume" size="sm" class="h-8 shrink-0 gap-1.5" :disabled="resuming" :title="`Resume in a new ${harnessLabel(conversation.provider)} agent`" @click="resume">
              <Play class="h-3.5 w-3.5" aria-hidden="true" />{{ resuming ? 'Resuming…' : 'Resume' }}
            </Button>
          </div>
          <p class="flex h-8 min-w-0 items-center gap-x-1.5 overflow-hidden whitespace-nowrap text-[13px] text-muted-foreground">
            <template v-if="parent">
              <button
                type="button"
                class="-ml-1 flex min-w-0 max-w-[45%] items-center gap-1 rounded px-1 transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                :title="`Subagent of ${threadTitle(parent)}`"
                @click="history?.select(parent.id)"
              >
                <CornerLeftUp class="h-3.5 w-3.5 shrink-0" aria-hidden="true" /><span class="truncate">{{ threadTitle(parent) }}</span>
              </button>
              <span aria-hidden="true">·</span>
            </template>
            <AgentIcon :harness="conversation.provider" class="h-3.5 w-3.5 shrink-0" />
            <span class="shrink-0">{{ harnessLabel(conversation.provider) }}</span>
            <template v-for="part in meta" :key="part"><span aria-hidden="true">·</span><span class="truncate">{{ part }}</span></template>
          </p>
        </div>
      </header>
      <div class="relative min-h-0 flex-1">
        <div class="pointer-events-none absolute inset-x-0 top-0 z-10 h-8 bg-gradient-to-b from-background to-transparent" aria-hidden="true" />
        <ConversationTranscript
          :key="conversationId"
          ref="transcript"
          :messages="transcriptMessages"
          :provider="conversation.provider"
          :process-id="`history:${conversationId}`"
          :project-id="mediaProjectId ?? projectId ?? conversation.projectId"
          :has-older="windowOffset > 0"
          :loading-older="loadingOlder"
          :active-message-id="focusedMessageId"
          :auto-load-older="!positioning"
          @load-older="loadOlder"
        />
      </div>
    </template>
    <p v-else-if="error" class="p-5 text-[14px] text-destructive">{{ error }}</p>
  </div>
</template>

<script setup lang="ts">
import { computed, inject, nextTick, onBeforeUnmount, provide, ref, shallowRef, watch } from 'vue';
import { Brain, CornerLeftUp, Play } from 'lucide-vue-next';
import type { ConversationMessageRecord, ConversationRecord } from '../../types';
import AgentIcon from '../AgentIcon.vue';
import LoadingBar from '../LoadingBar.vue';
import ConversationTranscript from '../ConversationTranscript.vue';
import { Button } from '../ui/button';
import { archiveTranscript, isReasoningMessage, toolCallKey, type ArchiveDisplayCache } from '../../lib/historyTranscript';
import { CONVERSATION_HOST, hostOfProcessId } from '../../lib/agentMentions';
import { topicCall, topicRead, trimQueries } from '../../lib/serverQuery';
import { historyApi, typedApi } from '../../api/client';
import { harnessLabel } from '../../lib/harnesses';
import { threadDuration, threadTitle } from '../../lib/historyFamilies';
import { historyFamiliesKey } from '../../Composables/useHistoryFamilies';

// One imported conversation, read from its newest messages back, or around a
// message a search found.
const props = defineProps<{ projectId: string | null; mediaProjectId?: string | null; projectPath: string | null; conversationId: string | null; messageId?: string | null }>();

const PAGE = 100;
// Opened transcripts stay cached for going back, within this budget.
const TRANSCRIPT_CACHE = { entries: 24, size: 4_000_000 };

const history = inject(historyFamiliesKey, null);
provide(CONVERSATION_HOST, computed(() => hostOfProcessId(props.conversationId)));

const conversation = shallowRef<ConversationRecord | null>(null);
const messages = shallowRef<ConversationMessageRecord[]>([]);
const windowOffset = ref(0);
const loadingOlder = ref(false);
const positioning = ref(false);
const showReasoning = ref(false);
const focusedMessageId = ref<string | null>(null);
const error = ref('');
const transcript = ref<InstanceType<typeof ConversationTranscript> | null>(null);
const cache: ArchiveDisplayCache = new Map();
let token = 0;
onBeforeUnmount(() => { token++; });

const transcriptMessages = computed(() => archiveTranscript(messages.value, { projectPath: props.projectPath, showReasoning: showReasoning.value, cache }));
const hasReasoning = computed(() => messages.value.some(isReasoningMessage));
const thread = computed(() => props.conversationId ? history?.threads.value.get(props.conversationId) ?? null : null);
const title = computed(() => conversation.value ? threadTitle({ ...conversation.value, threadRole: thread.value?.threadRole ?? null }) : '');
const parent = computed(() => thread.value?.parentConversationId ? history?.threads.value.get(thread.value.parentConversationId) ?? null : null);
const meta = computed(() => {
  const value = conversation.value;
  if (!value) return [];
  const started = value.startedAt ?? value.importedAt;
  return [
    new Date(started).toLocaleString(undefined, { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' }),
    threadDuration(value),
    `${value.messageCount} messages`,
    value.cwd && props.projectPath && value.cwd !== props.projectPath ? value.cwd.replace(`${props.projectPath}/`, '') : ''
  ].filter(Boolean);
});
// Resuming needs a native ID and a conversation in this project; the server
// checks again.
const canResume = computed(() => Boolean(conversation.value?.providerConversationId && props.projectId && conversation.value.projectId === props.projectId
  && ['claude', 'codex', 'opencode', 'agy'].includes(conversation.value.provider)));
const resuming = computed(() => Boolean(history && history.resuming.value === props.conversationId));

watch(() => [props.conversationId, props.messageId] as const, ([id, messageId]) => {
  if (id) void open(id, messageId ?? null);
  else { token++; conversation.value = null; messages.value = []; }
}, { immediate: true });
watch(() => props.projectPath, () => cache.clear());
// A page of hidden reasoning has no row to scroll into, so read on.
watch([positioning, loadingOlder, () => transcriptMessages.value.length], ([placing, loading, count]) => {
  if (!placing && !loading && count === 0 && !error.value && conversation.value) void loadOlder();
});

// A paired host's conversation comes from its tools; this host's from the API.
async function read(id: string, offset: number, limit: number, anchor?: string | null) {
  const args = { conversation_id: id, anchor_message_id: anchor ?? undefined, limit, offset };
  const response: { conversation?: ConversationRecord | null; messages?: ConversationMessageRecord[]; offset?: number } = id.includes(':') && !typedApi()
    ? await topicCall('history', 'history_get', args)
    : await topicRead('history', ['history_get', args], () => historyApi.conversation(id, { ...(anchor ? { anchor_message_id: anchor } : {}), limit, offset }));
  trimQueries('history_get', TRANSCRIPT_CACHE);
  return response;
}

async function open(id: string, anchor: string | null): Promise<void> {
  const mine = ++token;
  error.value = '';
  positioning.value = true;
  loadingOlder.value = false;
  focusedMessageId.value = null;
  showReasoning.value = false;
  cache.clear();
  const known = history?.threads.value.get(id)?.messageCount ?? null;
  try {
    let response = await read(id, anchor ? 0 : Math.max(0, (known ?? 0) - PAGE), PAGE, anchor);
    // Without a count to start from, the first read gives one.
    const count = response.conversation?.messageCount ?? 0;
    if (!anchor && known === null && count > PAGE) response = await read(id, count - PAGE, PAGE);
    if (mine !== token) return;
    conversation.value = response.conversation ?? null;
    messages.value = response.messages ?? [];
    windowOffset.value = response.offset ?? 0;
    if (!conversation.value) error.value = 'This conversation is no longer in history.';
    await nextTick();
    if (anchor) await scrollTo(anchor, mine);
    else if (mine === token) transcript.value?.scrollToBottom();
  } catch (caught) {
    if (mine === token) error.value = caught instanceof Error ? caught.message : 'Could not load the conversation';
  } finally {
    if (mine === token) positioning.value = false;
  }
}

async function loadOlder(): Promise<void> {
  const id = props.conversationId;
  if (!id || windowOffset.value <= 0 || loadingOlder.value) return;
  const mine = token;
  loadingOlder.value = true;
  const next = Math.max(0, windowOffset.value - PAGE);
  try {
    const response = await read(id, next, windowOffset.value - next);
    if (mine !== token) return;
    messages.value = [...new Map([...(response.messages ?? []), ...messages.value].map((message) => [message.id, message])).values()].sort((a, b) => a.seq - b.seq);
    windowOffset.value = response.offset ?? next;
  } catch (caught) {
    if (mine === token) error.value = caught instanceof Error ? caught.message : 'Could not load older messages';
  } finally {
    if (mine === token) loadingOlder.value = false;
  }
}

async function scrollTo(messageId: string, mine: number): Promise<void> {
  const target = messages.value.find((message) => message.id === messageId);
  if (target && isReasoningMessage(target)) showReasoning.value = true;
  const callKey = target ? toolCallKey(target) : null;
  const call = callKey ? messages.value.find((message) => message.kind === 'tool_call' && toolCallKey(message) === callKey) : null;
  focusedMessageId.value = call?.id ?? messageId;
  await nextTick();
  if (mine === token) await transcript.value?.scrollToMessage(focusedMessageId.value);
}

function resume(): void {
  if (conversation.value && history) void history.resume(conversation.value);
}
</script>
