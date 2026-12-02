<template>
  <!-- Right-click on a project: the same actions as its ⋯ menu, plus a new
       conversation and whether it lists in Threads. -->
  <ContextMenu>
    <ContextMenuTrigger as-child><slot /></ContextMenuTrigger>
    <ContextMenuContent class="w-56">
      <ContextMenuItem @select="newConversation"><MessageSquarePlus class="h-4 w-4" /><span>New conversation</span></ContextMenuItem>
      <ContextMenuItem v-if="projectShown(allAgents, project.id)" @select="setProjectShown(allAgents, project.id, false)"><EyeOff class="h-4 w-4" /><span>Hide from Threads</span></ContextMenuItem>
      <ContextMenuItem v-else @select="setProjectShown(allAgents, project.id, true)"><Eye class="h-4 w-4" /><span>Show in Threads</span></ContextMenuItem>
      <ContextMenuSeparator />
      <ContextMenuItem @select="openProjectRename(project)"><Pencil class="h-4 w-4" /><span>Rename…</span></ContextMenuItem>
      <ContextMenuItem @select="openProjectLogo(project)"><ImageIcon class="h-4 w-4" /><span>Change logo…</span></ContextMenuItem>
      <ContextMenuItem v-if="projectSnoozed(project)" @select="wakeProject(project.id)"><Sun class="h-4 w-4" /><span>Wake</span></ContextMenuItem>
      <ContextMenuItem v-else-if="canSnoozeProject(project)" @select="openProjectSnooze(project)"><SnoozeIcon class="h-4 w-4" /><span>Snooze…</span></ContextMenuItem>
      <ContextMenuItem @select="copyPath"><Copy class="h-4 w-4" /><span>Copy path</span></ContextMenuItem>
      <template v-if="project.kind !== 'personal'">
        <ContextMenuSeparator />
        <ContextMenuItem class="text-destructive focus:text-destructive" @select="openProjectRemove(project, liveAgents)"><Trash2 class="h-4 w-4" /><span>Remove…</span></ContextMenuItem>
      </template>
    </ContextMenuContent>
  </ContextMenu>
</template>

<script setup lang="ts">
import { toast } from 'vue-sonner';
import { Copy, Eye, EyeOff, Image as ImageIcon, MessageSquarePlus, Pencil, Sun, Trash2 } from 'lucide-vue-next';
import { openProjectLogo, openProjectRemove, openProjectRename } from '../Composables/useProjectActions';
import { canSnoozeProject, openProjectSnooze, wakeProject } from '../Composables/useProjectSnooze';
import { allAgents, projectShown, setProjectShown } from '../lib/allAgents';
import { projectSnoozed } from '../lib/projectSnooze';
import SnoozeIcon from './SnoozeIcon.vue';
import { ContextMenu, ContextMenuContent, ContextMenuItem, ContextMenuSeparator, ContextMenuTrigger } from './ui/context-menu';
import type { ProjectSummary } from '../types';

const props = withDefaults(defineProps<{ project: ProjectSummary; liveAgents?: number }>(), { liveAgents: 0 });
const emit = defineEmits<{ newConversation: [projectId: string] }>();

function newConversation(): void {
  emit('newConversation', props.project.id);
}

async function copyPath(): Promise<void> {
  try {
    await navigator.clipboard.writeText(props.project.path);
    toast.success('Path copied');
  } catch {
    toast.error('Could not copy the path');
  }
}
</script>
