<template>
  <!-- Projects as rows with a status line, each with its right-click menu. -->
  <div role="list" class="space-y-px">
    <ProjectContextMenu
      v-for="overview in overviews"
      :key="overview.project.id"
      :project="overview.project"
      :live-agents="overview.agents.length"
      @new-conversation="emit('newConversation', $event)"
    >
      <div
        role="listitem"
        class="group/project relative flex items-center rounded-tab transition-colors"
        :class="[overview.project.id === activeId ? 'bg-primary/10' : 'hover:bg-muted/50', projectSnoozed(overview.project) && 'opacity-60']"
      >
        <button
          type="button"
          class="flex min-h-[50px] min-w-0 flex-1 items-center gap-3 rounded-tab py-2 pl-2 pr-1.5 text-left outline-none focus-visible:ring-1 focus-visible:ring-ring"
          :aria-current="overview.project.id === activeId ? 'true' : undefined"
          :aria-label="rowLabel(overview)"
          @click="emit('select', overview.project.id)"
          @pointerenter="prefetchProject(overview.project.id, Tier.Intent)"
          @focus="prefetchProject(overview.project.id, Tier.Intent)"
        >
          <ProjectStatusLogo :project="overview.project" :states="overview.agents.map((agent) => agent.state)" :size="26" />
          <span class="min-w-0 flex-1">
            <span class="flex min-w-0 items-center gap-1.5">
              <span class="truncate text-[14.5px] font-medium leading-5" :class="overview.project.id === activeId ? 'text-foreground' : 'text-foreground/90'">{{ overview.project.name }}</span>
              <SnoozeIcon v-if="projectSnoozed(overview.project)" class="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
              <HostBadge v-if="overview.project.host" :host="overview.project.host" />
            </span>
            <span class="mt-px block truncate text-[12.5px] leading-4 text-muted-foreground">
              <template v-if="overview.agents.length">
                <span v-if="overview.waiting" class="text-amber-300">{{ overview.waiting }} {{ overview.waiting === 1 ? 'needs' : 'need' }} you</span>
                <span v-if="overview.waiting && (overview.working || overview.idle)"> · </span>
                <span v-if="overview.working">{{ overview.working }} working</span>
                <span v-if="overview.working && overview.idle"> · </span>
                <span v-if="overview.idle">{{ overview.idle }} idle</span>
              </template>
              <template v-else-if="projectSnoozed(overview.project)">Snoozed</template>
              <template v-else-if="overview.lastActiveAt">Active {{ relativeTime(overview.lastActiveAt, now) }}</template>
              <span v-else class="font-mono text-[12px]">{{ displayPath(overview.project.path) }}</span>
            </span>
          </span>
          <span class="flex shrink-0 items-center gap-1.5 group-hover/project:hidden group-focus-within/project:hidden">
            <UnreadDot v-if="!overview.waiting" :urgency="projectUnread(overview.project.id) ? 'normal' : null" />
            <span v-if="overview.agents.length" class="min-w-4 text-right text-[12.5px] tabular-nums text-muted-foreground">{{ overview.agents.length }}</span>
          </span>
        </button>
        <!-- Hover actions replace the count, so resting rows stay quiet. -->
        <div class="absolute right-1 top-1/2 hidden -translate-y-1/2 items-center gap-0.5 group-hover/project:flex group-focus-within/project:flex">
          <Button
            variant="ghost"
            size="icon"
            class="h-6 w-6 rounded-tab text-muted-foreground [&_svg]:h-3.5 [&_svg]:w-3.5"
            :title="`New conversation in ${overview.project.name}`"
            :aria-label="`New conversation in ${overview.project.name}`"
            @click="emit('newConversation', overview.project.id)"
          >
            <Plus />
          </Button>
          <ProjectMenu :project="overview.project" :live-agents="overview.agents.length" trigger-class="h-6 w-6" />
        </div>
      </div>
    </ProjectContextMenu>
  </div>
</template>

<script setup lang="ts">
import { Plus } from 'lucide-vue-next';
import { projectUnread } from '../../Composables/useNotifications';
import { relativeTime } from '../../lib/format';
import { prefetchProject, Tier } from '../../lib/prefetch';
import { displayPath, type ProjectOverview } from '../../lib/projectOverview';
import { projectSnoozed } from '../../lib/projectSnooze';
import HostBadge from '../HostBadge.vue';
import ProjectContextMenu from '../ProjectContextMenu.vue';
import ProjectMenu from '../ProjectMenu.vue';
import ProjectStatusLogo from '../ProjectStatusLogo.vue';
import SnoozeIcon from '../SnoozeIcon.vue';
import UnreadDot from '../UnreadDot.vue';
import { Button } from '../ui/button';

defineProps<{ overviews: readonly ProjectOverview[]; activeId: string | null; now: number }>();
const emit = defineEmits<{ select: [projectId: string]; newConversation: [projectId: string] }>();

function rowLabel(overview: ProjectOverview): string {
  const states = [
    overview.waiting && `${overview.waiting} ${overview.waiting === 1 ? 'needs' : 'need'} you`,
    overview.working && `${overview.working} working`,
    overview.idle && `${overview.idle} idle`
  ].filter(Boolean);
  return [overview.project.name, projectSnoozed(overview.project) && 'snoozed', ...states].filter(Boolean).join(', ');
}
</script>
