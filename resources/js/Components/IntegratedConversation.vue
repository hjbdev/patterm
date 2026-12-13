<template>
  <div class="relative flex h-full min-h-0 flex-col">
    <!-- The task drawer covers the conversation; keep focus and assistive
         technology out of what it hides. -->
    <div class="contents" :inert="openedTask ? true : undefined">
      <div class="relative flex min-h-0 flex-col" :class="!blank && 'flex-1'">
        <LoadingBar :active="loadingTranscript" label="Loading conversation" :inline="embedded === true" />
        <!-- Runs on under the composer's top padding when nothing sits
             between them, so text fades out at the card's edge. -->
        <div v-show="!blank" class="min-h-0 flex-1" :class="composerAdjoins && '-mb-4'">
          <ConversationTranscript ref="transcriptRef" :messages="displayRows" :provider="provider ?? harness ?? null" :truncated="historyTruncated" :history-unavailable="historyUnavailable" :has-older="Boolean(historyCursor)" :loading-older="loadingOlder" :history-error="historyError" :process-id="processId" :project-id="projectId" :live="streaming" :working="streamStatus === 'working' && !ended" :settling="loadingTranscript" :can-retry="canReply && !submission" :can-cancel="canReply" auto-load-older @load-older="loadOlder" @retry-message="retryMessage" @resend-message="resendMessage" @edit-message="editQueued" @cancel-message="cancelQueued" />
        </div>
      </div>
      <section v-if="recoveryError || ended || restartNeedsServer" class="mx-auto mb-3 w-full max-w-[var(--patterm-conversation-max-width,50rem)] shrink-0 px-4" aria-label="Agent recovery">
        <div class="rounded-xl border border-border bg-muted/20 p-4 text-sm">
          <p :role="recoveryError ? 'alert' : 'status'" class="font-medium">{{ recoveryError || restartNeedsServer ? recoveryCopy.title : 'This agent has stopped' }}</p>
          <p class="mt-1 text-xs leading-relaxed text-muted-foreground">{{ recoveryError || restartNeedsServer ? recoveryCopy.detail : canRestart ? 'Resume this conversation here. Your saved history will be kept.' : 'The transcript is read-only.' }}</p>
          <template v-if="restartNeedsServer && canRestart">
            <p class="mt-3 text-xs leading-relaxed text-muted-foreground">{{ localProcess ? 'Restarting the shared server interrupts all running OpenCode turns, including sessions outside Patterm. No prompt will be resent automatically.' : 'This agent runs on a paired host. Restart the OpenCode server on that host, then try again here. This page will not restart your local server.' }}</p>
            <div class="mt-3 flex flex-wrap gap-2">
              <Button v-if="localProcess" size="sm" :disabled="restarting" @click="recoverOpenCode">{{ restarting ? 'Recovering…' : 'Restart server and resume' }}</Button>
              <Button size="sm" variant="outline" :disabled="restarting" @click="restartSession(false)">Try again without restarting server</Button>
            </div>
          </template>
          <Button v-else-if="canRestart && (ended || streamStatus !== 'working')" class="mt-3" size="sm" variant="outline" :disabled="restarting" @click="restartSession(false)">{{ restarting ? 'Resuming…' : ended ? 'Resume conversation' : 'Restart agent' }}</Button>
          <details v-if="recoveryError" class="mt-3 text-xs text-muted-foreground">
            <summary class="cursor-pointer">Details</summary>
            <p class="mt-2 max-h-36 overflow-auto whitespace-pre-wrap break-words">{{ recoveryError }}</p>
          </details>
        </div>
      </section>
      <!-- On a phone a question or permission docks where the composer was,
           within a thumb's reach, and the composer comes back once it's answered. -->
      <div v-if="permissions.length || questions.length || forms.length || ((closeRequest || snooze) && !ended)" class="shrink-0 pb-2" :class="docked && 'pb-[calc(0.5rem+env(safe-area-inset-bottom))]'">
        <!-- The same width and inset as the composer below. -->
        <div class="mx-auto max-h-[55vh] w-full max-w-[var(--patterm-conversation-max-width,50rem)] space-y-2 overflow-y-auto overscroll-contain px-4 max-sm:max-h-[75vh] max-sm:px-2" role="group" aria-label="Pending requests">
        <div v-if="permissions.length" class="relative pb-2">
          <div v-if="permissions.length > 2" aria-hidden="true" class="absolute inset-x-3 bottom-0 top-3 rounded-xl border border-border bg-background" />
          <div v-if="permissions.length > 1" aria-hidden="true" class="absolute inset-x-1.5 bottom-1 top-1.5 rounded-xl border border-border bg-background" />
          <section
            v-for="permission in permissions.slice(0, 1)"
            :key="permission.id"
            class="relative flex max-h-[calc(55vh-1rem)] flex-col rounded-xl border border-border bg-background p-4 text-sm shadow-sm max-sm:max-h-[calc(75vh-1rem)] max-sm:rounded-[18px] [&>*]:shrink-0"
            :aria-label="`Permission: ${permission.action}`"
          >
            <!-- A phone asks it as a question, as the list row does. -->
            <p v-if="phoneLayout" class="mb-0.5 text-xs text-muted-foreground">Permission<template v-if="permissions.length > 1"> · 1 of {{ permissions.length }}</template></p>
            <p v-else-if="permissions.length > 1" class="mb-0.5 text-xs text-muted-foreground">1 of {{ permissions.length }} requests</p>
            <p class="font-medium text-foreground max-sm:text-[15px] max-sm:leading-snug">{{ phoneLayout ? permissionAsk(permission) : permission.action }}</p>
            <template v-if="permission.toolKind === 'automation_create'">
              <p v-if="permission.detail" class="mt-0.5 whitespace-pre-wrap break-words text-xs text-muted-foreground">{{ permission.detail }}</p>
              <div v-if="shownResources(permission.resources).length" class="mt-2.5 flex flex-wrap gap-1.5">
                <span
                  v-for="cap in shownResources(permission.resources)"
                  :key="cap"
                  class="rounded-md border border-border/70 bg-muted/40 px-2 py-0.5 font-mono text-[11px] text-foreground/90"
                >{{ cap }}</span>
              </div>
              <details v-if="permission.command" class="mt-2.5">
                <summary class="cursor-pointer text-xs text-muted-foreground hover:text-foreground">View script</summary>
                <pre class="mt-1.5 max-h-48 overflow-auto whitespace-pre-wrap break-words rounded-lg bg-muted/40 px-3 py-2 font-mono text-xs leading-5">{{ permission.command }}</pre>
              </details>
            </template>
            <template v-else>
              <p v-if="permission.detail" class="mt-0.5 whitespace-pre-wrap break-words text-xs text-muted-foreground">{{ permission.detail }}</p>
              <pre v-if="permission.command" class="mt-3 max-h-40 min-h-12 !shrink overflow-auto whitespace-pre-wrap break-words rounded-lg bg-muted/40 px-3 py-2 font-mono text-xs leading-5">{{ permission.command }}</pre>
              <p v-if="permission.cwd" class="mt-1 break-all font-mono text-xs text-muted-foreground">in {{ permission.cwd }}</p>
              <!-- A long plan, command, or change scrolls inside the card, so its
                   buttons stay in view. Plan headings keep the card's text size. -->
              <div v-if="permission.plan" class="mt-3 min-h-24 !shrink overflow-y-auto overscroll-contain rounded-lg bg-muted/40 px-3 py-2 [&_h1]:!text-sm [&_h2]:!text-sm [&_h3]:!text-sm" aria-label="Proposed plan"><Markdown :source="permission.plan" /></div>
              <pre v-if="permission.patch" class="mt-3 max-h-56 min-h-12 !shrink overflow-auto whitespace-pre-wrap break-words rounded-lg bg-muted/40 px-3 py-2 font-mono text-xs leading-5" aria-label="Proposed change"><span v-for="(line, index) in permission.patch.split('\n')" :key="index" :class="patchLineClass(line)">{{ line }}
  </span></pre>
              <p v-if="shownResources(permission.resources).length && !permission.command && !permission.patch && !permission.plan" class="mt-3 break-all rounded-lg bg-muted/40 px-3 py-2 font-mono text-xs leading-5 text-muted-foreground">{{ shownResources(permission.resources).join(', ') }}</p>
            </template>
            <input
              v-if="permission.feedback"
              v-model="denyFeedback[permission.id]"
              :class="['-mx-2 mt-2 w-[calc(100%+1rem)]', INLINE_INPUT_CLASS]"
              :placeholder="permission.plan ? 'What should change in the plan? (optional)' : 'Tell the agent what to do instead (optional)'"
              :aria-label="`Feedback if you deny ${permission.action}`"
            >
            <!-- On a phone the answers stack full width, Allow once on top. -->
            <div class="mt-3 flex flex-wrap items-center justify-end gap-2 max-sm:flex-col-reverse max-sm:items-stretch">
              <p v-if="permission.always === false && !permission.plan" class="mr-auto text-xs text-muted-foreground">Only this request can be allowed.</p>
              <Button size="sm" :class="PERMISSION_BUTTON" variant="ghost" :disabled="!canReply || isResponding(permission.id)" @click="replyPermission(permission.id, 'reject')">{{ permission.rejectLabel ?? 'Deny' }}</Button>
              <Button v-if="permission.always !== false" size="sm" :class="PERMISSION_BUTTON" variant="secondary" :disabled="!canReply || isResponding(permission.id)" @click="replyPermission(permission.id, 'always')">{{ permission.alwaysLabel ?? 'Always allow' }}</Button>
              <Button size="sm" :class="PERMISSION_BUTTON" :disabled="!canReply || isResponding(permission.id)" @click="replyPermission(permission.id, 'once')">{{ permission.onceLabel ?? 'Allow once' }}</Button>
            </div>
          </section>
        </div>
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
          <section
            v-else
            class="rounded-xl border border-border bg-background p-4 text-sm shadow-sm"
            :aria-label="form.title"
          >
            <p class="font-medium text-foreground">{{ form.title }}</p>
            <p v-if="form.detail" class="mt-0.5 text-xs text-muted-foreground">{{ form.detail }}</p>
            <div v-for="field in activeFields(form)" :key="field.key" class="mt-3">
              <label :for="`${form.id}-${field.key}`" class="block text-xs font-medium">
                {{ field.title || field.key }}<span v-if="field.required" class="text-destructive" aria-hidden="true"> *</span>
              </label>
              <p v-if="field.description" class="mt-0.5 text-xs text-muted-foreground">{{ field.description }}</p>
              <label v-if="field.type === 'boolean'" class="mt-1 inline-flex items-center gap-2 text-xs">
                <input
                  :id="`${form.id}-${field.key}`"
                  type="checkbox"
                  :checked="formAnswers[form.id]?.[field.key] === true"
                  @change="setFormAnswer(form.id, field.key, ($event.target as HTMLInputElement).checked)"
                >
                {{ field.title || 'Yes' }}
              </label>
              <template v-else-if="field.type === 'multiselect'">
                <div class="mt-1 flex flex-wrap gap-2">
                  <label v-for="option in field.options" :key="option.value" class="inline-flex items-center gap-1.5 rounded-md border border-input px-2 py-1 text-xs">
                    <input
                      type="checkbox"
                      :checked="multiselectValue(form.id, field.key).includes(option.value)"
                      @change="toggleMultiselect(form.id, field.key, option.value, ($event.target as HTMLInputElement).checked)"
                    >
                    {{ option.label }}
                  </label>
                </div>
                <input
                  v-if="field.custom"
                  :id="`${form.id}-${field.key}`"
                  type="text"
                  class="mt-1 block h-8 w-full rounded-md border border-input bg-transparent px-2.5 text-sm placeholder:text-muted-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                  placeholder="Other"
                  :value="customValue(form.id, field.key)"
                  @input="setFormAnswer(form.id, `${field.key}:custom`, ($event.target as HTMLInputElement).value)"
                >
              </template>
              <input
                v-else-if="field.type === 'number' || field.type === 'integer'"
                :id="`${form.id}-${field.key}`"
                type="number"
                :step="field.type === 'integer' ? 1 : 'any'"
                :min="field.minimum"
                :max="field.maximum"
                class="mt-1 block h-8 w-full rounded-md border border-input bg-transparent px-2.5 text-sm placeholder:text-muted-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                :value="formAnswers[form.id]?.[field.key] ?? ''"
                @input="setFormAnswer(form.id, field.key, ($event.target as HTMLInputElement).value)"
              >
              <a
                v-else-if="field.type === 'external' && field.url"
                :href="field.url"
                target="_blank"
                rel="noreferrer"
                class="mt-1 inline-block break-all text-xs text-primary underline"
              >{{ field.url }}</a>
              <select
                v-else-if="field.options.length && !field.custom"
                :id="`${form.id}-${field.key}`"
                class="mt-1 block h-8 w-full rounded-md border border-input bg-transparent px-2.5 text-sm placeholder:text-muted-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                :value="formAnswers[form.id]?.[field.key] ?? ''"
                @change="setFormAnswer(form.id, field.key, ($event.target as HTMLSelectElement).value)"
              >
                <option value="">Select an answer</option>
                <option v-for="option in field.options" :key="option.value" :value="option.value">{{ option.label }}</option>
              </select>
              <input
                v-else
                :id="`${form.id}-${field.key}`"
                type="text"
                :placeholder="field.placeholder"
                class="mt-1 block h-8 w-full rounded-md border border-input bg-transparent px-2.5 text-sm placeholder:text-muted-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
                :value="formAnswers[form.id]?.[field.key] ?? ''"
                @input="setFormAnswer(form.id, field.key, ($event.target as HTMLInputElement).value)"
              >
            </div>
            <p v-if="formErrors[form.id]" role="alert" class="mt-2 text-xs text-destructive">{{ formErrors[form.id] }}</p>
            <div class="mt-3 flex justify-end gap-2">
              <Button v-if="form.declinable" size="sm" class="h-7 px-2.5" variant="ghost" :disabled="!canReply || isResponding(form.id)" @click="declineForm(form)">Decline</Button>
              <Button size="sm" class="h-7 px-2.5" :disabled="!canReply || isResponding(form.id)" @click="replyForm(form)">Submit</Button>
            </div>
          </section>
        </template>
        <SnoozeCard v-if="snooze && !ended" :process-id="processId" :snooze="snooze" />
        <CloseRequestCard v-if="closeRequest && !ended" :key="`${processId}:${closeRequest.requestedAt}`" :process-id="processId" :request="closeRequest" :subagents="closeSubagents" />
        </div>
      </div>
      <section v-if="shownQueue.length && !ended" class="mx-auto mb-2 w-full max-w-[var(--patterm-conversation-max-width,50rem)] px-4" aria-label="Queued messages" data-component="integrated-queue">
        <ul class="space-y-1 rounded-lg border border-border/60 px-3 py-1.5 text-xs">
          <li v-for="item in shownQueue" :key="item.id" class="flex min-w-0 items-center gap-2">
            <span v-if="item.delivery === 'held' || item.delivery === 'unconfirmed'" class="shrink-0" :class="item.error ? 'text-destructive' : 'text-muted-foreground'" :title="item.delivery === 'unconfirmed' ? `${item.error ?? ''} It may already have reached the agent; check before sending it again.`.trim() : item.error">{{ queueLabel(item) }}</span>
            <span class="min-w-0 flex-1 truncate">{{ item.text }}</span>
            <Button v-if="item.delivery === 'unconfirmed'" size="sm" variant="ghost" class="h-6 shrink-0 px-2 text-xs" :disabled="isResponding(`queue:${item.id}`)" @click="checkHeldDelivery(item)">Check delivery</Button>
            <Button v-else-if="item.error" size="sm" variant="ghost" class="h-6 shrink-0 px-2 text-xs" :disabled="!canReply || isResponding(`queue:${item.id}`)" @click="updateQueued(item, 'steer')">Send now</Button>
            <Button size="sm" variant="ghost" class="h-6 shrink-0 px-2 text-xs" :disabled="!canReply || isResponding(`queue:${item.id}`)" @click="updateQueued(item, 'cancel')">{{ item.delivery === 'unconfirmed' ? 'Dismiss' : 'Cancel' }}</Button>
          </li>
        </ul>
      </section>
      <p v-if="streamStatus === 'reconnecting'" role="status" class="mx-auto mb-2 w-full max-w-[var(--patterm-conversation-max-width,50rem)] px-4 text-xs text-muted-foreground">Reconnecting to the native agent…</p>
      <div v-if="uncertain" role="status" class="mx-auto mb-3 w-full max-w-[var(--patterm-conversation-max-width,50rem)] rounded-lg border border-border bg-muted/20 p-3 text-sm">
        <p class="font-medium">Delivery uncertain</p>
        <p class="mt-1 text-xs text-muted-foreground">{{ uncertain.message }} The prompt may already be running; check the transcript before sending again.</p>
        <div class="mt-2 flex gap-2">
          <Button size="sm" variant="outline" @click="reconcileDelivery">Check delivery</Button>
          <Button size="sm" variant="secondary" @click="sendRequest(uncertain.payload, { force: true })">Send again</Button>
        </div>
        <p class="mt-1 text-[10px] text-muted-foreground">Sending again submits a new message and can run the prompt twice.</p>
      </div>
      <IntegratedTaskShelf
        v-if="tasks.length && !ended"
        :tasks="tasks"
        :can-open="canOpenTasks"
        :can-stop="canReply"
        :stopping="(taskId) => isResponding(`task:${taskId}`)"
        @open="openTask"
        @stop="stopTask"
      />
      <!-- Answering one agent leads to the next one waiting. -->
      <NextWaitingPill v-if="phoneLayout && answered && !docked && !ended && !embedded" :process-id="processId" />
      <IntegratedComposer
        v-show="!docked"
        :compact="compactComposer ?? false"
        :addressee="addressee"
        :process-id="processId"
        :controls="composerControls"
        :controlling="controlling"
        :sending="sending"
        :pending="ended ? restarting : !!submission || restarting"
        :ended="ended"
        :restartable="canRestart"
        :working="streamStatus === 'working' && !ended"
        :agents="mentionAgents"
        :bots="mentionBots"
        :processes="mentionProcesses"
        :launchers="mentionLaunchers"
        :goal="shownGoal"
        :set-goal="setGoal"
        :harness="harness ?? provider"
        :hero="blank"
        @send="sendRequest"
        @goal="goalAction"
        @command="runPattermCommand($event, '')"
        @invalid="error = $event"
        @interrupt="interrupt"
        @configure="configure"
        @take-control="takeControl"
      >
        <template v-if="blank && (harness ?? provider)" #hero>
          <HarnessFan :harness="(harness ?? provider)!" :harnesses="[]" locked />
        </template>
        <!-- Narrow screens keep the label for screen readers; the border
             comet shows the work. -->
        <template v-if="!ended" #status>
          <span v-if="streamStatus === 'working'" role="status" class="sr-only text-xs text-muted-foreground sm:not-sr-only"><ShimmerText :text="statusDetail || 'Working…'" /></span>
          <!-- The meter carries the last request's time; without one it shows here. -->
          <IntegratedUsageMeter v-if="usage" :usage="usage" :last-request-at="modelActivityAt" />
          <IntegratedModelActivity v-else-if="modelActivityAt" :at="modelActivityAt" class="min-w-0 truncate whitespace-nowrap text-xs text-muted-foreground" />
        </template>
      </IntegratedComposer>
      <ResumeConversationDialog
        v-if="projectId && provider"
        v-model:open="resumeOpen"
        :project-id="projectId"
        :process-id="processId"
        :provider="provider"
        :provider-label="providerLabel"
        :initial-query="resumeQuery"
        :current-ended="ended && canRestart"
        @launched="props.onLaunched?.($event)"
      />
    </div>
    <Transition
      enter-active-class="transition-[transform,opacity] duration-200 ease-out motion-reduce:transition-none"
      enter-from-class="translate-x-6 opacity-0"
      leave-active-class="transition-[transform,opacity] duration-150 ease-in motion-reduce:transition-none"
      leave-to-class="translate-x-6 opacity-0"
    >
      <IntegratedTaskDrawer
        v-if="openedTask"
        :process-id="processId"
        :task="openedTask"
        :project-path="projectPath ?? null"
        :can-stop="canReply"
        :stopping="isResponding(`task:${openedTask.id}`)"
        @close="closeTask"
        @stop="stopTask(openedTask.id)"
      />
    </Transition>
  </div>
</template>

<script setup lang="ts">
import { useWorkbench } from '../Composables/useWorkbench';
import { previewRows, savePreview } from '../lib/threadPreview';
import { prefetchPreference } from '../lib/prefetch';
import { hiddenFromBot } from '../lib/bots';
import { randomId } from '../lib/randomId';
import { awaitingUser } from '../lib/activity';
import { computed, nextTick, onBeforeUnmount, onMounted, provide, ref, shallowRef, watch } from 'vue';
import { Button } from './ui/button';
import CloseRequestCard from './CloseRequestCard.vue';
import SnoozeCard from './SnoozeCard.vue';
import ConversationTranscript from './ConversationTranscript.vue';
import IntegratedComposer from './IntegratedComposer.vue';
import HarnessFan from './HarnessFan.vue';
import IntegratedModelActivity from './IntegratedModelActivity.vue';
import IntegratedQuestionCard from './IntegratedQuestionCard.vue';
import IntegratedTaskShelf from './IntegratedTaskShelf.vue';
import IntegratedTaskDrawer from './IntegratedTaskDrawer.vue';
import IntegratedUsageMeter from './IntegratedUsageMeter.vue';
import LoadingBar from './LoadingBar.vue';
import NextWaitingPill from './NextWaitingPill.vue';
import ShimmerText from './ShimmerText.vue';
import Markdown from './Markdown.vue';
import ResumeConversationDialog from './ResumeConversationDialog.vue';
import { CONVERSATION_HOST, hostOfProcessId, type MentionAgent, type MentionBot, type MentionLauncher, type MentionProcess } from '../lib/agentMentions';
import { archiveTranscript } from '../lib/historyTranscript';
import type { CloseRequestRecord, ConversationMessageRecord, SnoozeRecord } from '../types';
import {
  applyConversationStreamEvent,
  buildFormAnswer,
  formAsQuestions,
  formOptionValue,
  formQuestionState,
  buildQuestionAnswers,
  cachedConversation,
  figureAnswers,
  forgetConversation,
  formFieldVisible,
  goalIsOpen,
  normaliseGoalSupport,
  HELD_QUEUE_EVENT_ID,
  MCP_PERMISSION_EVENT_ID,
  isSessionUnavailableError,
  mergeTranscriptWindows,
  needsEarlierTranscriptRows,
  replaceLiveWindow,
  normaliseConversation,
  normaliseMessages,
  rememberConversation,
  snapshotHistoryCursor,
  type IntegratedControls,
  type IntegratedFormField,
  type IntegratedFormRequest,
  type IntegratedQuestion,
  type IntegratedUsage,
  type IntegratedTask,
  type IntegratedGoal,
  type IntegratedGoalAction,
  type IntegratedQueuedMessage,
  type IntegratedPermission,
  type IntegratedQuestionRequest,
  type TranscriptMessage
} from '../lib/integratedConversation';
import { completeSend, discardOutgoingMessage, restoreToDraft, beginSubmission, beginOutgoingMessage, outgoingFor, outgoingTranscript, reconcileOutgoingMessages, failOutgoingMessage, markSubmissionUncertain, clearSubmission, isAmbiguousTransportError, submissionFor, payloadHash, type ComposerSendPayload } from '../lib/integratedComposer';
import { figureAnswerKey } from '../lib/htmlFigure';
import { phoneLayout } from '../lib/phoneLayout';
import { permissionAsk } from '../../../app/Services/IntegratedAsking';
import { publishIntegratedControls } from '../lib/integratedControlsRegistry';
import { onWorkspaceRequest, type WorkspaceRequest } from '../lib/workspaceRequests';
import { conversationFailure } from '../lib/conversationFailure';
import { harnessLabel } from '../lib/harnessLabels';
import { isOpenCodeVersionMismatch, OPENCODE_VERSION_MISMATCH } from '../../../app/Services/OpenCodeServiceErrors';
import { agentWrite, canStream, onConversationEvents, readControls as readAgentControls, readConversation as readAgentConversation, readDelivery, readOlder, subscribeControl, subscribeConversation, typedAgentApi, type AgentEventBatch, type AgentStreamEvent } from '../lib/agentConversation';
import { harnessApi, type AgentOperation, type AgentOperations } from '../api/client';

// `embedded` conversations live outside the workbench main area, such as a routine run's dialog.
// `onLaunched` is a prop rather than an emit: /new and /resume close this tab
// before they answer, which can unmount the pane, and Vue drops emits from an
// unmounted component.
// hideBackground: a bot's conversation, where its helpers' reports and
// Patterm's messages stay out of view; the bot relays what matters.
// compactComposer and addressee: a bot's one-row composer, named for the bot.
const props = defineProps<{ processId: string; hideBackground?: boolean; compactComposer?: boolean; addressee?: string; projectId?: string | null; projectPath?: string | null; exited?: boolean; restartable?: boolean; mentionAgents?: MentionAgent[]; mentionBots?: MentionBot[]; mentionProcesses?: MentionProcess[]; mentionLaunchers?: MentionLauncher[]; embedded?: boolean; preserveSubscription?: boolean; closeRequest?: CloseRequestRecord | null | undefined; snooze?: SnoozeRecord | null | undefined; closeSubagents?: number | undefined; onLaunched?: (sessionId: string) => void; onNewSession?: (processId: string) => Promise<void>; onRestartSession?: (processId: string) => Promise<void>; harness?: string | null; firstPromptPending?: boolean }>();
provide(CONVERSATION_HOST, computed(() => hostOfProcessId(props.processId)));
const emit = defineEmits<{ transcript: [messages: TranscriptMessage[], status: string, loaded: boolean] }>();
// Conversation state is replaced, never mutated in place (stream events and
// snapshots produce new arrays), so shallow refs skip deep proxying of every
// message and tool record.
const messages = shallowRef<TranscriptMessage[]>([]);
const preview = shallowRef<TranscriptMessage[]>([]);
const { projects: previewProjects } = useWorkbench();
function previewKey(): string {
  if (window.patterm.runtime !== 'browser' || props.hideBackground || props.exited
      || props.processId.includes(':') || prefetchPreference() === 'never') return '';
  for (const project of previewProjects.value) {
    if (props.projectId && props.projectId !== project.project.id) continue;
    const session = project.projectSessions.find(s => s.processId === props.processId && !s.exitedAt);
    if (session) return JSON.stringify([project.project.id, session.id, props.processId]);
  }
  return '';
}
const permissions = shallowRef<IntegratedPermission[]>([]);
const questions = shallowRef<IntegratedQuestionRequest[]>([]);
const forms = shallowRef<IntegratedFormRequest[]>([]);
const usage = shallowRef<IntegratedUsage | null>(null);
const tasks = shallowRef<IntegratedTask[]>([]);
const queue = shallowRef<IntegratedQueuedMessage[]>([]);
const goal = shallowRef<IntegratedGoal | null>(null);
// A met goal shows its success for a moment before the chip goes; the
// transcript marker keeps the record.
const goalMetFlash = ref(false);
let goalMetTimer: ReturnType<typeof setTimeout> | undefined;
const shownGoal = computed(() => goalIsOpen(goal.value) || (goalMetFlash.value && goal.value) ? goal.value : null);
watch(goal, (next, previous) => {
  const met = next?.status === 'complete' && (previous?.status !== 'complete' || previous.objective !== next.objective);
  // A goal already met when the pane opens needs no celebration.
  if (!met || !previous) return;
  clearTimeout(goalMetTimer);
  goalMetFlash.value = true;
  goalMetTimer = setTimeout(() => { goalMetFlash.value = false; }, 4_000);
});
const transcriptMessages = computed(() => {
  const all = outgoingTranscript(props.processId, messages.value, queue.value);
  return props.hideBackground ? all.filter((message) => !(message.role === 'user' && message.kind === 'text' && hiddenFromBot(message.text))) : all;
});
// Only the renderer may see a reload preview. Delivery, parent events and
// history merging must operate on the authoritative transcript.
const displayRows = computed(() => transcriptMessages.value.length ? transcriptMessages.value : preview.value);
// Natively queued prompts show in the transcript; this lists Patterm's held ones.
const shownQueue = computed(() => queue.value.filter((item) => (item.delivery === 'held' || item.delivery === 'unconfirmed') && !(props.hideBackground && hiddenFromBot(item.text))));
// A phone docks a pending prompt in the composer's place, once it has control:
// until then the composer stays, with its Take control. Once you've answered
// one here, the next agent waiting on you is offered in that spot.
const docked = computed(() => phoneLayout.value && !ended.value && controlling.value && permissions.value.length + questions.value.length + forms.value.length > 0);
const answered = ref(false);
const composerAdjoins = computed(() => !ended.value && !displayError.value && !uncertain.value && streamStatus.value !== 'error'
  && !tasks.value.length && !permissions.value.length && !questions.value.length && !forms.value.length && !props.closeRequest && !props.snooze
  && !(phoneLayout.value && answered.value && !props.embedded));
watch(() => props.processId, () => { answered.value = false; });
// A new agent with nothing said yet centres its composer, until the first
// message slides it down. Bots, embedded panes, and agents whose first
// message is already on its way keep the usual layout.
const blank = computed(() => !props.compactComposer && !props.embedded && !props.hideBackground && !props.firstPromptPending
  && transcriptLoaded.value && !loadingTranscript.value && !transcriptMessages.value.length && !historyCursor.value
  && !ended.value && !submission.value && !queue.value.length && !tasks.value.length && streamStatus.value !== 'working'
  && !permissions.value.length && !questions.value.length && !forms.value.length && !props.closeRequest && !props.snooze
  && !displayError.value && !uncertain.value && streamStatus.value !== 'error');
watch([messages, queue, () => outgoingFor(props.processId).map((entry) => entry.row.delivery?.state)], () => {
  reconcileOutgoingMessages(props.processId, messages.value, queue.value);
});
// The drawer keeps the last known state of its task after Claude drops a
// finished one from the snapshot.
const openedTask = shallowRef<IntegratedTask | null>(null);
const canOpenTasks = computed(() => controls.value.capabilities?.features.taskOutput ?? Boolean(provider.value));
watch(tasks, (current) => {
  const task = openedTask.value && current.find((item) => item.id === openedTask.value!.id);
  if (task) openedTask.value = task;
});
// Requests are constant during a turn, so the timer only shows between turns.
const modelActivityAt = computed(() => streamStatus.value === 'working' ? null : usage.value?.lastModelActivityAt ?? null);
const questionAnswers = ref<Record<string, string[]>>({});
const singleQuestionAnswers = ref<Record<string, string>>({});
const customQuestionAnswers = ref<Record<string, string>>({});
const formAnswers = ref<Record<string, Record<string, unknown>>>({});
const formErrors = ref<Record<string, string>>({});
const denyFeedback = ref<Record<string, string>>({});
// Requests disable duplicate submission while their reply is in flight, and
// answers/errors survive the round trip.
const responding = ref<Record<string, boolean>>({});
const ended = ref(Boolean(props.exited));
const error = ref('');
const refreshError = ref('');
const controlsError = ref('');
const controlling = ref(window.patterm.runtime !== 'browser');
const provider = ref<string | null>(null);
const submission = computed(() => submissionFor(props.processId));
const sending = computed(() => submission.value?.state === 'sending');
const uncertain = computed(() => submission.value?.state === 'uncertain' ? submission.value : null);
const streamStatus = ref<'working' | 'idle' | 'error' | 'reconnecting' | ''>('');
// The native reason for an error status, when the provider reports one.
const statusDetail = ref('');
const historyTruncated = ref(false);
const historyUnavailable = ref(false);
const historyCursor = ref<string | null>(null);
const loadingOlder = ref(false);
// True while begin() takes the first snapshot for the current process.
const loadingTranscript = ref(false);
// Set once the first snapshot for the current process has loaded, even an
// empty one, so a parent can tell an empty conversation from one still loading.
const transcriptLoaded = ref(false);
const historyError = ref('');
let historyLoaded = false;
// A reset after the server expires an archive cursor reads one fresh
// snapshot and does not immediately try the older page again.
let archiveResetPending = false;
// Providers that expose a native event stream set this in their snapshot.
const streaming = ref(false);
// The assistant's voice view summarises the same conversation as an action log.
// Post-flush, so the first emit never re-renders the parent mid-mount.
watch([transcriptMessages, streamStatus, transcriptLoaded], ([rows, status, loaded]) => emit('transcript', rows, status, loaded), { immediate: true, flush: 'post' });
// A failed subscription falls back to bounded polling until a reconnect retries
// the stream, so the pane never freezes without updates.
let streamUnavailable = false;
// A plain function, not a computed: streamUnavailable is not reactive, so a
// cached computed would keep claiming push after the stream failed.
const pushCapable = (): boolean => streaming.value && canSubscribe();
const providerLabel = computed(() => provider.value ? harnessLabel(provider.value) : 'The agent');
const controls = shallowRef<IntegratedControls>({ selectors: [], commands: [] });
const canRestart = computed(() => Boolean(props.restartable && (props.projectId || props.onRestartSession)));
const composerControls = computed<IntegratedControls>(() => ended.value
  ? { selectors: [], commands: canRestart.value ? [
      { name: 'restart', description: 'Resume this conversation in a new process', source: 'patterm' },
      { name: 'resume', description: 'Resume a saved conversation', source: 'patterm' }
    ] : [] }
  : controls.value);
const transcriptRef = ref<InstanceType<typeof ConversationTranscript> | null>(null);
const MAX_INITIAL_AUTO_LOADS = 6;
let initialAutoLoads = 0;
const resumeOpen = ref(false);
const resumeQuery = ref('');
let startingNew = false;
const restarting = ref(false);
const displayError = computed(() => error.value || refreshError.value || controlsError.value);
const restartNeedsServer = ref(false);
const localProcess = computed(() => !props.processId.includes(':'));
const recoveryError = computed(() => displayError.value || (streamStatus.value === 'error' ? statusDetail.value || 'The last turn ended with an error; see the transcript.' : ''));
const recoveryCopy = computed(() => conversationFailure(restartNeedsServer.value ? OPENCODE_VERSION_MISMATCH : recoveryError.value));
const canReply = computed(() => controlling.value && !ended.value);
// A page's answer is an ordinary message, through the same send path
// and control check as the composer, without touching the draft.
provide(figureAnswerKey, {
  canSend: computed(() => canReply.value && !submissionFor(props.processId)),
  send: (text: string) => sendRequest({ text, references: [], attachments: [], messageId: randomId(), hash: payloadHash(text, [], []) }),
  queued: computed(() => figureAnswers(queue.value.filter((item) => item.delivery !== 'undelivered').map((item) => ({ role: 'user', text: item.text }))))
});

let timer: ReturnType<typeof setTimeout> | undefined;
let controlsRetry: ReturnType<typeof setTimeout> | undefined;
// The generation a controls read is under way for, if any, and the newest
// revision a snapshot asked for meanwhile, which the read must reach.
let controlsReadingFor = -1;
let controlsRead: { generation: number; promise: Promise<void> } | null = null;
let wantedControls: { generation: number; revision: string } | null = null;
let stopped = false;
// Every process change and unmount starts a new generation. Results from an
// older generation are dropped instead of leaking into the wrong transcript.
let generation = 0;
let refreshSequence = 0;
let appliedSequence = 0;
let stopControlListener: (() => void) | undefined;
let stopConversationListener: (() => void) | undefined;
let stopConnectionListener: (() => void) | undefined;
let stopWorkspaceRequests: (() => void) | undefined;
let conversationProcess: string | null = null;
// Stream events are held whenever a snapshot is in flight, then applied in
// revision order. The snapshot's revision is its exact boundary, so events it
// already contains are dropped and newer ones are not lost.
let snapshotDepth = 0;
let streamRevision = -1;
// The epoch `streamRevision` counts in. A new one (the agent's host started
// again) restarts the count, so the next snapshot sets it afresh.
let streamEpoch: string | null = null;
let bufferedStreamEvents: AgentStreamEvent[] = [];
let pendingAppendEvents: AgentStreamEvent[] = [];
let appendFlushFrame: number | null = null;
let subscribedProcessId: string | null = null;
let subscriptionSequence = 0;
let reconciling = false;
let lastConversation = '';
let archivedRows: ConversationMessageRecord[] = [];

function mergeArchivedRows(older: ConversationMessageRecord[], current: ConversationMessageRecord[]): ConversationMessageRecord[] {
  const byId = new Map<string, ConversationMessageRecord>();
  for (const row of older) byId.set(row.id, row);
  for (const row of current) byId.set(row.id, row);
  return [...byId.values()].sort((left, right) => left.seq - right.seq);
}

// Paint the last state shown for this process before the first render; the
// snapshot that begin() takes replaces it.
restoreState(props.processId);

onMounted(() => {
  registerControlListener();
  registerConversationListener();
  stopWorkspaceRequests = onWorkspaceRequest(handleWorkspaceRequest);
  stopConnectionListener = window.patterm.onConnectionChanged?.((state) => {
    if (state !== 'connected') return;
    streamUnavailable = false;
    if (pushCapable()) void startConversationStream(props.processId, true);
  });
  void begin(props.processId);
});
onBeforeUnmount(() => {
  flushPendingAppends();
  rememberState(props.processId);
  cancelPendingAppends();
  clearTimeout(goalMetTimer);
  publishIntegratedControls(props.processId, null);
  stopWorkspaceRequests?.();
  stopWorkspaceRequests = undefined;
  stopped = true;
  generation++;
  clearTimeout(timer);
  clearTimeout(controlsRetry);
  stopControlListener?.();
  stopControlListener = undefined;
  stopConnectionListener?.();
  stopConnectionListener = undefined;
  if (!props.preserveSubscription) {
    void stopConversationStream();
    void setSubscription(subscribedProcessId, false);
  }
});
watch(() => props.processId, (processId, previousId) => {
  openedTask.value = null;
  rememberState(previousId);
  generation++;
  clearTimeout(timer);
  clearTimeout(controlsRetry);
  void stopConversationStream();
  void setSubscription(previousId, false);
  resetState();
  restoreState(processId);
  if (!stopped) void begin(processId);
});
// The command palette offers these selectors for the open conversation.
watch([() => props.processId, controls, ended], ([processId, value, isEnded], previous) => {
  if (previous?.[0] && previous[0] !== processId) publishIntegratedControls(previous[0], null);
  publishIntegratedControls(processId, isEnded ? null : value);
}, { immediate: true });
watch(() => props.exited, (value) => {
  if (value) {
    preview.value = [];
    forgetConversation(props.processId);
    // A read that raced the close saw the host already gone.
    refreshError.value = '';
  }
  if (Boolean(value) === ended.value) return;
  ended.value = Boolean(value);
  clearTimeout(timer);
  clearTimeout(controlsRetry);
  if (!ended.value && !stopped) void begin(props.processId);
});

async function begin(processId: string): Promise<void> {
  if (stopped) return;
  const token = generation;
  loadingTranscript.value = true;
  try {
    if (ended.value) {
      if (canRestart.value) void setSubscription(processId, true);
      await applySnapshot(() => readAgentConversation(processId, { transcriptOnly: true }), ++refreshSequence, true);
    } else await loadTranscript(processId, token);
  } finally {
    if (token === generation) {
      loadingTranscript.value = false;
      transcriptLoaded.value = true;
    }
  }
}

async function loadTranscript(processId: string, token: number): Promise<void> {
  // Control ownership and native controls never gate the transcript, so they
  // load alongside it. Both already ignore stale replies.
  void setSubscription(processId, true);
  // Controls shown from an earlier visit stand while snapshots report their
  // revision; those without one are read on every visit. Typed snapshots
  // carry their controls.
  if (!controls.value.revision && !typedAgentApi()) void loadControls();
  // Streaming providers subscribe first and take a single snapshot, so a
  // switch costs one read. Subscribing is a no-op for providers without a
  // native stream; a process last seen polling skips straight to the read.
  if (canSubscribe() && cachedConversation(processId)?.streaming !== false) {
    await startConversationStream(processId, true);
    if (token !== generation || stopped || ended.value) return;
    if (!pushCapable() && conversationProcess === processId) {
      void stopConversationStream();
      scheduleRefresh();
    }
  } else {
    await refresh();
    if (token !== generation || stopped || ended.value) return;
    if (pushCapable()) void startConversationStream(processId);
    else scheduleRefresh();
  }
  // Returning to a process with an unresolved submission reconciles it.
  if (submissionFor(processId)?.state === 'uncertain') void reconcileDelivery();
}

function canSubscribe(): boolean {
  return !streamUnavailable && canStream();
}

// Called while the pane still shows processId: before a switch resets state,
// and on unmount.
function rememberState(processId: string | undefined): void {
  if (!processId) return;
  flushPendingAppends();
  if (ended.value) {
    forgetConversation(processId);
    return;
  }
  // Nothing was loaded yet; keep any older entry rather than caching a blank.
  if (!provider.value && !messages.value.length) return;
  rememberConversation(processId, {
    messages: messages.value,
    permissions: permissions.value,
    questions: questions.value,
    forms: forms.value,
    usage: usage.value,
    tasks: tasks.value,
    queue: queue.value,
    goal: goal.value,
    controls: controls.value,
    provider: provider.value,
    streaming: streaming.value,
    historyTruncated: historyTruncated.value,
    historyUnavailable: historyUnavailable.value,
    historyCursor: historyCursor.value,
    historyLoaded,
    ...(archivedRows.length ? { archivedRows } : {})
  });
}

function restoreState(processId: string): void {
  preview.value = [];
  if (props.exited) return;
  const cached = cachedConversation(processId);
  if (!cached) {
    preview.value = previewRows(previewKey());
    return;
  }
  messages.value = cached.messages;
  archivedRows = Array.isArray(cached.archivedRows) ? (cached.archivedRows as ConversationMessageRecord[]) : [];
  permissions.value = cached.permissions;
  applyQuestions(cached.questions);
  applyForms(cached.forms);
  usage.value = cached.usage;
  tasks.value = cached.tasks;
  queue.value = cached.queue;
  goal.value = cached.goal;
  controls.value = cached.controls;
  provider.value = cached.provider;
  historyTruncated.value = cached.historyTruncated;
  historyUnavailable.value = cached.historyUnavailable;
  historyCursor.value = cached.historyCursor;
  historyLoaded = cached.historyLoaded;
}

function resetState(): void {
  messages.value = [];
  archivedRows = [];
  permissions.value = [];
  questions.value = [];
  forms.value = [];
  usage.value = null;
  tasks.value = [];
  queue.value = [];
  goal.value = null;
  goalMetFlash.value = false;
  clearTimeout(goalMetTimer);
  questionAnswers.value = {};
  singleQuestionAnswers.value = {};
  customQuestionAnswers.value = {};
  formAnswers.value = {};
  formErrors.value = {};
  denyFeedback.value = {};
  responding.value = {};
  error.value = '';
  refreshError.value = '';
  restartNeedsServer.value = false;
  restarting.value = false;
  controlsError.value = '';
  controls.value = { selectors: [], commands: [] };
  controlling.value = window.patterm.runtime !== 'browser';
  provider.value = null;
  streamStatus.value = '';
  statusDetail.value = '';
  historyTruncated.value = false;
  historyUnavailable.value = false;
  historyCursor.value = null;
  loadingOlder.value = false;
  loadingTranscript.value = false;
  transcriptLoaded.value = false;
  historyError.value = '';
  historyLoaded = false;
  initialAutoLoads = 0;
  streamRevision = -1;
  streamEpoch = null;
  bufferedStreamEvents = [];
  cancelPendingAppends();
  streamUnavailable = false;
  streaming.value = false;
  ended.value = Boolean(props.exited);
  lastConversation = '';
}

const readConversation = () => readAgentConversation(props.processId);
let refreshInFlight: { generation: number; done: Promise<void> } | null = null;
let refreshAgain = false;

// Reads requested while one is in flight for the same process share a single
// read that starts after it, so a write followed by status and pending events
// reads once. A switch never waits for the previous process's read.
function refresh(): Promise<void> {
  if (refreshInFlight?.generation === generation) {
    refreshAgain = true;
    return refreshInFlight.done;
  }
  const owner = generation;
  const done = (async () => {
    do {
      refreshAgain = false;
      await applySnapshot(readConversation);
    } while (refreshAgain && owner === generation);
  })().finally(() => { if (refreshInFlight?.done === done) refreshInFlight = null; });
  refreshInFlight = { generation: owner, done };
  return done;
}

// `request` is the snapshot's place in order, taken when its read was asked
// for. A subscription reply takes its place before subscribing, so a refresh
// asked for later, such as after a permission reply, wins if it lands first.
async function applySnapshot(load: () => Promise<Record<string, unknown>>, request = ++refreshSequence, readOnly = false): Promise<void> {
  if (stopped || (ended.value && !readOnly)) return;
  const token = generation;
  beginSnapshot();
  try {
    const result = await load();
    if (token !== generation || stopped || request < appliedSequence) return;
    appliedSequence = request;
    if (typeof result.provider === 'string') provider.value = result.provider;
    historyTruncated.value = historyLoaded ? historyCursor.value !== null : result.history_truncated === true;
    historyUnavailable.value = result.history_unavailable === true;
    if (!historyLoaded) {
      historyCursor.value = result.history_truncated === true ? snapshotHistoryCursor(result) : null;
    }
    streaming.value = result.streaming === true;
    if (result.controls && typeof result.controls === 'object') {
      // A typed snapshot carries its controls.
      controls.value = result.controls as IntegratedControls;
      controlsError.value = '';
    } else {
      // Agents that change their own mode (such as entering or leaving plan mode)
      // report the new mode on the following snapshot.
      const mode = typeof result.mode === 'string' ? result.mode : null;
      if (mode && controls.value.selectors.some((item) => item.id === 'mode' && item.value !== mode)) {
        controls.value = { ...controls.value, selectors: controls.value.selectors.map((item) => item.id === 'mode' ? { ...item, value: mode } : item) };
      }
      // While controls are being read, every snapshot's revision counts, even
      // one equal to the controls shown: settings can change and change back.
      if (typeof result.controls_revision === 'string') {
        if (controlsReadingFor === generation) wantedControls = { generation, revision: result.controls_revision };
        else if (result.controls_revision !== controls.value.revision) void loadControls();
      }
    }
    if (typeof result.epoch === 'string' && result.epoch !== streamEpoch) {
      streamEpoch = result.epoch;
      streamRevision = -1;
    }
    if (pushCapable() && typeof result.revision === 'number') streamRevision = Math.max(streamRevision, result.revision);
    // Streamed or polled, a snapshot carries the status; while polling it is
    // the only source.
    const status = snapshotStatus(result.status);
    if (status === 'working') {
      streamStatus.value = 'working';
      statusDetail.value = result.status === 'working' && typeof result.status_detail === 'string' ? result.status_detail : '';
    } else if (status === 'error') {
      if (typeof result.status_detail === 'string') statusDetail.value = result.status_detail;
      else if (streamStatus.value !== 'error') statusDetail.value = '';
      streamStatus.value = 'error';
    } else if (status === 'idle' && streamStatus.value !== 'error') {
      streamStatus.value = 'idle';
      statusDetail.value = '';
    }
    // The 750ms poll mostly re-reads an unchanged conversation, so polled
    // payloads are compared before re-projecting. No cheaper exact signal
    // exists: polled providers carry no revision, and a snapshot revision is
    // captured before its payload, so equal revisions can hold different
    // content. Streamed snapshots are only taken on switch, reconnect, gaps,
    // and status or pending events, so they apply without the comparison.
    const conversation = pushCapable() ? '' : JSON.stringify([result.messages, result.archived_messages, result.permissions, result.questions, result.forms, result.usage, result.tasks, result.queue, result.goal]);
    if (!conversation || conversation !== lastConversation) {
      lastConversation = conversation;
      const projection = normaliseConversation(result);
      const hasArchived = Array.isArray(result.archived_messages);
      const incomingArchived = hasArchived ? result.archived_messages as ConversationMessageRecord[] : [];
      let rows: TranscriptMessage[];
      let mergedArchived = false;
      if (hasArchived) {
        if (historyLoaded && archivedRows.length) {
          archivedRows = mergeArchivedRows(archivedRows, incomingArchived);
          mergedArchived = true;
        } else {
          archivedRows = incomingArchived;
        }
        rows = archiveTranscript(archivedRows, { projectPath: props.projectPath ?? null, showReasoning: true });
      } else {
        rows = projection.messages;
      }
      // A truncated window that shares no row with those shown, such as after
      // a reconnect that missed more than a page, would leave a gap nothing can
      // load. Start again from this window and its own cursor.
      const shownIds = new Set(messages.value.map((message) => message.id));
      const splicedBeforeWindow = typeof result.history_spliced_id === 'string' && !shownIds.has(result.history_spliced_id);
      if (historyLoaded && result.history_truncated === true && (!rows.some((message) => shownIds.has(message.id)) || splicedBeforeWindow)) {
        historyLoaded = false;
        archivedRows = incomingArchived;
        mergedArchived = false;
        if (hasArchived) rows = archiveTranscript(archivedRows, { projectPath: props.projectPath ?? null, showReasoning: true });
        historyCursor.value = snapshotHistoryCursor(result);
        historyTruncated.value = true;
      }
      messages.value = mergedArchived ? rows : historyLoaded ? replaceLiveWindow(messages.value, rows) : rows;
      preview.value = [];
      if (!readOnly) savePreview(previewKey(), messages.value);
      permissions.value = projection.permissions;
      applyQuestions(projection.questions);
      applyForms(projection.forms);
      usage.value = projection.usage;
      tasks.value = projection.tasks;
      queue.value = projection.queue;
      goal.value = projection.goal;
    }
    refreshError.value = '';
    // A resumed conversation opens with little or nothing live, and collapsed
    // tool bursts can age out their triggering prompt, so backfill until a
    // full turn is visible.
    if (!historyLoaded && !archiveResetPending) maybeAutoLoadOlder();
    archiveResetPending = false;
  } catch (cause) {
    // A read that fails after the agent ended only saw its host go away.
    if (token !== generation || stopped || (ended.value && !readOnly) || request < appliedSequence) return;
    appliedSequence = request;
    preview.value = [];
    const message = cause instanceof Error ? cause.message : String(cause);
    if (isSessionUnavailableError(message)) {
      ended.value = true;
      forgetConversation(props.processId);
      clearTimeout(timer);
      refreshError.value = '';
    } else {
      refreshError.value = message;
    }
  } finally {
    endSnapshot();
  }
}

function maybeAutoLoadOlder(): void {
  if (stopped || loadingOlder.value || !historyCursor.value || initialAutoLoads >= MAX_INITIAL_AUTO_LOADS) return;
  if (!needsEarlierTranscriptRows(transcriptMessages.value)) return;
  initialAutoLoads += 1;
  void loadOlder();
}

async function loadOlder(): Promise<void> {
  const cursor = historyCursor.value;
  if (!cursor || loadingOlder.value || stopped) return;
  const token = generation;
  loadingOlder.value = true;
  historyError.value = '';
  let loadedPage = false;
  try {
    const page = await readOlder(props.processId, cursor);
    if (token !== generation || stopped || historyCursor.value !== cursor) return;
    if (Array.isArray(page.archived_messages)) {
      const hadArchivedRows = archivedRows.length > 0;
      archivedRows = mergeArchivedRows(page.archived_messages as ConversationMessageRecord[], archivedRows);
      const older = archiveTranscript(archivedRows, { projectPath: props.projectPath ?? null, showReasoning: true });
      messages.value = hadArchivedRows
        ? mergeTranscriptWindows(older, messages.value.filter((message) => !message.archived))
        : mergeTranscriptWindows(older, messages.value);
    } else {
      messages.value = mergeTranscriptWindows(normaliseMessages(page.messages), messages.value);
    }
    historyLoaded = true;
    loadedPage = true;
    historyCursor.value = typeof page.cursor === 'string' ? page.cursor : null;
    historyTruncated.value = historyCursor.value !== null;
  } catch (cause) {
    if (token === generation && !stopped) {
      const message = cause instanceof Error ? cause.message : String(cause);
      if (message.includes('cursor expired')) {
        // The archive changed, so this cursor is gone. Read one fresh
        // snapshot and let the user page again; never retry it in a loop.
        historyError.value = '';
        historyCursor.value = null;
        historyTruncated.value = false;
        historyLoaded = false;
        archivedRows = [];
        archiveResetPending = true;
        void refresh();
      } else {
        historyError.value = message;
      }
    }
  } finally {
    if (token === generation) {
      loadingOlder.value = false;
      if (loadedPage) maybeAutoLoadOlder();
    }
  }
}

function scheduleRefresh(): void {
  clearTimeout(timer);
  if (stopped || ended.value || pushCapable()) return;
  timer = setTimeout(() => { void poll(); }, 750);
}

async function poll(): Promise<void> {
  await refresh();
  if (submissionFor(props.processId)?.state === 'uncertain') await reconcileDelivery();
  // A process whose first read failed may turn out to stream; hand it over to
  // the stream instead of stopping without updates.
  if (pushCapable()) void startConversationStream(props.processId);
  else scheduleRefresh();
}

// Native evidence that an ambiguous prompt was admitted. Absence from one
// bounded read is unknown; the state stays visible and recoverable.
async function reconcileDelivery(): Promise<void> {
  const processId = props.processId;
  const token = generation;
  const pending = submissionFor(processId);
  if (!pending || pending.state !== 'uncertain' || reconciling) return;
  reconciling = true;
  try {
    const result = await readDelivery(processId, pending.payload.messageId);
    if (token !== generation || props.processId !== processId) return;
    if (result?.state === 'accepted') {
      completeSend(processId, pending.payload, { preserveDraft: Boolean(pending.optimistic) });
      await refresh();
    }
  } catch {
    // Keep the uncertain state; the next poll retries reconciliation.
  } finally {
    reconciling = false;
  }
}

// One polling chain exists per process; manual refreshes join it instead of
// arming another timer. Submission identity lives in the per-process draft, so
// an acceptance that arrives while another pane is mounted still completes the
// originating draft.
async function sendRequest(request: ComposerSendPayload & { hash: string }, options: { force?: boolean } = {}): Promise<void> {
  const processId = props.processId;
  const token = generation;
  const mounted = () => token === generation && props.processId === processId;
  const local = pattermCommand(request);
  if (ended.value && (!canRestart.value || (local?.name !== 'restart' && local?.name !== 'resume'))) return;
  if (!ended.value && submissionFor(processId) && !options.force) return;
  if (local) {
    completeSend(processId, request);
    runPattermCommand(local.name, local.text);
    return;
  }
  // Explicit new intent mints a new identity instead of reusing an unresolved
  // one; providers without native dedup would otherwise risk a second turn
  // under a supposedly-safe retry id.
  const outgoing = options.force ? { ...request, messageId: randomId() } : request;
  error.value = '';
  // Sending returns to the live edge so the reply is followed.
  transcriptRef.value?.followEnd();
  const command = nativeCommand(outgoing);
  if (command) beginSubmission(processId, outgoing);
  const optimistic = command ? null : beginOutgoingMessage(processId, outgoing, transcriptMessages.value, controls.value.capabilities?.messageIdPrefix ?? (provider.value === 'opencode' ? 'msg_' : undefined));
  try {
    let result: unknown;
    if (command) {
      result = await agentWrite('command', { process_id: processId, name: command.name, text: command.text });
    } else {
      result = await agentWrite('send', {
        process_id: processId,
        text: outgoing.text,
        references: outgoing.references.map((reference) => reference.path),
        attachments: outgoing.attachments,
        message_id: outgoing.messageId
      });
    }
    // A native echo can prove admission before the send reply arrives. Its
    // completion must not touch a newer submission or regress delivery state.
    if (optimistic?.row.delivery?.state === 'accepted') return;
    const delivery = result && typeof result === 'object' ? result as Record<string, unknown> : {};
    if (delivery.delivery === 'uncertain') {
      markSubmissionUncertain(processId, typeof delivery.error === 'string' ? delivery.error : 'Delivery could not be confirmed.');
      if (mounted()) void reconcileDelivery();
      return;
    }
    completeSend(processId, outgoing, { preserveDraft: !command });
    // Commands such as /fast change settings the pickers show.
    if (command && mounted()) void loadControls();
    if (mounted()) await refresh();
  } catch (cause) {
    if (optimistic?.row.delivery?.state === 'accepted') return;
    const message = cause instanceof Error ? cause.message : String(cause);
    // A lost transport reply may arrive after native acceptance, so keep it
    // uncertain instead of offering a blind retry.
    if (isAmbiguousTransportError(message)) {
      markSubmissionUncertain(processId, message);
      if (mounted()) void reconcileDelivery();
    } else {
      if (command) {
        clearSubmission(processId);
        if (mounted()) error.value = message;
      } else failOutgoingMessage(processId, outgoing.messageId, message);
    }
  }
}

// Native pending prompts need no label: they join the running turn at its
// next step. Held messages wait for a native turn that takes no input, such
// as compaction, and are sent when it ends.
function queueLabel(item: IntegratedQueuedMessage): string {
  if (item.delivery === 'unconfirmed') return 'Not confirmed';
  if (item.error) return 'Not sent';
  return item.reason === 'compact' ? 'After compaction' : item.reason === 'review' ? 'After review' : 'Waiting';
}

// A message that never reached the agent goes again under a new id, so the
// agent cannot get it twice. The flagged copy is dismissed first; a failed
// send then shows on the new message with its own retry.
async function resendMessage(messageId: string): Promise<void> {
  const processId = props.processId;
  const token = generation;
  const item = queue.value.find((queued) => queued.id === messageId && queued.delivery === 'undelivered');
  if (!item || !canReply.value || submissionFor(processId) || isResponding(`queue:${item.id}`)) return;
  if (!await updateQueued(item, 'cancel') || token !== generation || props.processId !== processId) return;
  void sendRequest({ text: item.text, references: [], attachments: [], messageId: randomId(), hash: payloadHash(item.text, [], []) });
}

function retryMessage(messageId: string): void {
  const entry = outgoingFor(props.processId).find((item) => item.payload.messageId === messageId);
  if (entry?.row.delivery?.state === 'failed' && canReply.value) void sendRequest(entry.payload);
}

function nativeCommand(request: ComposerSendPayload): { name: string; text: string } | null {
  const command = slashCommand(request);
  return command && command.source !== 'patterm' ? command : null;
}

function pattermCommand(request: ComposerSendPayload): { name: string; text: string } | null {
  const command = slashCommand(request);
  return command?.source === 'patterm' ? command : null;
}

function slashCommand(request: ComposerSendPayload): { name: string; text: string; source: 'patterm' | undefined } | null {
  if (request.references.length || request.attachments.length) return null;
  const text = ended.value ? request.text.trim() : request.text;
  const slash = text.match(/^\/([^\s]+)(?:\s+([\s\S]*))?$/);
  const command = slash && composerControls.value.commands.find((item) => item.name === slash[1]);
  return command ? { name: command.name, text: slash[2] ?? '', source: command.source } : null;
}

function runPattermCommand(name: string, text: string): void {
  if (ended.value && (!canRestart.value || (name !== 'restart' && name !== 'resume'))) return;
  if (name === 'new') {
    void startNewSession();
    return;
  }
  if (name === 'restart') {
    void restartSession(false);
    return;
  }
  if (name !== 'resume') return;
  resumeQuery.value = text.trim();
  resumeOpen.value = true;
}

// Embedded owners such as the assistant replace their own session. Workspace
// agents replace an idle tab or open the new session beside a working one.
async function startNewSession(): Promise<void> {
  const projectId = props.projectId;
  if (startingNew || (!props.onNewSession && !projectId)) return;
  const token = generation;
  startingNew = true;
  error.value = '';
  try {
    if (props.onNewSession) {
      await props.onNewSession(props.processId);
      return;
    }
    if (!projectId) return;
    const result = await agentWrite('new', { process_id: props.processId, project_id: projectId });
    // The desktop app's IPC answers with the TypeScript server's shape.
    if (typeof result?.session_id === 'string') props.onLaunched?.(result.session_id);
  } catch (cause) {
    if (token === generation) error.value = cause instanceof Error ? cause.message : String(cause);
  } finally {
    startingNew = false;
  }
}

// Resumes this conversation in a new process, which replaces this tab. The
// composer refuses mid-turn; the palette confirms first and forces it.
async function restartSession(force: boolean): Promise<void> {
  if (restarting.value || (!props.onRestartSession && !props.projectId)) return;
  const token = generation;
  restarting.value = true;
  error.value = '';
  try {
    if (window.patterm.runtime === 'browser' && !controlling.value) {
      await takeControl();
      if (token !== generation) return;
      if (!controlling.value) throw new Error('Take control of this agent before restarting it.');
    }
    if (props.onRestartSession) {
      if (!force && !ended.value && streamStatus.value === 'working') throw new Error('This agent is still working. Wait for it to finish or use Restart in the assistant menu to confirm stopping it.');
      await props.onRestartSession(props.processId);
      if (token === generation) restartNeedsServer.value = false;
      return;
    }
    const projectId = props.projectId;
    if (!projectId) return;
    const result = await agentWrite('restart', { process_id: props.processId, project_id: projectId, ...(force ? { force: true } : {}) });
    if (token === generation) restartNeedsServer.value = false;
    if (typeof result?.session_id === 'string') props.onLaunched?.(result.session_id);
  } catch (cause) {
    if (token === generation) {
      error.value = cause instanceof Error ? cause.message : String(cause);
      restartNeedsServer.value = isOpenCodeVersionMismatch(error.value);
    }
  } finally {
    if (token === generation) restarting.value = false;
  }
}

// This click is deliberately separate from /restart: replacing the shared
// daemon can interrupt other agents, so ordinary recovery must never do it.
async function recoverOpenCode(): Promise<void> {
  if (restarting.value || !restartNeedsServer.value || !canRestart.value || !localProcess.value) return;
  const token = generation;
  restarting.value = true;
  try {
    if (window.patterm.runtime === 'browser' && !controlling.value) {
      await takeControl();
      if (token !== generation) return;
      if (!controlling.value) throw new Error('Take control of this agent before recovering it.');
    }
    // The desktop app's IPC serves this until cutover.
    if (window.patterm.runtime === 'desktop') await window.patterm.call('opencode_service_restart', {});
    else await harnessApi.restartOpenCode();
    if (token !== generation) return;
  } catch (cause) {
    if (token === generation) error.value = cause instanceof Error ? cause.message : String(cause);
    return;
  } finally {
    if (token === generation) restarting.value = false;
  }
  await restartSession(false);
}

function loadControls(): Promise<void> {
  if (stopped || ended.value) return Promise.resolve();
  if (controlsRead?.generation === generation) return controlsRead.promise;
  const token = generation;
  clearTimeout(controlsRetry);
  const promise = readControls(token).finally(() => {
    if (controlsRead?.promise !== promise) return;
    controlsRead = null;
    if (token !== generation || stopped || ended.value) return;
    // A snapshot arriving during the read can name a newer revision. Wait for
    // this read to end before starting the next one, so replies cannot race.
    const wanted = wantedControls;
    wantedControls = null;
    if (wanted?.generation === token && wanted.revision !== controls.value.revision && !controlsError.value) return loadControls();
  });
  controlsRead = { generation: token, promise };
  return promise;
}

async function readControls(token: number): Promise<void> {
  controlsReadingFor = token;
  try {
    const result = await readAgentControls(props.processId);
    if (token !== generation || stopped || ended.value) return;
    controls.value = {
      selectors: Array.isArray(result.selectors) ? result.selectors : [],
      commands: Array.isArray(result.commands) ? result.commands : [],
      ...(typeof result.revision === 'string' ? { revision: result.revision } : {}),
      ...(normaliseGoalSupport(result.goals) ? { goals: normaliseGoalSupport(result.goals)! } : {}),
      ...(result.capabilities && typeof result.capabilities === 'object' ? { capabilities: result.capabilities } : {})
    };
    controlsError.value = '';
  } catch (cause) {
    if (token !== generation || stopped || ended.value) return;
    controlsError.value = `Controls unavailable: ${cause instanceof Error ? cause.message : String(cause)}`;
    controlsRetry = setTimeout(() => void loadControls(), 2_000);
  } finally {
    if (controlsReadingFor === token) controlsReadingFor = -1;
  }
}

// Goal mode's submission. It stays with the agent it was set for.
async function setGoal(objective: string): Promise<boolean> {
  const processId = props.processId;
  const token = generation;
  if (!canReply.value) return false;
  error.value = '';
  transcriptRef.value?.followEnd();
  try {
    await agentWrite('goal', { process_id: processId, action: 'set', objective });
  } catch (cause) {
    if (token === generation) error.value = cause instanceof Error ? cause.message : String(cause);
    return false;
  }
  if (token === generation) await refresh();
  return true;
}

function goalAction(action: Exclude<IntegratedGoalAction, 'set'>): void {
  void respond('goal', () => runMutation('goal', { process_id: props.processId, action }));
}

async function configure(selectorId: string, value: string): Promise<void> {
  const token = generation;
  const settled: { before: typeof controlsRead } = { before: null };
  await runMutation('configure', { process_id: props.processId, selector: selectorId, value }, () => { settled.before = controlsRead; });
  // A setter can alter other controls, or reject a requested value in favour
  // of a native default. Read back the actual state, only for this pane.
  if (token !== generation) return;
  // Capture at acknowledgement, not dispatch: another setter can start a read
  // while this mutation is pending. That read cannot confirm this result.
  if (settled.before && controlsRead === settled.before) await settled.before.promise;
  if (token === generation) await loadControls();
}

// Resolves whether the update succeeded. It stays with the agent it was made
// for, even if the pane switches agents meanwhile.
async function updateQueued(item: IntegratedQueuedMessage, action: 'steer' | 'cancel'): Promise<boolean> {
  const processId = props.processId;
  const token = generation;
  let updated = false;
  await respond(`queue:${item.id}`, async () => {
    error.value = '';
    try {
      await agentWrite('queue', { process_id: processId, message_id: item.id, action });
    } catch (cause) {
      if (token === generation) error.value = cause instanceof Error ? cause.message : String(cause);
      return;
    }
    updated = true;
    // A cancelled message never reaches the agent, so no native row will
    // replace its local copy. Strip any provider message-id prefix to match.
    if (action === 'cancel') {
      discardOutgoingMessage(processId, item.id);
      const prefix = controls.value.capabilities?.messageIdPrefix;
      if (prefix && item.id.startsWith(prefix)) discardOutgoingMessage(processId, item.id.slice(prefix.length));
      else if (!prefix && item.id.startsWith('msg_')) discardOutgoingMessage(processId, item.id.slice(4));
    }
    if (token === generation) await refresh();
  });
  return updated;
}

// Taking a queued message back cancels it natively, then puts its text in the
// composer. Text only: its files stay with the cancelled message.
async function editQueued(messageId: string): Promise<void> {
  const processId = props.processId;
  const item = queue.value.find((queued) => queued.id === messageId);
  if (!item || isResponding(`queue:${item.id}`)) return;
  if (await updateQueued(item, 'cancel')) restoreToDraft(processId, item.text);
}

function cancelQueued(messageId: string): void {
  const item = queue.value.find((queued) => queued.id === messageId);
  if (item && !isResponding(`queue:${item.id}`)) void updateQueued(item, 'cancel');
}

// Native evidence settles an unconfirmed held message; the refresh drops it.
async function checkHeldDelivery(item: IntegratedQueuedMessage): Promise<void> {
  await respond(`queue:${item.id}`, async () => {
    try {
      await readDelivery(props.processId, item.id);
      await refresh();
    } catch (cause) {
      error.value = cause instanceof Error ? cause.message : String(cause);
    }
  });
}

function openTask(task: IntegratedTask): void {
  openedTask.value = task;
}

function closeTask(): void {
  const id = openedTask.value?.id;
  openedTask.value = null;
  // Return focus to the row that opened the drawer, or to the shelf's toggle
  // when the list has closed.
  if (id) void nextTick(() => (document.querySelector<HTMLElement>(`[data-component="integrated-tasks"] [data-task-id="${CSS.escape(id)}"]`) ?? document.querySelector<HTMLElement>('[data-component="integrated-tasks"] [data-tasks-trigger]'))?.focus());
}

async function stopTask(taskId: string): Promise<void> {
  await respond(`task:${taskId}`, () => runMutation('task-stop', { process_id: props.processId, task_id: taskId }));
}

async function interrupt(): Promise<void> {
  await runMutation('interrupt', { process_id: props.processId });
}

// Palette actions for this conversation run here, through the same control
// checks and error display as the composer.
function handleWorkspaceRequest(request: WorkspaceRequest): boolean {
  if (request.kind !== 'integrated' || request.processId !== props.processId) return false;
  if (ended.value && (!canRestart.value || request.action !== 'restart')) return false;
  if (request.action === 'interrupt') void interrupt();
  else if (request.action === 'new') void startNewSession();
  else if (request.action === 'restart') void restartSession(true);
  else if (request.action === 'configure') void configure(request.selector, request.value);
  return true;
}

async function replyPermission(requestId: string, reply: 'once' | 'always' | 'reject'): Promise<void> {
  transcriptRef.value?.followEnd();
  const message = reply === 'reject' ? denyFeedback.value[requestId]?.trim() : '';
  await respond(requestId, () => runMutation('permission', { process_id: props.processId, request_id: requestId, reply, ...(message ? { message } : {}) }));
  answered.value = true;
}

// Inputs inside request cards read as rows, without a border until used.
const INLINE_INPUT_CLASS = 'block rounded-lg bg-transparent px-2 py-1.5 text-xs transition-colors placeholder:text-muted-foreground hover:bg-muted/40 focus:bg-muted/40 focus:outline-none';
// Within a thumb's reach on a phone.
const PERMISSION_BUTTON = 'h-7 px-2.5 max-sm:h-12 max-sm:rounded-xl max-sm:text-[15px]';

// A tool called without input has nothing worth showing.
function shownResources(resources: string[]): string[] {
  return resources.filter((resource) => resource !== '{}');
}

function patchLineClass(line: string): string {
  if (line.startsWith('+++') || line.startsWith('---')) return 'text-muted-foreground';
  if (line.startsWith('@@')) return 'text-primary';
  if (line.startsWith('+')) return 'text-diff-add';
  if (line.startsWith('-')) return 'text-diff-remove';
  return 'text-muted-foreground';
}

// A single answer is either a chosen option or your own text, so choosing one
// clears the other; your own text joins the chosen options of a multiple answer.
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

async function replyQuestion(request: IntegratedQuestionRequest): Promise<void> {
  const built = buildQuestionAnswers(request.questions, {
    multiple: questionAnswers.value,
    single: singleQuestionAnswers.value,
    custom: customQuestionAnswers.value
  });
  if (!built.ok) {
    error.value = built.error;
    return;
  }
  transcriptRef.value?.followEnd();
  await respond(request.id, () => runMutation('question', { process_id: props.processId, request_id: request.id, answers: built.answers }));
  answered.value = true;
}

function isResponding(id: string): boolean {
  return responding.value[id] === true;
}

// One reply per request: a second click while the first is awaiting is ignored
// instead of sending a duplicate native answer.
async function respond(id: string, action: () => Promise<void>): Promise<void> {
  if (responding.value[id]) return;
  responding.value = { ...responding.value, [id]: true };
  try {
    await action();
  } finally {
    if (responding.value[id]) {
      const next = { ...responding.value };
      delete next[id];
      responding.value = next;
    }
  }
}

// Keep in-progress typed answers for still-pending forms and seed native
// defaults so every rendered field has a value to bind.
function applyForms(next: IntegratedFormRequest[]): void {
  const answers: Record<string, Record<string, unknown>> = {};
  for (const form of next) {
    const seeded: Record<string, unknown> = { ...(formAnswers.value[form.id] ?? {}) };
    for (const field of form.fields) {
      if (seeded[field.key] === undefined && field.defaultValue !== undefined) seeded[field.key] = field.defaultValue;
    }
    answers[form.id] = seeded;
  }
  forms.value = next;
  formAnswers.value = answers;
  const errors: Record<string, string> = {};
  for (const [id, message] of Object.entries(formErrors.value)) if (answers[id]) errors[id] = message;
  formErrors.value = errors;
}

function activeFields(form: IntegratedFormRequest): IntegratedFormField[] {
  return form.fields.filter((field) => formFieldVisible(field, formAnswers.value[form.id] ?? {}, form.fields));
}

// A form made only of choices shows as questions; see formAsQuestions.
function formQuestions(form: IntegratedFormRequest): IntegratedQuestionRequest | null {
  return formAsQuestions(form, activeFields(form));
}

function chooseFormOption(form: IntegratedFormRequest, key: string, label: string, checked: boolean): void {
  const field = form.fields.find((item) => item.key === key);
  if (!field) return;
  const value = formOptionValue(field, label);
  if (field.type === 'multiselect') toggleMultiselect(form.id, key, value, checked);
  else setFormAnswer(form.id, key, value);
}

// Your own text is the single answer itself, or joins a multiple answer.
function setFormCustom(form: IntegratedFormRequest, key: string, text: string): void {
  const field = form.fields.find((item) => item.key === key);
  if (field) setFormAnswer(form.id, field.type === 'multiselect' ? `${key}:custom` : key, text);
}

function setFormAnswer(formId: string, key: string, value: unknown): void {
  formAnswers.value = { ...formAnswers.value, [formId]: { ...(formAnswers.value[formId] ?? {}), [key]: value } };
}

function multiselectValue(formId: string, key: string): string[] {
  const value = formAnswers.value[formId]?.[key];
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : [];
}

function toggleMultiselect(formId: string, key: string, option: string, checked: boolean): void {
  const current = multiselectValue(formId, key);
  setFormAnswer(formId, key, checked ? [...current, option] : current.filter((item) => item !== option));
}

function customValue(formId: string, key: string): string {
  const value = formAnswers.value[formId]?.[`${key}:custom`];
  return typeof value === 'string' ? value : '';
}

async function replyForm(form: IntegratedFormRequest): Promise<void> {
  const built = buildFormAnswer(form, formAnswers.value[form.id] ?? {});
  if (!built.ok) {
    formErrors.value = { ...formErrors.value, [form.id]: built.error };
    return;
  }
  formErrors.value = { ...formErrors.value, [form.id]: '' };
  transcriptRef.value?.followEnd();
  await respond(form.id, async () => {
    try {
      await agentWrite('form', { process_id: props.processId, form_id: form.id, answer: built.answer, action: 'accept' });
      answered.value = true;
      await refresh();
    } catch (cause) {
      formErrors.value = { ...formErrors.value, [form.id]: cause instanceof Error ? cause.message : String(cause) };
    }
  });
}

async function declineForm(form: IntegratedFormRequest): Promise<void> {
  formErrors.value = { ...formErrors.value, [form.id]: '' };
  await respond(form.id, async () => {
    try {
      await agentWrite('form', { process_id: props.processId, form_id: form.id, answer: {}, action: 'decline' });
      answered.value = true;
      await refresh();
    } catch (cause) {
      formErrors.value = { ...formErrors.value, [form.id]: cause instanceof Error ? cause.message : String(cause) };
    }
  });
}

async function takeControl(): Promise<void> {
  const processId = props.processId;
  const token = generation;
  error.value = '';
  await setSubscription(processId, true);
  if (token !== generation || stopped) return;
  try {
    const result = await window.patterm.terminalTakeControl?.({ process_id: processId }) as { error?: string } | undefined;
    if (result?.error) throw new Error(result.error);
  } catch (cause) {
    if (token === generation) error.value = cause instanceof Error ? cause.message : String(cause);
  }
}

type SnapshotLoader = () => Promise<Record<string, unknown>>;

// A conversation that arrived with a reply, or null when the reply has none.
function replySnapshot(reply: unknown): SnapshotLoader | null {
  const value = reply && typeof reply === 'object' ? reply as { snapshot?: unknown; snapshot_error?: unknown } : {};
  if (value.snapshot && typeof value.snapshot === 'object') return async () => value.snapshot as Record<string, unknown>;
  if (typeof value.snapshot_error === 'string') return async () => { throw new Error(value.snapshot_error as string); };
  return null;
}


async function runMutation<K extends AgentOperation>(operation: K, args: AgentOperations[K][0], settled?: () => void): Promise<void> {
  const token = generation;
  error.value = '';
  try {
    await agentWrite(operation, args).finally(settled);
    if (token !== generation) return;
    await refresh();
  } catch (cause) {
    if (token === generation) error.value = cause instanceof Error ? cause.message : String(cause);
  }
}

// Keep in-progress answers for still-pending questions and seed multi-select
// models so the checkbox bindings always have an array to update.
function applyQuestions(next: IntegratedQuestionRequest[]): void {
  const multiple: Record<string, string[]> = {};
  const single: Record<string, string> = {};
  const custom: Record<string, string> = {};
  for (const request of next) {
    for (const question of request.questions) {
      multiple[question.key] = questionAnswers.value[question.key] ?? [];
      single[question.key] = singleQuestionAnswers.value[question.key] ?? '';
      custom[question.key] = customQuestionAnswers.value[question.key] ?? '';
    }
  }
  questions.value = next;
  questionAnswers.value = multiple;
  singleQuestionAnswers.value = single;
  customQuestionAnswers.value = custom;
}

// Counts control events, so a subscribe reply read before a newer one
// doesn't overwrite it.
let controlEvents = 0;

function registerControlListener(): void {
  stopControlListener?.();
  stopControlListener = window.patterm.onTerminalControl?.((state) => {
    if (state.processId !== props.processId) return;
    controlEvents += 1;
    controlling.value = state.controlling;
  });
}

function registerConversationListener(): void {
  stopConversationListener?.();
  stopConversationListener = onConversationEvents(handleConversationEvents);
}

// Subscribe first, then take an authoritative snapshot. Events that arrive
// while any snapshot is in flight are buffered and applied afterwards only when
// their revision is newer than the snapshot boundary. On a switch this runs
// before the provider is known to stream, and that single snapshot decides.
async function startConversationStream(processId: string, force = false): Promise<void> {
  if (stopped || ended.value || !canSubscribe()) return;
  const token = generation;
  if (conversationProcess === processId && !force) return;
  if (conversationProcess && conversationProcess !== processId) await stopConversationStream();
  conversationProcess = processId;
  beginSnapshot();
  try {
    // The reply carries the first snapshot, so a switch takes one round trip.
    // The server may answer it after later requests, so its place is taken now.
    const request = ++refreshSequence;
    const controlSeen = controlEvents;
    const reply = await subscribeConversation(processId, true, true);
    if (token !== generation || conversationProcess !== processId) return;
    // A control event that arrived meanwhile is newer than the reply.
    if (typeof reply?.controlling === 'boolean' && controlEvents === controlSeen) controlling.value = reply.controlling;
    const snapshot = replySnapshot(reply);
    await (snapshot ? applySnapshot(snapshot, request) : refresh());
    if (token !== generation || conversationProcess !== processId) return;
  } catch (cause) {
    if (token === generation && conversationProcess === processId && !ended.value) {
      // A failed subscription must not freeze the pane; fall back to bounded
      // polling until a reconnect retries the stream.
      streamUnavailable = true;
      conversationProcess = null;
      refreshError.value = cause instanceof Error ? cause.message : String(cause);
      void poll();
    }
  } finally {
    endSnapshot();
  }
}

// A process switch clears the status in resetState. Falling back to polling
// keeps the status the last snapshot showed.
async function stopConversationStream(): Promise<void> {
  const previous = conversationProcess;
  conversationProcess = null;
  bufferedStreamEvents = [];
  cancelPendingAppends();
  streamRevision = -1;
  streamEpoch = null;
  if (previous) await subscribeConversation(previous, false);
}

function cancelPendingAppends(): void {
  if (appendFlushFrame !== null && typeof cancelAnimationFrame === 'function') {
    cancelAnimationFrame(appendFlushFrame);
  }
  appendFlushFrame = null;
  pendingAppendEvents = [];
}

function flushPendingAppends(): void {
  if (appendFlushFrame !== null && typeof cancelAnimationFrame === 'function') {
    cancelAnimationFrame(appendFlushFrame);
  }
  appendFlushFrame = null;
  if (!pendingAppendEvents.length) return;
  const queued = pendingAppendEvents;
  pendingAppendEvents = [];
  let next = messages.value;
  let index = 0;
  while (index < queued.length) {
    const first = queued[index]!;
    let delta = first.delta ?? '';
    let nextIndex = index + 1;
    while (
      nextIndex < queued.length
      && queued[nextIndex]!.id === first.id
      && queued[nextIndex]!.messageKind === first.messageKind
      && queued[nextIndex]!.parentId === first.parentId
    ) {
      delta += queued[nextIndex]!.delta ?? '';
      nextIndex += 1;
    }
    next = applyConversationStreamEvent(next, nextIndex === index + 1 ? first : { ...first, delta });
    index = nextIndex;
  }
  messages.value = next;
}

function beginSnapshot(): void {
  flushPendingAppends();
  snapshotDepth++;
}

function endSnapshot(): void {
  if (snapshotDepth > 0) snapshotDepth--;
  if (snapshotDepth > 0) return;
  const buffered = bufferedStreamEvents.sort((left, right) => left.revision - right.revision);
  bufferedStreamEvents = [];
  for (const event of buffered) applyStreamEvent(event);
  flushPendingAppends();
}

// Status as the indicator shows it: an agent waiting for permission or an
// answer is mid-turn, and its card shows what it needs. Unknown or missing status keeps
// what is shown rather than claiming the agent is idle.
function snapshotStatus(value: unknown): 'working' | 'error' | 'idle' | null {
  if (value === 'working' || value === 'thinking' || awaitingUser(value)) return 'working';
  if (value === 'error' || value === 'failed') return 'error';
  return value === 'idle' ? 'idle' : null;
}

// A batch with `resync` asks for the conversation again, as when Patterm's
// held prompts or code-mode approvals change; its events still apply by
// revision.
function handleConversationEvents(batch: AgentEventBatch): void {
  if (stopped || conversationProcess !== batch.processId || props.processId !== batch.processId) return;
  for (const event of batch.events) handleConversationEvent(event);
  if (batch.resync) {
    flushPendingAppends();
    void refresh();
  }
}

function handleConversationEvent(event: AgentStreamEvent): void {
  if (stopped || !event || conversationProcess !== event.processId || props.processId !== event.processId) return;
  if (snapshotDepth > 0) {
    bufferedStreamEvents.push(event);
    return;
  }
  applyStreamEvent(event);
}

function applyStreamEvent(event: AgentStreamEvent): void {
  if (conversationProcess !== event.processId || props.processId !== event.processId) return;
  // An event from another epoch counts revisions afresh: re-read, and the
  // snapshot sets the new count.
  if (event.epoch && streamEpoch && event.epoch !== streamEpoch) {
    flushPendingAppends();
    void refresh();
    return;
  }
  // Connection state is transport, not transcript content: it is not subject to
  // the snapshot revision boundary, and it must never inflate the native
  // revision domain that snapshots and deltas share.
  // A lost connection is not a failed turn: the server subscribes again.
  if (event.kind === 'reconnecting' || event.id === 'connection_error') {
    flushPendingAppends();
    streamStatus.value = 'reconnecting';
    if (event.id === 'connection_error') messages.value = applyConversationStreamEvent(messages.value, event);
    return;
  }
  // Patterm's held queue or code-mode permissions changed. Re-read the
  // snapshot without touching the native revision order.
  if (event.id === HELD_QUEUE_EVENT_ID || event.id === MCP_PERMISSION_EVENT_ID) {
    flushPendingAppends();
    void refresh();
    return;
  }
  if (!Number.isFinite(event.revision) || event.revision <= streamRevision) return;
  // A revision jump means events were missed (for example a dropped transport).
  // Apply what arrived, then re-read the authoritative snapshot to heal it.
  const gap = streamRevision >= 0 && event.revision > streamRevision + 1;
  streamRevision = event.revision;
  // Coalesce high-frequency append deltas per animation frame so streaming
  // renders at display refresh rate instead of re-rendering per token.
  if (event.kind === 'append' && !gap && typeof requestAnimationFrame === 'function') {
    pendingAppendEvents.push(event);
    if (appendFlushFrame === null) {
      appendFlushFrame = requestAnimationFrame(() => flushPendingAppends());
    }
    return;
  }
  flushPendingAppends();
  if (event.kind === 'replace' || event.kind === 'append' || event.kind === 'error') {
    messages.value = applyConversationStreamEvent(messages.value, event);
    if (event.kind === 'error') streamStatus.value = 'error';
    if (gap) void refresh();
    return;
  }
  if (event.kind === 'status' && event.status) {
    streamStatus.value = snapshotStatus(event.status) ?? '';
    statusDetail.value = event.status === 'error' || event.status === 'working' ? event.detail ?? '' : '';
    // Completion and interruption re-read the authoritative snapshot. A
    // permission or question arrives with a pending event, which re-reads it
    // already.
    if ((event.status !== 'working' && !awaitingUser(event.status)) || gap) void refresh();
    return;
  }
  if (event.kind === 'pending' || gap) void refresh();
}

async function setSubscription(processId: string | null, subscribed: boolean): Promise<void> {
  if (!processId || window.patterm.runtime !== 'browser') return;
  // Track the intended subscription synchronously, and clear it before awaiting
  // an unsubscribe. Acknowledgements are ordered by this sequence so an older
  // A-B-A reply cannot clobber the newest intent.
  const token = ++subscriptionSequence;
  if (subscribed) subscribedProcessId = processId;
  else if (subscribedProcessId === processId) subscribedProcessId = null;
  const controlSeen = controlEvents;
  try {
    const result = await subscribeControl(processId, subscribed);
    if (token !== subscriptionSequence || controlEvents !== controlSeen) return;
    if (subscribed && processId === props.processId && typeof result?.controlling === 'boolean') controlling.value = result.controlling;
  } catch { /* Terminal subscription only tracks browser control ownership. */ }
}
</script>
