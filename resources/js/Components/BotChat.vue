<template>
  <!-- A quiet messenger: both sides are grey bubbles grouped into runs, times
       sit between runs, and requests arrive in the stream as the bot's own
       message. The bot's face stays in the page header. -->
  <div class="bot-chat relative flex h-full min-h-0 flex-col bg-background">
    <div class="relative min-h-0 flex-1">
      <div ref="feedRef" class="h-full overflow-y-auto overscroll-contain px-3 py-4 sm:px-4">
        <div class="mx-auto flex w-full max-w-[var(--patterm-conversation-max-width,50rem)] flex-col">
          <div v-if="hasMore" class="flex justify-center pb-3">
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

          <TransitionGroup :css="false" @enter="riseIn">
            <div
              v-for="row in rows"
              :key="row.key"
              class="bot-chat-row"
              :class="row.endsRun ? 'mb-3' : 'mb-0.5'"
              :data-fresh="fresh.has(row.key) || undefined"
              :data-side="row.message.role === 'user' ? 'end' : 'start'"
            >
              <div v-if="row.stamp" class="mb-3 mt-4 text-center text-[11px] text-muted-foreground">
                <span v-if="row.dayLabel" class="mr-1 font-medium text-foreground/70">{{ row.dayLabel }}</span>{{ formatTime(row.message.createdAt) }}
              </div>

              <div v-if="row.message.role === 'event' && row.message.channel === 'voice'" class="my-1 flex justify-center">
                <div class="inline-flex items-center gap-2 rounded-full bg-muted/40 px-3 py-1 text-xs text-muted-foreground">
                  <span
                    v-if="row.message.metadata?.status === 'active'"
                    class="h-2 w-2 rounded-full bg-emerald-500 animate-pulse"
                    aria-hidden="true"
                  />
                  <Phone v-else class="h-3.5 w-3.5" aria-hidden="true" />
                  <span class="text-foreground/90">{{ row.message.text }}</span>
                </div>
              </div>

              <div v-else-if="row.message.role === 'user'" class="flex flex-col items-end">
                <div
                  data-bubble
                  class="bot-chat-bubble max-w-[82%] rounded-[18px] rounded-br-md bg-white/[0.11] px-3.5 py-2 text-[length:var(--patterm-conversation-font-size,0.875rem)] leading-relaxed text-foreground sm:max-w-[74%]"
                  :class="[row.joinsAbove && 'rounded-tr-md', delivery(row.message)?.state === 'failed' && 'opacity-60']"
                  :title="formatTime(row.message.createdAt)"
                >
                  <div v-if="attachmentNames(row.message).length" class="mb-1.5 flex flex-wrap gap-1">
                    <span
                      v-for="(name, i) in attachmentNames(row.message)"
                      :key="`${row.key}-att-${i}`"
                      class="inline-flex items-center gap-1 rounded-md bg-black/25 px-2 py-0.5 text-[11px]"
                    >
                      <Paperclip class="h-3 w-3" aria-hidden="true" />
                      {{ name }}
                    </span>
                  </div>
                  <p v-if="row.message.text" class="whitespace-pre-wrap break-words">{{ row.message.text }}</p>
                </div>
                <!-- Delivery speaks up only when it's slow or has failed. -->
                <TransitionGroup :css="false" @enter="expandIn" @leave="collapseOut">
                  <div v-if="delivery(row.message)?.state === 'slow'" key="slow" class="mr-2 mt-1 text-[11px] text-muted-foreground" role="status">Sending…</div>
                  <div v-else-if="delivery(row.message)?.state === 'failed'" key="failed" class="mr-1 mt-1 flex items-center gap-1.5 text-[11px]" role="alert" :title="delivery(row.message)?.error">
                    <span class="text-destructive">Not sent</span>
                    <button type="button" class="bot-chat-press rounded-md px-1.5 py-0.5 font-medium text-foreground hover:bg-muted/60" @click="retry(row.key)">Retry</button>
                  </div>
                  <span v-else-if="row.message.channel === 'discord' && row.endsRun" key="discord" class="mr-2 mt-1 text-[11px] text-muted-foreground">Discord</span>
                </TransitionGroup>
              </div>

              <div v-else class="flex flex-col items-start">
                <div
                  data-bubble
                  class="bot-chat-bubble min-w-0 max-w-[88%] rounded-[18px] rounded-bl-md bg-muted/50 px-3.5 py-2 text-[length:var(--patterm-conversation-font-size,0.875rem)] text-foreground sm:max-w-[82%]"
                  :class="row.joinsAbove && 'rounded-tl-md'"
                  :title="formatTime(row.message.createdAt)"
                >
                  <Markdown :source="row.message.text" breakout :reveal-appends="fresh.has(row.key)">
                    <template #mention="{ part }"><MentionPart :part="part" /></template>
                  </Markdown>
                </div>
                <span v-if="row.message.channel === 'discord' && row.endsRun" class="ml-2 mt-1 text-[11px] text-muted-foreground">Discord</span>
              </div>
            </div>
          </TransitionGroup>

          <!-- Requests arrive as the bot's message, where the conversation is. -->
          <TransitionGroup :css="false" @enter="expandIn" @leave="collapseOut">
            <section
              v-for="permission in shownPermissions"
              :key="permission.id"
              class="mb-3 mt-1 flex max-w-[88%] flex-col rounded-[18px] rounded-bl-md bg-muted/50 p-4 text-sm"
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
                    class="rounded-md border border-border/70 bg-background/60 px-2 py-0.5 font-mono text-[11px] text-foreground/90"
                  >{{ cap }}</span>
                </div>
                <details v-if="permission.command" class="mt-2.5">
                  <summary class="cursor-pointer text-xs text-muted-foreground hover:text-foreground">View script</summary>
                  <pre class="mt-1.5 max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-lg bg-background/60 px-3 py-2 font-mono text-xs leading-5">{{ permission.command }}</pre>
                </details>
              </template>
              <template v-else>
                <p class="font-medium text-foreground">{{ permission.action }}</p>
                <p v-if="permission.detail" class="mt-0.5 whitespace-pre-wrap break-words text-xs text-muted-foreground">{{ permission.detail }}</p>
                <pre v-if="permission.command" class="mt-2.5 max-h-40 overflow-auto whitespace-pre-wrap break-words rounded-lg bg-background/60 px-3 py-2 font-mono text-xs leading-5">{{ permission.command }}</pre>
                <p v-if="permission.cwd" class="mt-1 break-all font-mono text-xs text-muted-foreground">in {{ permission.cwd }}</p>
                <div v-if="permission.plan" class="mt-2.5 max-h-48 overflow-y-auto rounded-lg bg-background/60 px-3 py-2"><Markdown :source="permission.plan" /></div>
                <pre v-if="permission.patch" class="mt-2.5 max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-lg bg-background/60 px-3 py-2 font-mono text-xs leading-5">{{ permission.patch }}</pre>
                <p v-if="shownResources(permission.resources).length && !permission.command && !permission.patch && !permission.plan" class="mt-2.5 break-all rounded-lg bg-background/60 px-3 py-2 font-mono text-xs leading-5 text-muted-foreground">{{ shownResources(permission.resources).join(', ') }}</p>
              </template>
              <input
                v-if="permission.feedback"
                v-model="denyFeedback[permission.id]"
                class="mt-2 block w-full rounded-lg bg-background/50 px-2.5 py-1.5 text-xs placeholder:text-muted-foreground focus:bg-background/70 focus:outline-none"
                placeholder="Tell the bot what to do instead (optional)"
              >
              <div class="mt-3 flex flex-wrap items-center justify-end gap-2">
                <Button size="sm" variant="ghost" class="bot-chat-press h-7 px-2.5 max-sm:h-11 max-sm:flex-1" :disabled="!canReply || isResponding(permission.id)" @click="replyPermission(permission.id, 'reject')">{{ permission.rejectLabel ?? 'Deny' }}</Button>
                <Button v-if="permission.always !== false" size="sm" variant="secondary" class="bot-chat-press h-7 px-2.5 max-sm:h-11 max-sm:flex-1" :disabled="!canReply || isResponding(permission.id)" @click="replyPermission(permission.id, 'always')">{{ permission.alwaysLabel ?? 'Always allow' }}</Button>
                <Button size="sm" class="bot-chat-press h-7 px-2.5 max-sm:h-11 max-sm:flex-1" :disabled="!canReply || isResponding(permission.id)" @click="replyPermission(permission.id, 'once')">{{ permission.onceLabel ?? 'Allow once' }}</Button>
              </div>
            </section>

            <div v-for="request in shownQuestions" :key="request.id" class="mb-3 mt-1 max-w-[88%]">
              <IntegratedQuestionCard
                class="bot-chat-request"
                :request="request"
                :multiple="questionAnswers"
                :single="singleQuestionAnswers"
                :custom="customQuestionAnswers"
                :disabled="!canReply || isResponding(request.id)"
                @choose="chooseQuestionAnswer"
                @custom="setCustomQuestionAnswer"
                @reply="replyQuestion(request)"
              />
            </div>

            <div v-for="form in shownForms" :key="form.id" class="mb-3 mt-1 max-w-[88%]">
              <IntegratedQuestionCard
                class="bot-chat-request"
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
            </div>
          </TransitionGroup>

          <!-- Busy with no words yet: dots, and what it's doing beneath. -->
          <Transition :css="false" @enter="expandIn" @leave="collapseOut">
            <div v-if="presence?.active" class="mb-1 flex flex-col items-start gap-1" role="status" aria-live="polite">
              <div class="bot-chat-dots flex h-9 items-center gap-1 rounded-[18px] rounded-bl-md bg-muted/50 px-3.5" aria-hidden="true"><i /><i /><i /></div>
              <span class="ml-2 text-[11px] text-muted-foreground">
                <span v-if="presence.emoji" class="mr-1" aria-hidden="true">{{ presence.emoji }}</span>{{ presence.label || 'Thinking' }}
              </span>
            </div>
          </Transition>
        </div>
      </div>

      <!-- Scrolled up while something arrives: say so, don't move the page. -->
      <Transition name="bot-chat-pill">
        <button
          v-if="!pinned && messages.length"
          type="button"
          class="bot-chat-press absolute bottom-3 left-1/2 z-10 flex h-8 -translate-x-1/2 items-center gap-1.5 rounded-full border border-white/10 bg-popover/95 px-3 text-xs text-foreground shadow-lg backdrop-blur"
          @click="follower?.toBottom()"
        >
          <ArrowDown class="h-3.5 w-3.5" aria-hidden="true" />{{ unread ? `${unread} new ${unread === 1 ? 'message' : 'messages'}` : 'Latest' }}
        </button>
      </Transition>
    </div>

    <div class="shrink-0 bg-background px-3 pb-3 pt-2 sm:px-4">
      <div class="mx-auto w-full max-w-[var(--patterm-conversation-max-width,50rem)]">
        <Transition :css="false" @enter="expandIn" @leave="collapseOut">
          <div
            v-if="!controlling && live"
            class="mb-2 flex items-center justify-between gap-2 rounded-xl bg-muted/40 px-3 py-1.5 text-xs text-muted-foreground"
          >
            <span>Another tab controls {{ botName }}. Take control to answer or send messages.</span>
            <Button size="sm" variant="secondary" class="bot-chat-press h-6 rounded-full px-2.5 text-xs" @click="takeControl">Take control</Button>
          </div>
        </Transition>

        <p v-if="error" role="alert" class="mb-2 text-xs text-destructive">{{ error }}</p>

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
            class="bot-chat-press h-10 w-10 shrink-0 rounded-full bg-muted/50 text-muted-foreground hover:bg-muted hover:text-foreground"
            aria-label="Attach file"
            :disabled="!live || uploading || busy"
            @click="fileInputRef?.click()"
          >
            <Loader2 v-if="uploading" class="h-4 w-4 animate-spin" />
            <Plus v-else class="h-5 w-5" />
          </Button>

          <div
            class="relative min-w-0 flex-1 rounded-[22px] border border-foreground/[0.07] bg-muted/50 transition-colors focus-within:border-foreground/[0.14]"
            @dragover.prevent
            @drop.prevent="onDropFiles"
          >
            <Transition name="bot-chat-fade">
              <ComposerWorkingBorder v-if="working" style="border-radius: 22px" />
            </Transition>
            <TransitionGroup name="bot-chat-chip" tag="div" class="flex flex-wrap gap-1.5 px-2" :class="attachments.length && 'pt-2'">
              <span
                v-for="(item, index) in attachments"
                :key="item.path"
                class="inline-flex items-center gap-1.5 rounded-lg bg-background/70 px-2 py-1 text-xs"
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
            </TransitionGroup>

            <div class="flex items-end">
              <textarea
                ref="textareaRef"
                v-model="draft"
                data-patterm-integrated-input
                rows="1"
                class="max-h-40 min-h-10 flex-1 resize-none bg-transparent py-2.5 pl-4 pr-2 text-[length:var(--patterm-conversation-font-size,0.875rem)] leading-5 text-foreground placeholder:text-muted-foreground focus:outline-none"
                :placeholder="live ? `Message ${botName}…` : `${botName} is offline`"
                :disabled="busy"
                @keydown="onKeydown"
                @input="autoResize"
                @paste="onPaste"
              />
              <!-- Stop and Send share one slot and trade places without moving. -->
              <div class="m-1 grid h-8 w-8 shrink-0">
                <Button
                  type="button"
                  variant="secondary"
                  size="icon"
                  class="bot-chat-action h-8 w-8 rounded-full [grid-area:1/1]"
                  :data-on="action === 'stop' || undefined"
                  :tabindex="action === 'stop' ? 0 : -1"
                  :aria-hidden="action !== 'stop'"
                  aria-label="Stop"
                  title="Stop current turn"
                  @click="interrupt"
                >
                  <Square class="h-3 w-3 fill-current" />
                </Button>
                <Button
                  type="button"
                  size="icon"
                  class="bot-chat-action h-8 w-8 rounded-full [grid-area:1/1]"
                  :data-on="action === 'send' || undefined"
                  :tabindex="action === 'send' ? 0 : -1"
                  :aria-hidden="action !== 'send'"
                  :disabled="!canSend"
                  aria-label="Send message"
                  @click="submit"
                >
                  <ArrowUp class="h-4 w-4" />
                </Button>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, provide, ref, shallowRef, watch } from 'vue';
import { ArrowDown, ArrowUp, Loader2, Paperclip, Phone, Plus, ShieldAlert, Square, X } from 'lucide-vue-next';
import { Button } from './ui/button';
import ComposerWorkingBorder from './ComposerWorkingBorder.vue';
import IntegratedQuestionCard from './IntegratedQuestionCard.vue';
import Markdown from './Markdown.vue';
import MentionPart from './MentionPart.vue';
import { botsApi } from '../api/client';
import type { AgentAttachment } from '../api/generated/agents';
import type { BotMessage } from '../api/generated/bots';
import { sendBotMessage } from '../lib/bots';
import { chatRows, clientMessageId, confirmLocal, isLocal, localMessage, rowKey, upsertMessage as placeMessage, withLocalRows } from '../lib/botChat';
import { fitTextarea, followBottom, riseIn, type BottomFollower } from '../lib/botChatMotion';
import { randomId } from '../lib/randomId';
import { collapseOut, expandIn } from '../lib/sidebarMotion';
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
const error = ref('');
// Messages the user sent that the server hasn't confirmed, by client ID and
// for any bot: still going, slow enough to say so, or failed and waiting for
// a retry. They outlive switching to another bot and back.
interface PendingSend { botId: string; state: 'sending' | 'slow' | 'failed'; text: string; files: AgentAttachment[]; createdAt: string; error: string }
const pending = ref<Record<string, PendingSend>>({});
// Rows that arrived while the chat was open, which animate in.
const fresh = shallowRef(new Set<string>());
const pinned = ref(true);
const unread = ref(0);
let follower: BottomFollower | null = null;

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
  if (!props.processId || !props.live || uploading.value || props.busy) return false;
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
    send(text, []);
  },
  queued: computed(() => new Map())
});

const rows = computed(() => chatRows(messages.value, dayKey, formatDay));
const working = computed(() => streamStatus.value === 'working' && props.live);
const action = computed(() => working.value && controlling.value && !canSend.value ? 'stop' : 'send');
const shownPermissions = computed(() => props.live ? permissions.value.slice(0, 1) : []);
const shownQuestions = computed(() => props.live ? questions.value : []);
const shownForms = computed(() => props.live ? forms.value.filter((form) => formQuestions(form)) : []);

function delivery(message: BotMessage): PendingSend | null {
  const id = clientMessageId(message);
  return id && isLocal(message) ? pending.value[id] ?? null : null;
}

function scrollToBottom(force = false): void {
  void nextTick(() => force ? follower?.toBottom() : follower?.follow());
}

function forget(clientId: string): void {
  if (!(clientId in pending.value)) return;
  const next = { ...pending.value };
  delete next[clientId];
  pending.value = next;
}

// The server's copy of a message, from a send's reply or the live event,
// whichever comes first; a local row with its client ID becomes it.
function upsertMessage(incoming: BotMessage): void {
  if (incoming.botId !== props.botId) return;
  const key = rowKey(incoming);
  const known = messages.value.some((item) => rowKey(item) === key);
  if (!known) {
    fresh.value = new Set(fresh.value).add(key);
    if (!follower?.pinned() && incoming.role === 'bot') unread.value += 1;
  }
  messages.value = placeMessage(messages.value, incoming);
  const clientId = clientMessageId(incoming);
  if (clientId && !isLocal(incoming)) forget(clientId);
  scrollToBottom(false);
}

let loadSeq = 0;
async function loadInitialMessages(): Promise<void> {
  const token = ++loadSeq;
  loadingInitial.value = true;
  error.value = '';
  try {
    const page = await botsApi.messages(props.botId, { limit: 50 });
    if (token !== loadSeq) return;
    // Sends still on their way stay; any the server stored while the reply
    // was lost are now confirmed.
    messages.value = withLocalRows(page.messages, localRows(props.botId));
    for (const message of page.messages) {
      const clientId = clientMessageId(message);
      if (clientId) forget(clientId);
    }
    hasMore.value = page.hasMore;
    nextBefore.value = page.nextBefore ?? null;
    void nextTick(() => follower?.snap());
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

// Optimistic: the bubble shows and the composer clears at once, and the
// server's copy replaces the bubble when it arrives.
function send(text: string, files: AgentAttachment[]): void {
  if (!props.processId || !props.live) return;
  const clientId = randomId();
  const message = localMessage(props.botId, clientId, text, files);
  fresh.value = new Set(fresh.value).add(clientId);
  messages.value = [...messages.value, message];
  // The text goes as typed; only the bubble trims it.
  pending.value = { ...pending.value, [clientId]: { botId: props.botId, state: 'sending', text, files, createdAt: message.createdAt, error: '' } };
  scrollToBottom(true);
  void deliver(clientId);
}

// The same client ID every attempt, so the server stores and delivers the
// message once however many times it's sent.
async function deliver(clientId: string): Promise<void> {
  const item = pending.value[clientId];
  if (!item || !props.processId || item.botId !== props.botId) return;
  pending.value = { ...pending.value, [clientId]: { ...item, state: 'sending', error: '' } };
  const slow = window.setTimeout(() => {
    const now = pending.value[clientId];
    if (now?.state === 'sending') pending.value = { ...pending.value, [clientId]: { ...now, state: 'slow' } };
  }, 700);
  try {
    const result = await sendBotMessage({
      bot_id: item.botId,
      process_id: props.processId,
      text: item.text,
      attachments: item.files,
      client_message_id: clientId
    });
    forget(clientId);
    if (result?.message && item.botId === props.botId) messages.value = confirmLocal(messages.value, clientId, result.message);
  } catch (caught) {
    const now = pending.value[clientId];
    if (now) pending.value = { ...pending.value, [clientId]: { ...now, state: 'failed', error: caught instanceof Error ? caught.message : String(caught) } };
  } finally {
    clearTimeout(slow);
  }
}

function localRows(botId: string): BotMessage[] {
  return Object.entries(pending.value)
    .filter(([, item]) => item.botId === botId)
    .map(([clientId, item]) => localMessage(item.botId, clientId, item.text, item.files, item.createdAt));
}

function retry(clientId: string): void {
  if (pending.value[clientId]?.state === 'failed') void deliver(clientId);
}

function submit(): void {
  if (!canSend.value) return;
  const text = draft.value;
  const files = attachments.value.slice();
  draft.value = '';
  attachments.value = [];
  send(text, files);
  void nextTick(autoResize);
}

function onKeydown(event: KeyboardEvent): void {
  if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
    event.preventDefault();
    void submit();
  }
}

function autoResize(): void {
  if (textareaRef.value) fitTextarea(textareaRef.value);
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
  fresh.value = new Set();
  unread.value = 0;
  hasMore.value = false;
  nextBefore.value = null;
  bindBotMessageListeners(botId);
  void loadInitialMessages();
});

watch(() => [props.processId, props.live] as const, ([processId]) => {
  void syncSubscription(processId);
});

watch([presence, permissions, questions, forms, controlling], () => scrollToBottom(false));

onMounted(() => {
  if (feedRef.value) {
    follower = followBottom(feedRef.value, (value) => {
      pinned.value = value;
      if (value) unread.value = 0;
    });
  }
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
  follower?.dispose();
  stopBotMsgListener?.();
  stopBotUpdateListener?.();
  stopControlListener?.();
  stopConversationListener?.();
  stopConnListener?.();
  if (conversationProcess) void subscribeConversation(conversationProcess, false).catch(() => {});
  if (subscribedControlProcess && window.patterm.runtime === 'browser') void subscribeControl(subscribedControlProcess, false).catch(() => {});
});
</script>

<style scoped>
/* One curve throughout, the app's own; all of it stops for reduced motion. */
.bot-chat { --bot-chat-ease: cubic-bezier(0.32, 0.72, 0, 1); }

/* Runs close up as a bubble joins, and corners tighten where bubbles meet. */
.bot-chat-row { transition: margin-bottom 260ms var(--bot-chat-ease); }
.bot-chat-bubble { transition: border-radius 260ms var(--bot-chat-ease), opacity 200ms ease; }

/* Requests read as the bot's message. */
.bot-chat-request {
  border: 0;
  border-radius: 18px 18px 18px 6px;
  background: hsl(var(--muted) / 0.5);
  box-shadow: none;
}

/* Typing dots: a soft wave, not a bounce. */
.bot-chat-dots i {
  display: block;
  width: 6px;
  height: 6px;
  border-radius: 9999px;
  background: hsl(var(--muted-foreground) / 0.8);
  animation: bot-chat-dot 1.2s ease-in-out infinite;
}
.bot-chat-dots i:nth-child(2) { animation-delay: 0.15s; }
.bot-chat-dots i:nth-child(3) { animation-delay: 0.3s; }
@keyframes bot-chat-dot {
  0%, 60%, 100% { opacity: 0.35; transform: translateY(0); }
  30% { opacity: 1; transform: translateY(-2px); }
}

/* Stop and Send share a slot: the outgoing one shrinks as the next grows. */
.bot-chat-action {
  opacity: 0;
  transform: scale(0.6);
  pointer-events: none;
  transition: opacity 140ms ease-in, transform 180ms ease-in, background-color 150ms;
}
.bot-chat-action[data-on] {
  opacity: 1;
  transform: none;
  pointer-events: auto;
  transition: opacity 180ms ease-out 50ms, transform 280ms var(--bot-chat-ease) 50ms, background-color 150ms;
}
.bot-chat-action[data-on]:disabled { opacity: 0.5; }

.bot-chat-press { transition: transform 120ms var(--bot-chat-ease), background-color 150ms, color 150ms, opacity 150ms; }
.bot-chat-press:active:not(:disabled) { transform: scale(0.96); }

.bot-chat-fade-enter-active { transition: opacity 400ms ease-out; }
.bot-chat-fade-leave-active { transition: opacity 200ms ease-in; }
.bot-chat-fade-enter-from, .bot-chat-fade-leave-to { opacity: 0; }

.bot-chat-chip-enter-active { transition: opacity 200ms ease-out, transform 280ms var(--bot-chat-ease); }
.bot-chat-chip-leave-active { transition: opacity 140ms ease-in, transform 160ms ease-in; position: absolute; }
.bot-chat-chip-enter-from, .bot-chat-chip-leave-to { opacity: 0; transform: scale(0.85); }
.bot-chat-chip-move { transition: transform 260ms var(--bot-chat-ease); }

/* The new-messages pill rises from the composer's edge. */
.bot-chat-pill-enter-active { transition: opacity 200ms ease-out, translate 280ms var(--bot-chat-ease); }
.bot-chat-pill-leave-active { transition: opacity 140ms ease-in, translate 160ms ease-in; }
.bot-chat-pill-enter-from, .bot-chat-pill-leave-to { opacity: 0; translate: 0 8px; }

@media (prefers-reduced-motion: reduce) {
  .bot-chat-row, .bot-chat-bubble, .bot-chat-action, .bot-chat-action[data-on], .bot-chat-press,
  .bot-chat-fade-enter-active, .bot-chat-fade-leave-active, .bot-chat-chip-enter-active, .bot-chat-chip-leave-active,
  .bot-chat-chip-move, .bot-chat-pill-enter-active, .bot-chat-pill-leave-active { transition: none; }
  /* Still says "busy", without moving. */
  .bot-chat-dots i { animation: none; opacity: 0.6; }
  .bot-chat-press:active:not(:disabled) { transform: none; }
}
</style>
