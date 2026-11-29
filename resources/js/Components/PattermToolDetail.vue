<template>
  <div class="tool-patterm" data-component="patterm-tool-detail" :data-tool="view.toolName">
    <div v-for="(section, sectionIndex) in view.sections" :key="sectionIndex" class="tool-section tool-patterm-section">
      <!-- Memory notes: written, searched, read, or retired -->
      <template v-if="section.kind === 'memory-notes'">
        <div v-if="section.notes.length" class="tool-patterm-scroll divide-y divide-white/[0.04]">
          <div v-for="(note, noteIndex) in section.notes" :key="note.id ?? noteIndex" class="tool-patterm-note">
            <template v-if="note.text">
              <p
                class="min-w-0 whitespace-pre-wrap break-words leading-relaxed"
                :class="note.status === 'replaced' || note.status === 'forgotten' ? 'text-muted-foreground line-through' : 'text-foreground/90'"
              >{{ note.text }}</p>
              <p v-if="noteMeta(note)" class="mt-1 truncate text-[0.84em] text-muted-foreground/80">{{ noteMeta(note) }}</p>
            </template>
            <p v-else class="flex flex-wrap items-center gap-x-1.5 text-[0.86em] text-muted-foreground/80">
              <span v-if="note.id" class="font-mono line-through">{{ shortId(note.id) }}</span>
              <span>{{ note.replacedBy ? `replaced by ${shortId(note.replacedBy)}` : (note.status ?? 'retired') }}</span>
            </p>
          </div>
        </div>
        <p v-else-if="section.empty" class="tool-patterm-empty">{{ section.empty }}</p>
        <p v-if="section.footer" class="tool-patterm-footer">{{ section.footer }}</p>
      </template>

      <!-- Quiet single-line inline metadata strip -->
      <template v-else-if="section.kind === 'meta-strip'">
        <div class="tool-patterm-strip">
          <span v-if="section.label" class="text-muted-foreground/80">{{ section.label }}</span>
          <template v-for="(part, partIndex) in section.parts" :key="partIndex">
            <span v-if="partIndex > 0 && !part.processId && !section.parts[partIndex - 1]?.processId" class="text-muted-foreground/40" aria-hidden="true">·</span>
            <ProcessMention v-if="part.processId" :process-id="part.processId" />
            <span v-else-if="part.projectId !== undefined" class="text-muted-foreground">{{ projectLabel(part.projectId) }}</span>
            <a v-else-if="part.href" :href="part.href" target="_blank" rel="noopener noreferrer" class="text-muted-foreground underline decoration-muted-foreground/40 underline-offset-2 hover:text-foreground">{{ part.value ?? part.href }}</a>
            <span v-else :class="[part.mono ? 'font-mono text-[0.94em]' : '', toneClass(part.tone) || 'text-muted-foreground']">
              <template v-if="part.label">{{ part.label }} </template>{{ part.value }}
            </span>
          </template>
        </div>
      </template>

      <!-- Compact key-value fields (generic fallback & structured status) -->
      <template v-else-if="section.kind === 'fields'">
        <div v-if="section.label" class="tool-patterm-label">{{ section.label }}</div>
        <dl class="tool-patterm-fields">
          <template v-for="(item, itemIndex) in section.items" :key="itemIndex">
            <dt class="tool-patterm-key">{{ item.label }}</dt>
            <dd class="tool-patterm-val" :class="[item.mono ? 'font-mono text-[0.93em]' : '', toneClass(item.tone)]">
              <ProcessMention v-if="item.processId" :process-id="item.processId" />
              <span v-else-if="item.projectId !== undefined">{{ projectLabel(item.projectId) }}</span>
              <a v-else-if="item.href" :href="item.href" target="_blank" rel="noopener noreferrer" class="underline decoration-muted-foreground/40 underline-offset-2 hover:text-foreground">{{ item.value ?? item.href }}</a>
              <span v-else>{{ item.value }}</span>
            </dd>
          </template>
        </dl>
      </template>

      <!-- Readable prose, markdown, or monospace block -->
      <template v-else-if="section.kind === 'prose'">
        <div v-if="section.label" class="tool-patterm-label">{{ section.label }}</div>
        <pre v-if="section.mono" class="tool-output" :class="section.label ? 'pt-0.5' : ''">{{ section.text }}</pre>
        <div
          v-else-if="section.markdown"
          class="tool-patterm-markdown tool-patterm-scroll"
          :class="[section.muted ? 'text-muted-foreground' : 'text-foreground/90', toneClass(section.tone)]"
          v-html="renderPlainMarkdown(section.text)"
        />
        <p
          v-else
          class="tool-patterm-prose tool-patterm-scroll"
          :class="[section.muted ? 'text-muted-foreground' : 'text-foreground/90', toneClass(section.tone)]"
        >{{ section.text }}</p>
      </template>

      <!-- Quiet structured list -->
      <template v-else-if="section.kind === 'list'">
        <div v-if="section.label" class="tool-patterm-label">{{ section.label }}</div>
        <ul v-if="section.items.length" class="tool-patterm-scroll divide-y divide-white/[0.04]">
          <li v-for="(item, itemIndex) in section.items" :key="itemIndex" class="tool-patterm-list-row">
            <Check v-if="item.status === 'completed'" class="mt-0.5 size-[1em] shrink-0 text-muted-foreground" aria-hidden="true" />
            <Loader2 v-else-if="item.status === 'in_progress' || item.status === 'running'" class="mt-0.5 size-[1em] shrink-0 text-primary" aria-hidden="true" />
            <AlertCircle v-else-if="item.status === 'failed'" class="mt-0.5 size-[1em] shrink-0 text-destructive" aria-hidden="true" />
            <Circle v-else-if="item.status === 'pending'" class="mt-1 size-[0.75em] shrink-0 text-muted-foreground" aria-hidden="true" />
            <div class="min-w-0 flex-1">
              <div class="flex min-w-0 items-center gap-2">
                <ProcessMention v-if="item.processId" :process-id="item.processId" />
                <a
                  v-else-if="item.href"
                  :href="item.href"
                  target="_blank"
                  rel="noopener noreferrer"
                  class="min-w-0 truncate text-foreground/90 underline decoration-muted-foreground/40 underline-offset-2 hover:text-foreground"
                >{{ item.title }}</a>
                <span
                  v-else
                  class="min-w-0 truncate"
                  :class="item.status === 'completed' || item.status === 'archived' ? 'text-muted-foreground line-through' : 'text-foreground/90'"
                >{{ item.title }}</span>
                <span v-if="item.projectId !== undefined" class="shrink-0 text-[0.84em] text-muted-foreground/80">{{ projectLabel(item.projectId) }}</span>
                <span v-if="item.meta" class="ml-auto shrink-0 text-[0.84em] tabular-nums text-muted-foreground/80">{{ item.meta }}</span>
              </div>
              <p v-if="item.subtitle" class="mt-0.5 truncate text-[0.86em] text-muted-foreground/80">{{ item.subtitle }}</p>
            </div>
          </li>
        </ul>
        <p v-else-if="section.empty" class="tool-patterm-empty">{{ section.empty }}</p>
        <p v-if="section.footer" class="tool-patterm-footer">{{ section.footer }}</p>
      </template>

      <!-- Conversation turns -->
      <template v-else-if="section.kind === 'messages'">
        <div v-if="section.label" class="tool-patterm-label">{{ section.label }}</div>
        <div class="tool-patterm-scroll divide-y divide-white/[0.04]">
          <div v-for="(turn, turnIndex) in section.items" :key="turnIndex" class="tool-patterm-turn">
            <div class="mb-0.5 flex items-center gap-1.5 text-[0.82em] text-muted-foreground/80">
              <span class="capitalize">{{ turn.role }}</span>
              <span v-if="turn.title">· {{ turn.title }}</span>
            </div>
            <p class="whitespace-pre-wrap break-words leading-relaxed text-foreground/85">{{ turn.text }}</p>
          </div>
        </div>
        <p v-if="section.footer" class="tool-patterm-footer">{{ section.footer }}</p>
      </template>

      <!-- Inline status or warning notice -->
      <template v-else-if="section.kind === 'notice'">
        <p class="tool-patterm-notice" :class="toneClass(section.tone ?? 'muted')">{{ section.text }}</p>
      </template>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue';
import { AlertCircle, Check, Circle, Loader2 } from 'lucide-vue-next';
import ProcessMention from './ProcessMention.vue';
import { useWorkbench } from '../Composables/useWorkbench';
import { renderPlainMarkdown } from '../lib/markdown';
import type { PattermMemoryNote, PattermTone, PattermToolView } from '../lib/pattermToolDisplay';

defineProps<{ view: PattermToolView }>();

const { projects } = useWorkbench();
const projectNames = computed(() => new Map(projects.value.map((entry) => [entry.project.id, entry.project.name])));

function projectLabel(projectId: string | null): string {
  if (projectId === null) return 'Workspace';
  return projectNames.value.get(projectId) ?? projectId;
}

function noteMeta(note: PattermMemoryNote): string {
  const parts: string[] = [];
  if (note.importance) parts.push(note.importance);
  if (note.projectId !== undefined) parts.push(projectLabel(note.projectId));
  if (note.date) parts.push(note.date);
  if (note.author) parts.push(note.author);
  if (note.status && note.status !== 'active') parts.push(note.status);
  return parts.join(' · ');
}

function shortId(id: string): string {
  return id.length > 18 ? `${id.slice(0, 15)}…` : id;
}

function toneClass(tone: PattermTone | undefined): string {
  if (tone === 'destructive') return 'text-destructive';
  if (tone === 'warning') return 'text-warning';
  if (tone === 'success') return 'text-diff-add';
  if (tone === 'accent') return 'text-foreground';
  if (tone === 'muted') return 'text-muted-foreground';
  return '';
}
</script>
