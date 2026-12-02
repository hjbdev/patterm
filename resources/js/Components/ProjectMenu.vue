<template>
  <DropdownMenu>
    <DropdownMenuTrigger as-child>
      <Button variant="ghost" size="icon" :class="cn('h-7 w-7 shrink-0 rounded-tab text-muted-foreground', triggerClass)" :aria-label="`Actions for ${project.name}`" title="Project actions">
        <MoreHorizontal class="h-4 w-4" />
      </Button>
    </DropdownMenuTrigger>
    <DropdownMenuContent align="end" class="w-52">
      <DropdownMenuItem @select="openProjectRename(project)"><Pencil class="h-4 w-4" /><span>Rename…</span></DropdownMenuItem>
      <DropdownMenuItem @select="openProjectLogo(project)"><ImageIcon class="h-4 w-4" /><span>Change logo…</span></DropdownMenuItem>
      <DropdownMenuItem v-if="projectSnoozed(project)" @select="wakeProject(project.id)"><Sun class="h-4 w-4" /><span>Wake</span></DropdownMenuItem>
      <DropdownMenuItem v-else-if="canSnoozeProject(project)" @select="openProjectSnooze(project)"><SnoozeIcon class="h-4 w-4" /><span>Snooze…</span></DropdownMenuItem>
      <template v-if="project.kind !== 'personal'">
        <DropdownMenuSeparator />
        <DropdownMenuItem class="text-destructive focus:text-destructive" @select="openProjectRemove(project, liveAgents)"><Trash2 class="h-4 w-4" /><span>Remove…</span></DropdownMenuItem>
      </template>
    </DropdownMenuContent>
  </DropdownMenu>
</template>

<script setup lang="ts">
import { Image as ImageIcon, MoreHorizontal, Pencil, Sun, Trash2 } from 'lucide-vue-next';
import { cn } from '@/lib/utils';
import { openProjectLogo, openProjectRemove, openProjectRename } from '../Composables/useProjectActions';
import { canSnoozeProject, openProjectSnooze, wakeProject } from '../Composables/useProjectSnooze';
import { projectSnoozed } from '../lib/projectSnooze';
import SnoozeIcon from './SnoozeIcon.vue';
import { Button } from './ui/button';
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from './ui/dropdown-menu';
import type { ProjectSummary } from '../types';

withDefaults(defineProps<{ project: ProjectSummary; liveAgents?: number; triggerClass?: string }>(), { liveAgents: 0, triggerClass: '' });
</script>
