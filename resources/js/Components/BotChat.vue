<template>
  <div class="relative flex h-full min-h-0 flex-col bg-background">
    <div
      ref="feedRef"
      class="min-h-0 flex-1 overflow-y-auto overscroll-contain px-4 py-4"
      @scroll.passive="onFeedScroll"
    >
      <div class="mx-auto flex w-full max-w-[var(--patterm-conversation-max-width,50rem)] flex-col gap-2.5">
        <div v-if="hasMore" class="flex justify-center pb-2">
          <Button
            variant="ghost"
            size="sm"
            class="h-7 text-xs text-muted-foreground"
            :disabled="loadingOlder"
            @click="loadOlder"
          >
            <Loader2 v-if="loadingOlder" class="mr-1.5 h-3 w-3 animate-spin" />
            {{ loadingOlder ? 'Loading older messages…' : 'Load older messages' }}
          </Button>
        </div>

        <div
          v-if="loadingInitial && !messages.length"
          class="flex items-center justify-center py-12 text-xs text-muted-foreground"
        >
          <Loader2 class="mr-2 h-3.5 w-3.5 animate-spin" />
          Loading chat…
        </div>

        <div
          v-else-if="!messages.length && !presence?.active"
          class="flex flex-col items-center justify-center py-16 text-center"
        >
          <p class="text-sm font-medium text-foreground/90">Chat with {{ botName }}</p>
          <p class="mt-1 max-w-sm text-xs text-muted-foreground">
            Direct messages, Discord replies, and voice call markers appear here. Background work stays in Work log.
          </p>
        </div>

        <template v-for="(entry, index) in timelineItems" :key="entry.key">
          <div v-if="entry.dayLabel" class="my-2 flex justify-center">
            <span class="rounded-full bg-muted/60 px-2.5 py-0.5 text-[11px] font-medium text-muted-foreground">
              {{ entry.dayLabel }}
            </span>
          </div>

          <div
            v-if="entry.message.role === 'event' && entry.message.channel === 'voice'"
            class="my-1 flex justify-center"
          >
            <div class="inline-flex items-center gap-2 rounded-full border border-border/60 bg-muted/40 px-3 py-1 text-xs text-muted-foreground">
              <span
                v-if="entry.message.metadata?.status === 'active'"
                class="h-2 w-2 rounded-full bg-emerald-500 animate-pulse"
                aria-hidden="true"
              />
              <Phone v-else class="h-3.5 w-3.5" aria-hidden="true" />
              <span class="text-foreground/90">{{ entry.message.text }}</span>
              <span class="text-[11px] opacity-70">{{ formatTime(entry.message.createdAt) }}</span>
            </div>
          </div>

          <div
            v-else-if="entry.message.role === 'user'"
            class="flex justify-end"
          >
            <div class="max-w-[82%] rounded-2xl rounded-br-sm bg-primary px-3.5 py-2.5 text-sm text-primary-foreground shadow-sm sm:max-w-[74%]">
              <div v-if="attachmentNames(entry.message).length" class="mb-1.5 flex flex-wrap gap-1">
                <span
                  v-for="(name, i) in attachmentNames(entry.message)"
                  :key="`${entry.message.id}-att-${i}`"
                  class="inline-flex items-center gap-1 rounded-md bg-primary-foreground/15 px-2 py-0.5 text-[11px]"
                >
                  <Paperclip class="h-3 w-3" aria-hidden="true" />
                  {{ name }}
                </span>
              </div>
              <p v-if="entry.message.text" class="whitespace-pre-wrap break-words leading-relaxed">{{ entry.message.text }}</p>
              <div class="mt-1 flex items-center justify-end gap-1.5 text-[10px] opacity-75">
                <span
                  v-if="entry.message.channel === 'discord'"
                  class="rounded bg-primary-foreground/15 px-1.5 py-0.25 font-medium"
                >Discord</span>
                <span>{{ formatTime(entry.message.createdAt) }}</span>
              </div>
            </div>
          </div>

          <div
            v-else
            class="flex justify-start"
          >
            <div class="max-w-[88%] rounded-2xl rounded-bl-sm border border-border/60 bg-muted/45 px-3.5 py-2.5 text-sm text-foreground shadow-sm sm:max-w-[78%]">
              <Markdown :source="entry.message.text" breakout>
                <template #mention="{ part }"><MentionPart :part="part" /></template>
              </Markdown>
              <div class="mt-1 flex items-center gap-1.5 text-[10px] text-muted-foreground">
                <span
                  v-if="entry.message.channel === 'discord'"
                  class="rounded bg-muted px-1.5 py-0.25 font-medium text-foreground/80"
                >Discord</span>
                <span>{{ formatTime(entry.message.createdAt) }}</span>
              </div>
            </div>
          </div>
        </template>

        <div v-if="presence?.active" class="flex justify-start pt-0.5" role="status" aria-live="polite">
          <div class="inline-flex items-center gap-2 rounded-2xl rounded-bl-sm border border-border/50 bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
            <span v-if="presence.emoji" aria-hidden="true">{{ presence.emoji }}</span>
            <span class="font-medium text-foreground/90">{{ presence.label || 'Thinking' }}</span>
            <span class="inline-flex items-center gap-0.5" aria-hidden="true">
              <span class="h-1 w-1 rounded-full bg-muted-foreground/70 animate-bounce [animation-delay:0ms]" />
              <span class="h-1 w-1 rounded-full bg-muted-foreground/70 animate-bounce [animation-delay:150ms]" />
              <span class="h-1 w-1 rounded-full bg-muted-foreground/70 animate-bounce [animation-delay:300ms]" />
            </span>
          </div>
        </div>
      </div>
    </div>

    <div
      v-if="live && (permissions.length || questions.length || forms.length)"
      class="shrink-0 border-t border-border/40 bg-background/95 py-2.5"
    >
      <div class="mx-auto max-h-[50vh] w-full max-w-[var(--patterm-conversation-max-width,50rem)] space-y-2 overflow-y-auto px-4" role="group" aria-label="Pending requests">
        <div
          v-if="!controlling"
          class="flex items-center justify-between gap-2 rounded-lg border border-border bg-muted/30 px-3 py-2 text-xs text-muted-foreground"
        >
          <span>Another tab controls {{ botName }}. Take control to answer or send messages.</span>
          <Button size="sm" variant="secondary" class="h-7 px-2.5 text-xs" @click="takeControl">Take control</Button>
        </div>

        <section
          v-for="permission in permissions.slice(0, 1)"
          :key="permission.id"
          class="flex flex-col rounded-xl border border-border bg-background p-4 text-sm shadow-sm"
          :aria-label="`Permission: ${permission.action}`"
        >
          <p v-if="permissions.length > 1" class="mb-0.5 text-xs text-muted-foreground">1 of {{ permissions.length }} requests</p>
          <template v-if="permission.toolKind === 'automation_create'">
            <div class="flex items-center gap-2">
              <ShieldAlert class="h-4 w-4 shrink-0 text-amber-500" aria-hidden="true" />
              <p class="font-medium text-foreground">{{ permission.action }}</p>
            </div>
            <p v-if="permission.detail" class="mt-1 whitespace-pre-wrap break-words text-xs text-muted-foreground">{{ permission.detail }}</p>
            <div v-if="shownResources(permission.resources).length" class="mt-2.5 flex flex-wrap gap-1.5">
              <span
                v-for="cap in shownResources(permission.resources)"
                :key="cap"
                class="rounded-md border border-border/70 bg-muted/50 px-2 py-0.5 font-mono text-[11px] text-foreground/90"
              >{{ cap }}</span>
            </div>
            <details v-if="permission.command" class="mt-2.5">
              <summary class="cursor-pointer text-xs text-muted-foreground hover:text-foreground">View script</summary>
              <pre class="mt-1.5 max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-lg bg-muted/40 px-3 py-2 font-mono text-xs leading-5">{{ permission.command }}</pre>
            </details>
          </template>
          <template v-else>
            <p class="font-medium text-foreground">{{ permission.action }}</p>
            <p v-if="permission.detail" class="mt-0.5 whitespace-pre-wrap break-words text-xs text-muted-foreground">{{ permission.detail }}</p>
            <pre v-if="permission.command" class="mt-2.5 max-h-40 overflow-auto whitespace-pre-wrap break-words rounded-lg bg-muted/40 px-3 py-2 font-mono text-xs leading-5">{{ permission.command }}</pre>
            <p v-if="permission.cwd" class="mt-1 break-all font-mono text-xs text-muted-foreground">in {{ permission.cwd }}</p>
            <div v-if="permission.plan" class="mt-2.5 max-h-48 overflow-y-auto rounded-lg bg-muted/40 px-3 py-2"><Markdown :source="permission.plan" /></div>
            <pre v-if="permission.patch" class="mt-2.5 max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-lg bg-muted/40 px-3 py-2 font-mono text-xs leading-5">{{ permission.patch }}</pre>
            <p v-if="shownResources(permission.resources).length && !permission.command && !permission.patch && !permission.plan" class="mt-2.5 break-all rounded-lg bg-muted/40 px-3 py-2 font-mono text-xs leading-5 text-muted-foreground">{{ shownResources(permission.resources).join(', ') }}</p>
          </template>
          <input
            v-if="permission.feedback"
            v-model="denyFeedback[permission.id]"
            class="mt-2 block w-full rounded-lg bg-muted/30 px-2.5 py-1.5 text-xs placeholder:text-muted-foreground focus:bg-muted/50 focus:outline-none"
            placeholder="Tell the bot what to do instead (optional)"
          >
          <div class="mt-3 flex flex-wrap items-center justify-end gap-2">
            <Button size="sm" variant="ghost" class="h-7 px-2.5" :disabled="!canReply || isResponding(permission.id)" @click="replyPermission(permission.id, 'reject')">{{ permission.rejectLabel ?? 'Deny' }}</Button>
            <Button v-if="permission.always !== false" size="sm" variant="secondary" class="h-7 px-2.5" :disabled="!canReply || isResponding(permission.id)" @click="replyPermission(permission.id, 'always')">{{ permission.alwaysLabel ?? 'Always allow' }}</Button>
            <Button size="sm" class="h-7 px-2.5" :disabled="!canReply || isResponding(permission.id)" @click="replyPermission(permission.id, 'once')">{{ permission.onceLabel ?? 'Allow once' }}</Button>
          </div>
        </section>

        <IntegratedQuestionCard
          v-for="request in questions"
          :key="request.id"
          :request="request"
          :multiple="questionAnswers"
          :single="singleQuestionAnswers"
          :custom="customQuestionAnswers"
          :disabled="!canReply || isResponding(request.id)"
          @choose="chooseQuestionAnswer"
          @custom="setCustomQuestionAnswer"
          @reply="replyQuestion(request)"
        />

        <template v-for="form in forms" :key="form.id">
          <IntegratedQuestionCard
            v-if="formQuestions(form)"
            :request="formQuestions(form)!"
            v-bind="formQuestionState(activeFields(form), formAnswers[form.id] ?? {})"
            :disabled="!canReply || isResponding(form.id)"
            :declinable="form.declinable"
            :note="form.detail"
            :error="formErrors[form.id]"
            @choose="(question, label, checked) => chooseFormOption(form, question.key, label, checked)"
            @custom="(question, text) => setFormCustom(form, question.key, text)"
            @reply="replyForm(form)"
            @decline="declineForm(form)"
          />
        </template>
      </div>
    </div>

    <div class="shrink-0 bg-background px-4 pb-3 pt-1">
      <div class="mx-auto w-full max-w-[var(--patterm-conversation-max-width,50rem)]">
        <div
          v-if="!controlling && live && !(permissions.length || questions.length || forms.length)"
          class="mb-2 flex items-center justify-between gap-2 rounded-lg border border-border/70 bg-muted/30 px-3 py-1.5 text-xs text-muted-foreground"
        >
          <span>Viewing in read-only mode — another client has control.</span>
          <Button size="sm" variant="secondary" class="h-6 px-2 text-xs" @click="takeControl">Take control</Button>
        </div>

        <p v-if="error" role="alert" class="mb-2 text-xs text-destructive">{{ error }}</p>

        <div
          class="rounded-2xl border border-border/80 bg-muted/25 p-2 transition-colors focus-within:border-border"
          @dragover.prevent
          @drop.prevent="onDropFiles"
        >
          <div v-if="attachments.length" class="mb-2 flex flex-wrap gap-1.5 px-1">
            <span
              v-for="(item, index) in attachments"
              :key="`${item.path}-${index}`"
              class="inline-flex items-center gap-1.5 rounded-lg border border-border/70 bg-background px-2 py-1 text-xs"
            >
              <Paperclip class="h-3 w-3 text-muted-foreground" aria-hidden="true" />
              <span class="max-w-44 truncate">{{ item.name || 'Attachment' }}</span>
              <button
                type="button"
                class="text-muted-foreground hover:text-foreground"
                aria-label="Remove attachment"
                @click="removeAttachment(index)"
              >
                <X class="h-3 w-3" />
              </button>
            </span>
          </div>

          <div class="flex items-end gap-2">
            <input
              ref="fileInputRef"
              type="file"
              multiple
              class="hidden"
              @change="onPickFiles"
            >
            <Button
              v-if="canUpload"
              type="button"
              variant="ghost"
              size="icon"
              class="h-8 w-8 shrink-0 rounded-full text-muted-foreground hover:text-foreground"
              aria-label="Attach file"
              :disabled="!live || uploading || busy"
              @click="fileInputRef?.click()"
            >
              <Loader2 v-if="uploading" class="h-4 w-4 animate-spin" />
              <Paperclip v-else class="h-4 w-4" />
            </Button>

            <textarea
              ref="textareaRef"
              v-model="draft"
              data-patterm-integrated-input
              rows="1"
              class="max-h-40 min-h-[2.25rem] flex-1 resize-none bg-transparent py-1.5 text-sm leading-relaxed text-foreground placeholder:text-muted-foreground focus:outline-none"
              :placeholder="live ? `Message ${botName}…` : `${botName} is offline`"
              :disabled="busy"
              @keydown="onKeydown"
              @input="autoResize"
              @paste="onPaste"
            />

            <Button
              v-if="streamStatus === 'working' && controlling && live"
              type="button"
              variant="ghost"
              size="icon"
              class="h-8 w-8 shrink-0 rounded-full text-muted-foreground hover:text-destructive"
              aria-label="Stop"
              title="Stop current turn"
              @click="interrupt"
            >
              <Square class="h-3.5 w-3.5 fill-current" />
            </Button>

            <Button
              type="button"
              size="icon"
              class="h-8 w-8 shrink-0 rounded-full"
              :disabled="!canSend"
              aria-label="Send message"
              @click="submit"
            >
              <Loader2 v-if="sending" class="h-4 w-4 animate-spin" />
              <Send v-else class="h-4 w-4" />
            </Button>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, provide, ref, shallowRef, watch } from 'vue';
import { Loader2, Paperclip, Phone, Send, ShieldAlert, Square, X } from 'lucide-vue-next';
import { Button } from './ui/button';
import IntegratedQuestionCard from './IntegratedQuestionCard.vue';
import Markdown from './Markdown.vue';
import MentionPart from './MentionPart.vue';
import { botsApi } from '../api/client';
import type { AgentAttachment } from '../api/generated/agents';
import type { BotMessage } from '../api/generated/bots';
import { sendBotMessage } from '../lib/bots';
import { botPresences, onBotMessage, onBotMessageUpdated, startBotEvents } from '../lib/botRelay';
import { figureAnswerKey, figureAnsweredKey, figuresKey, type TranscriptFigureEntry } from '../lib/htmlFigure';
import {
  agentWrite,
  canStream,
  onConversationEvents,
  readConversation as readAgentConversation,
  subscribeControl,
  subscribeConversation,
  type AgentEventBatch,
  type AgentStreamEvent
} from '../lib/agentConversation';
import {
  applyConversationStreamEvent,
  buildFormAnswer,
  buildQuestionAnswers,
  executeFigures,
  figureAnswers,
  figureId,
  formAsQuestions,
  formFieldVisible,
  formOptionValue,
  formQuestionState,
  HELD_QUEUE_EVENT_ID,
  MCP_PERMISSION_EVENT_ID,
  normaliseConversation,
  type IntegratedFormField,
  type IntegratedFormRequest,
  type IntegratedPermission,
  type IntegratedQuestion,
  type IntegratedQuestionRequest,
  type TranscriptMessage
} from '../lib/integratedConversation';

const props = withDefaults(defineProps<{
  botId: string;
  botName: string;
  processId?: string | null;
  live?: boolean;
  busy?: boolean;
}>(), {
  processId: null,
  live: false,
  busy: false
});

const emit = defineEmits<{
  transcript: [messages: TranscriptMessage[], status: string, loaded: boolean];
}>();

const feedRef = ref<HTMLElement | null>(null);
const textareaRef = ref<HTMLTextAreaElement | null>(null);
const fileInputRef = ref<HTMLInputElement | null>(null);

const messages = shallowRef<BotMessage[]>([]);
const hasMore = ref(false);
const nextBefore = ref<string | null>(null);
const loadingInitial = ref(false);
const loadingOlder = ref(false);
const draft = ref('');
const attachments = ref<AgentAttachment[]>([]);
const uploading = ref(false);
const sending = ref(false);
const error = ref('');

const controlling = ref(window.patterm.runtime !== 'browser');
const streamMessages = shallowRef<TranscriptMessage[]>([]);
const permissions = shallowRef<IntegratedPermission[]>([]);
const questions = shallowRef<IntegratedQuestionRequest[]>([]);
const forms = shallowRef<IntegratedFormRequest[]>([]);
const streamStatus = ref('');
const transcriptLoaded = ref(false);

const denyFeedback = ref<Record<string, string>>({});
const questionAnswers = ref<Record<string, string[]>>({});
const singleQuestionAnswers = ref<Record<string, string>>({});
const customQuestionAnswers = ref<Record<string, string>>({});
const formAnswers = ref<Record<string, Record<string, unknown>>>({});
const formErrors = ref<Record<string, string>>({});
const responding = ref<Record<string, boolean>>({});

const presence = computed(() => botPresences[props.botId] ?? null);
const canUpload = computed(() => typeof window.patterm.uploadFile === 'function');
const canReply = computed(() => controlling.value && props.live);
const canSend = computed(() => {
  if (!props.processId || !props.live || sending.value || uploading.value || props.busy) return false;
  if (window.patterm.runtime === 'browser' && !controlling.value) return false;
  return Boolean(draft.value.trim() || attachments.value.length);
});

const figures = computed(() => {
  const byId = new Map<string, TranscriptFigureEntry>();
  for (const message of streamMessages.value) {
    if (message.kind !== 'tool' || !message.tool) continue;
    const direct = figureId(message.tool);
    if (direct) byId.set(direct, { key: `${message.id}:${direct}`, message });
    for (const fig of executeFigures(message.tool)) {
      byId.set(fig.id, { key: `${message.id}:${fig.id}:${fig.sha256}`, sha256: fig.sha256 });
    }
  }
  return byId;
});

provide(figuresKey, figures);
provide(figureAnsweredKey, computed(() => figureAnswers(streamMessages.value)));
provide(figureAnswerKey, {
  canSend: computed(() => canSend.value || Boolean(props.processId && props.live && controlling.value)),
  send: async (text: string) => {
    if (!props.processId || !props.live || !controlling.value) return;
    await deliverUserMessage(text, []);
  },
  queued: computed(() => new Map())
});

const timelineItems = computed(() => {
  let prevDay = '';
  return messages.value.map((message) => {
    const day = dayKey(message.createdAt);
    const dayLabel = day && day !== prevDay ? formatDay(message.createdAt) : '';
    prevDay = day;
    return {
      key: message.id,
      message,
      dayLabel
    };
  });
});

let nearBottom = true;
function onFeedScroll(): void {
  const el = feedRef.value;
  if (!el) return;
  nearBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 64;
}

function scrollToBottom(force = false): void {
  if (!force && !nearBottom) return;
  void nextTick(() => {
    const el = feedRef.value;
    if (el) el.scrollTop = el.scrollHeight;
  });
}

function upsertMessage(incoming: BotMessage): void {
  const existing = messages.value;
  const idx = existing.findIndex((item) => item.id === incoming.id);
  if (idx >= 0) {
    const next = existing.slice();
    next[idx] = incoming;
    messages.value = next;
  } else {
    messages.value = [...existing, incoming];
    scrollToBottom(false);
  }
}

let loadSeq = 0;
async function loadInitialMessages(): Promise<void> {
  const token = ++loadSeq;
  loadingInitial.value = true;
  error.value = '';
  try {
    const page = await botsApi.messages(props.botId, { limit: 50 });
    if (token !== loadSeq) return;
    messages.value = page.messages;
    hasMore.value = page.hasMore;
    nextBefore.value = page.nextBefore ?? null;
    scrollToBottom(true);
  } catch (caught) {
    if (token === loadSeq) error.value = caught instanceof Error ? caught.message : String(caught);
  } finally {
    if (token === loadSeq) loadingInitial.value = false;
  }
}

async function loadOlder(): Promise<void> {
  if (!hasMore.value || !nextBefore.value || loadingOlder.value) return;
  const botId = props.botId;
  const cursor = nextBefore.value;
  const el = feedRef.value;
  const prevHeight = el?.scrollHeight ?? 0;
  loadingOlder.value = true;
  try {
    const page = await botsApi.messages(botId, { before: cursor, limit: 50 });
    if (props.botId !== botId) return;
    const seen = new Set(messages.value.map((m) => m.id));
    const older = page.messages.filter((m) => !seen.has(m.id));
    messages.value = [...older, ...messages.value];
    hasMore.value = page.hasMore;
    nextBefore.value = page.nextBefore ?? null;
    await nextTick();
    if (el) el.scrollTop += el.scrollHeight - prevHeight;
  } catch (caught) {
    error.value = caught instanceof Error ? caught.message : String(caught);
  } finally {
    loadingOlder.value = false;
  }
}

async function deliverUserMessage(text: string, files: AgentAttachment[]): Promise<void> {
  if (!props.processId || !props.live) return;
  sending.value = true;
  error.value = '';
  try {
    const result = await sendBotMessage({
      bot_id: props.botId,
      process_id: props.processId,
      text,
      attachments: files
    });
    if (result?.message) upsertMessage(result.message);
    scrollToBottom(true);
  } finally {
    sending.value = false;
  }
}

async function submit(): Promise<void> {
  if (!canSend.value) return;
  const text = draft.value;
  const pendingFiles = attachments.value.slice();
  draft.value = '';
  attachments.value = [];
  await nextTick();
  autoResize();
  try {
    await deliverUserMessage(text, pendingFiles);
  } catch (caught) {
    draft.value = text;
    attachments.value = pendingFiles;
    await nextTick();
    autoResize();
    error.value = caught instanceof Error ? caught.message : String(caught);
  }
}

function onKeydown(event: KeyboardEvent): void {
  if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
    event.preventDefault();
    void submit();
  }
}

function autoResize(): void {
  const el = textareaRef.value;
  if (!el) return;
  el.style.height = 'auto';
  el.style.height = `${Math.min(el.scrollHeight, 160)}px`;
}

async function uploadFiles(files: File[]): Promise<void> {
  if (!files.length || !window.patterm.uploadFile || !props.processId) return;
  uploading.value = true;
  error.value = '';
  try {
    for (const file of files) {
      const path = await window.patterm.uploadFile(file, props.processId);
      attachments.value.push({
        path,
        name: file.name,
        ...(file.type ? { mime: file.type } : {})
      });
    }
  } catch (caught) {
    error.value = caught instanceof Error ? caught.message : String(caught);
  } finally {
    uploading.value = false;
  }
}

function onPickFiles(event: Event): void {
  const input = event.target as HTMLInputElement;
  const picked = input.files ? Array.from(input.files) : [];
  input.value = '';
  void uploadFiles(picked);
}

function onDropFiles(event: DragEvent): void {
  const files = event.dataTransfer?.files ? Array.from(event.dataTransfer.files) : [];
  void uploadFiles(files);
}

function onPaste(event: ClipboardEvent): void {
  const files = event.clipboardData?.files ? Array.from(event.clipboardData.files) : [];
  if (files.length) void uploadFiles(files);
}

function removeAttachment(index: number): void {
  attachments.value.splice(index, 1);
}

async function interrupt(): Promise<void> {
  if (!props.processId || !controlling.value) return;
  try {
    await agentWrite('interrupt', { process_id: props.processId });
  } catch (caught) {
    error.value = caught instanceof Error ? caught.message : String(caught);
  }
}

async function takeControl(): Promise<void> {
  if (!props.processId || !window.patterm.terminalTakeControl) return;
  try {
    await window.patterm.terminalTakeControl({ process_id: props.processId });
  } catch (caught) {
    error.value = caught instanceof Error ? caught.message : String(caught);
  }
}

// Subscribe to the bot's process so control ownership, pending approvals,
// figures, and Voice transcript stay synchronized with BotPage.
let generation = 0;
let conversationProcess: string | null = null;
let subscribedControlProcess: string | null = null;
let snapshotDepth = 0;
let streamRevision = -1;
let streamEpoch: string | null = null;
let bufferedEvents: AgentStreamEvent[] = [];
let controlEvents = 0;
let stopConversationListener: (() => void) | undefined;
let stopControlListener: (() => void) | undefined;
let stopBotMsgListener: (() => void) | undefined;
let stopBotUpdateListener: (() => void) | undefined;
let stopConnListener: (() => void) | undefined;

async function syncSubscription(processId: string | null): Promise<void> {
  const token = ++generation;
  if (conversationProcess && conversationProcess !== processId) {
    const prev = conversationProcess;
    conversationProcess = null;
    await subscribeConversation(prev, false).catch(() => {});
  }
  if (subscribedControlProcess && subscribedControlProcess !== processId && window.patterm.runtime === 'browser') {
    const prev = subscribedControlProcess;
    subscribedControlProcess = null;
    await subscribeControl(prev, false).catch(() => {});
  }
  streamMessages.value = [];
  permissions.value = [];
  questions.value = [];
  forms.value = [];
  streamStatus.value = '';
  transcriptLoaded.value = false;
  controlling.value = window.patterm.runtime !== 'browser';
  streamRevision = -1;
  streamEpoch = null;
  bufferedEvents = [];

  if (!processId || !props.live) return;

  if (window.patterm.runtime === 'browser') {
    subscribedControlProcess = processId;
    try {
      const seen = controlEvents;
      const ctrl = await subscribeControl(processId, true);
      if (token !== generation) return;
      if (typeof ctrl?.controlling === 'boolean' && controlEvents === seen) controlling.value = ctrl.controlling;
    } catch { /* fallback via stream subscribe */ }
  }

  if (!canStream()) return;
  conversationProcess = processId;
  snapshotDepth++;
  try {
    const seen = controlEvents;
    const reply = await subscribeConversation(processId, true, true);
    if (token !== generation || conversationProcess !== processId) return;
    if (typeof reply?.controlling === 'boolean' && controlEvents === seen) controlling.value = reply.controlling;
    if (reply?.snapshot) applySnapshotPayload(reply.snapshot);
    else await refreshSnapshot(token);
  } catch {
    if (token === generation) conversationProcess = null;
  } finally {
    if (snapshotDepth > 0) snapshotDepth--;
    if (snapshotDepth === 0) {
      const queued = bufferedEvents.sort((a, b) => a.revision - b.revision);
      bufferedEvents = [];
      for (const evt of queued) applyStreamEvent(evt);
    }
  }
}

async function refreshSnapshot(token = generation): Promise<void> {
  if (!props.processId || !props.live) return;
  try {
    const snap = await readAgentConversation(props.processId);
    if (token !== generation) return;
    applySnapshotPayload(snap);
  } catch { /* ignore transient reads during shutdown */ }
}

function applySnapshotPayload(raw: Record<string, unknown>): void {
  if (typeof raw.epoch === 'string' && raw.epoch !== streamEpoch) {
    streamEpoch = raw.epoch;
    streamRevision = -1;
  }
  if (typeof raw.revision === 'number') streamRevision = Math.max(streamRevision, raw.revision);
  const status = typeof raw.status === 'string' ? raw.status : '';
  streamStatus.value = status === 'thinking' || status === 'permission' || status === 'question' ? 'working' : status;
  const projection = normaliseConversation(raw);
  streamMessages.value = projection.messages;
  permissions.value = projection.permissions;
  applyQuestions(projection.questions);
  applyForms(projection.forms);
  transcriptLoaded.value = true;
}

function applyStreamEvent(event: AgentStreamEvent): void {
  if (props.processId !== event.processId) return;
  if (event.epoch && streamEpoch && event.epoch !== streamEpoch) {
    void loadInitialMessages();
    void refreshSnapshot();
    return;
  }
  if (event.id === HELD_QUEUE_EVENT_ID || event.id === MCP_PERMISSION_EVENT_ID) {
    void refreshSnapshot();
    return;
  }
  if (Number.isFinite(event.revision)) {
    if (event.revision <= streamRevision) return;
    const gap = streamRevision >= 0 && event.revision > streamRevision + 1;
    streamRevision = event.revision;
    if (event.kind === 'replace' || event.kind === 'append' || event.kind === 'error') {
      streamMessages.value = applyConversationStreamEvent(streamMessages.value, event);
      if (event.kind === 'error') streamStatus.value = 'error';
      if (gap) void refreshSnapshot();
      return;
    }
    if (event.kind === 'status' && event.status) {
      streamStatus.value = event.status === 'permission' || event.status === 'question' ? 'working' : event.status;
      if (event.status !== 'working' && event.status !== 'permission' && event.status !== 'question') void refreshSnapshot();
      return;
    }
    if (event.kind === 'pending' || gap) void refreshSnapshot();
  }
}

function handleEvents(batch: AgentEventBatch): void {
  if (batch.processId !== props.processId) return;
  for (const event of batch.events) {
    if (snapshotDepth > 0) bufferedEvents.push(event);
    else applyStreamEvent(event);
  }
  if (batch.resync) void refreshSnapshot();
}

function applyQuestions(next: IntegratedQuestionRequest[]): void {
  const multiple: Record<string, string[]> = {};
  const single: Record<string, string> = {};
  const custom: Record<string, string> = {};
  for (const request of next) {
    for (const q of request.questions) {
      multiple[q.key] = questionAnswers.value[q.key] ?? [];
      single[q.key] = singleQuestionAnswers.value[q.key] ?? '';
      custom[q.key] = customQuestionAnswers.value[q.key] ?? '';
    }
  }
  questions.value = next;
  questionAnswers.value = multiple;
  singleQuestionAnswers.value = single;
  customQuestionAnswers.value = custom;
}

function applyForms(next: IntegratedFormRequest[]): void {
  const nextAnswers: Record<string, Record<string, unknown>> = {};
  for (const form of next) {
    const seeded: Record<string, unknown> = { ...(formAnswers.value[form.id] ?? {}) };
    for (const field of form.fields) {
      if (seeded[field.key] === undefined && field.defaultValue !== undefined) seeded[field.key] = field.defaultValue;
    }
    nextAnswers[form.id] = seeded;
  }
  forms.value = next;
  formAnswers.value = nextAnswers;
}

function activeFields(form: IntegratedFormRequest): IntegratedFormField[] {
  return form.fields.filter((field) => formFieldVisible(field, formAnswers.value[form.id] ?? {}, form.fields));
}

function formQuestions(form: IntegratedFormRequest): IntegratedQuestionRequest | null {
  return formAsQuestions(form, activeFields(form));
}

function chooseQuestionAnswer(question: IntegratedQuestion, label: string, checked: boolean): void {
  if (question.multiple) {
    const chosen = questionAnswers.value[question.key] ?? [];
    questionAnswers.value = { ...questionAnswers.value, [question.key]: checked ? [...chosen, label] : chosen.filter((item) => item !== label) };
    return;
  }
  singleQuestionAnswers.value = { ...singleQuestionAnswers.value, [question.key]: label };
  customQuestionAnswers.value = { ...customQuestionAnswers.value, [question.key]: '' };
}

function setCustomQuestionAnswer(question: IntegratedQuestion, text: string): void {
  customQuestionAnswers.value = { ...customQuestionAnswers.value, [question.key]: text };
  if (!question.multiple) singleQuestionAnswers.value = { ...singleQuestionAnswers.value, [question.key]: '' };
}

function chooseFormOption(form: IntegratedFormRequest, key: string, label: string, checked: boolean): void {
  const field = form.fields.find((item) => item.key === key);
  if (!field) return;
  const val = formOptionValue(field, label);
  const existing = formAnswers.value[form.id]?.[key];
  if (field.type === 'multiselect') {
    const cur = Array.isArray(existing) ? existing.filter((x): x is string => typeof x === 'string') : [];
    const next = checked ? [...cur, val] : cur.filter((x) => x !== val);
    formAnswers.value = { ...formAnswers.value, [form.id]: { ...(formAnswers.value[form.id] ?? {}), [key]: next } };
  } else {
    formAnswers.value = { ...formAnswers.value, [form.id]: { ...(formAnswers.value[form.id] ?? {}), [key]: val } };
  }
}

function setFormCustom(form: IntegratedFormRequest, key: string, text: string): void {
  const field = form.fields.find((item) => item.key === key);
  if (!field) return;
  const k = field.type === 'multiselect' ? `${key}:custom` : key;
  formAnswers.value = { ...formAnswers.value, [form.id]: { ...(formAnswers.value[form.id] ?? {}), [k]: text } };
}

function isResponding(id: string): boolean {
  return responding.value[id] === true;
}

async function respond(id: string, fn: () => Promise<void>): Promise<void> {
  if (responding.value[id]) return;
  responding.value = { ...responding.value, [id]: true };
  try {
    await fn();
  } catch (caught) {
    error.value = caught instanceof Error ? caught.message : String(caught);
  } finally {
    const next = { ...responding.value };
    delete next[id];
    responding.value = next;
  }
}

async function replyPermission(requestId: string, reply: 'once' | 'always' | 'reject'): Promise<void> {
  if (!props.processId) return;
  const processId = props.processId;
  const message = reply === 'reject' ? denyFeedback.value[requestId]?.trim() : '';
  await respond(requestId, async () => {
    await agentWrite('permission', { process_id: processId, request_id: requestId, reply, ...(message ? { message } : {}) });
    await refreshSnapshot();
  });
}

async function replyQuestion(request: IntegratedQuestionRequest): Promise<void> {
  if (!props.processId) return;
  const processId = props.processId;
  const built = buildQuestionAnswers(request.questions, {
    multiple: questionAnswers.value,
    single: singleQuestionAnswers.value,
    custom: customQuestionAnswers.value
  });
  if (!built.ok) {
    error.value = built.error;
    return;
  }
  await respond(request.id, async () => {
    await agentWrite('question', { process_id: processId, request_id: request.id, answers: built.answers });
    await refreshSnapshot();
  });
}

async function replyForm(form: IntegratedFormRequest): Promise<void> {
  if (!props.processId) return;
  const processId = props.processId;
  const built = buildFormAnswer(form, formAnswers.value[form.id] ?? {});
  if (!built.ok) {
    formErrors.value = { ...formErrors.value, [form.id]: built.error };
    return;
  }
  await respond(form.id, async () => {
    await agentWrite('form', { process_id: processId, form_id: form.id, action: 'accept', answer: built.answer });
    await refreshSnapshot();
  });
}

async function declineForm(form: IntegratedFormRequest): Promise<void> {
  if (!props.processId) return;
  const processId = props.processId;
  await respond(form.id, async () => {
    await agentWrite('form', { process_id: processId, form_id: form.id, action: 'decline', answer: {} });
    await refreshSnapshot();
  });
}

function shownResources(resources: string[]): string[] {
  return resources.filter((item) => item !== '{}');
}

function attachmentNames(message: BotMessage): string[] {
  const list = message.metadata?.attachments;
  if (!Array.isArray(list)) return [];
  return list
    .map((item) => {
      if (!item || typeof item !== 'object') return '';
      const entry = item as { name?: unknown; path?: unknown };
      if (typeof entry.name === 'string' && entry.name.trim()) return entry.name;
      if (typeof entry.path === 'string' && entry.path.trim()) return entry.path.split('/').pop() ?? entry.path;
      return 'Attachment';
    })
    .filter(Boolean);
}

function dayKey(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  return `${d.getFullYear()}-${d.getMonth()}-${d.getDate()}`;
}

function formatDay(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  const now = new Date();
  const todayKey = `${now.getFullYear()}-${now.getMonth()}-${now.getDate()}`;
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  const yesterdayKey = `${yesterday.getFullYear()}-${yesterday.getMonth()}-${yesterday.getDate()}`;
  const k = dayKey(iso);
  if (k === todayKey) return 'Today';
  if (k === yesterdayKey) return 'Yesterday';
  return d.toLocaleDateString(undefined, { weekday: 'short', month: 'short', day: 'numeric' });
}

function formatTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  return d.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' });
}

function bindBotMessageListeners(botId: string): void {
  stopBotMsgListener?.();
  stopBotUpdateListener?.();
  stopBotMsgListener = onBotMessage(botId, upsertMessage);
  stopBotUpdateListener = onBotMessageUpdated(botId, upsertMessage);
}

watch([streamMessages, streamStatus, transcriptLoaded], ([rows, status, loaded]) => {
  emit('transcript', rows, status, loaded);
}, { immediate: true });

watch(() => props.botId, (botId) => {
  messages.value = [];
  hasMore.value = false;
  nextBefore.value = null;
  bindBotMessageListeners(botId);
  void loadInitialMessages();
});

watch(() => [props.processId, props.live] as const, ([processId]) => {
  void syncSubscription(processId);
});

watch(presence, (next) => {
  if (next?.active) scrollToBottom(false);
});

onMounted(() => {
  startBotEvents();
  bindBotMessageListeners(props.botId);
  stopControlListener = window.patterm.onTerminalControl?.((state) => {
    if (state.processId !== props.processId) return;
    controlEvents += 1;
    controlling.value = state.controlling;
  });
  stopConversationListener = onConversationEvents(handleEvents);
  stopConnListener = window.patterm.onConnectionChanged?.((state) => {
    if (state === 'connected') {
      void loadInitialMessages();
      void syncSubscription(props.processId);
    }
  });
  void loadInitialMessages();
  void syncSubscription(props.processId);
});

onBeforeUnmount(() => {
  generation += 1;
  stopBotMsgListener?.();
  stopBotUpdateListener?.();
  stopControlListener?.();
  stopConversationListener?.();
  stopConnListener?.();
  if (conversationProcess) void subscribeConversation(conversationProcess, false).catch(() => {});
  if (subscribedControlProcess && window.patterm.runtime === 'browser') void subscribeControl(subscribedControlProcess, false).catch(() => {});
});
</script>
