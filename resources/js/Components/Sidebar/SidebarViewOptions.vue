<template>
  <!-- How the list shows its agents, the same in every project on this device. -->
  <DropdownMenu>
    <DropdownMenuTrigger as-child>
      <!-- With a label, the list's own heading opens it. -->
      <button v-if="label" type="button" :aria-label="`${label}: view options`" :class="cn('flex h-7 items-center gap-1 rounded-tab px-2 text-[13px] font-medium text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring data-[state=open]:bg-muted/50 data-[state=open]:text-foreground', triggerClass)">
        <span class="truncate">{{ label }}</span><HostBadge v-if="!sidebar.allAgents.value && sidebar.projectHost.value" :host="sidebar.projectHost.value" class="ml-0.5" /><ChevronDown class="h-3.5 w-3.5 shrink-0 opacity-60" aria-hidden="true" />
      </button>
      <button v-else type="button" aria-label="Sidebar view options" title="View options" :class="cn('flex h-8 w-8 shrink-0 items-center justify-center rounded-tab text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring', triggerClass)">
        <SlidersHorizontal class="h-4 w-4" aria-hidden="true" />
      </button>
    </DropdownMenuTrigger>
    <DropdownMenuContent :align="label ? 'start' : 'end'" class="w-64">
      <DropdownMenuCheckboxItem v-model="expansion.view.value.members" class="gap-2 text-[14px]" @select.prevent>
        <ListTree class="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />Show subagents
      </DropdownMenuCheckboxItem>
      <DropdownMenuCheckboxItem :model-value="groupingByStatus" class="gap-2 text-[14px]" @update:model-value="setGrouping('status', Boolean($event))" @select.prevent>
        <CircleDot class="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />Group by status
      </DropdownMenuCheckboxItem>
      <!-- One grouping at a time; with neither, All agents keeps the order you give it. -->
      <template v-if="sidebar.allAgents.value">
        <DropdownMenuCheckboxItem :model-value="expansion.view.value.groupByDay" class="gap-2 text-[14px]" @update:model-value="setGrouping('day', Boolean($event))" @select.prevent>
          <CalendarDays class="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />Group by day
        </DropdownMenuCheckboxItem>
        <!-- Within each day; off, a day's agents mix across projects. -->
        <DropdownMenuCheckboxItem v-if="expansion.view.value.groupByDay" v-model="expansion.view.value.groupByProject" class="gap-2 pl-8 text-[14px]" @select.prevent>
          <FolderKanban class="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />Then by project
        </DropdownMenuCheckboxItem>
      </template>
      <DropdownMenuCheckboxItem v-model="expansion.view.value.sortByActivity" class="gap-2 text-[14px]" @select.prevent>
        <ArrowDownWideNarrow class="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />Sort by recent activity
      </DropdownMenuCheckboxItem>
      <DropdownMenuCheckboxItem v-model="expansion.view.value.hideWorking" class="gap-2 text-[14px]" @select.prevent>
        <EyeOff class="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />Hide working
      </DropdownMenuCheckboxItem>
      <!-- Shared with the tab strip, which toggles it from the command palette. -->
      <DropdownMenuCheckboxItem :model-value="showSnoozed" class="gap-2 text-[14px]" @update:model-value="setShowSnoozed(Boolean($event))" @select.prevent>
        <Moon class="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />Show snoozed
      </DropdownMenuCheckboxItem>
      <!-- Shared with the tab strip too; bots' own conversations never list here. -->
      <DropdownMenuCheckboxItem :model-value="showBotAgents" class="gap-2 text-[14px]" @update:model-value="setShowBotAgents(Boolean($event))" @select.prevent>
        <Bot class="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />Show agents started by bots
      </DropdownMenuCheckboxItem>
      <template v-if="sidebar.allAgents.value">
        <DropdownMenuSeparator />
        <AllAgentsProjectsMenu />
      </template>
    </DropdownMenuContent>
  </DropdownMenu>
</template>

<script setup lang="ts">
import { computed } from 'vue';
import { ArrowDownWideNarrow, Bot, CalendarDays, ChevronDown, CircleDot, EyeOff, FolderKanban, ListTree, Moon, SlidersHorizontal } from 'lucide-vue-next';
import { setShowBotAgents, showBotAgents } from '../../Composables/useBots';
import { useSidebarExpansion } from '../../Composables/useSidebarExpansion';
import { setShowSnoozed, showSnoozed } from '../../Composables/useSnooze';
import AllAgentsProjectsMenu from '../AllAgentsProjectsMenu.vue';
import HostBadge from '../HostBadge.vue';
import { DropdownMenu, DropdownMenuCheckboxItem, DropdownMenuContent, DropdownMenuSeparator, DropdownMenuTrigger } from '../ui/dropdown-menu';
import { cn } from '@/lib/utils';
import { useSidebar } from './sidebarContext';

defineProps<{ label?: string; triggerClass?: string }>();
const sidebar = useSidebar();
const expansion = useSidebarExpansion(() => sidebar.expansionScope.value);
const groupingByStatus = computed(() => expansion.view.value.groupByStatus && !(sidebar.allAgents.value && expansion.view.value.groupByDay));

// Grouping by status and by day take turns.
function setGrouping(by: 'status' | 'day', on: boolean): void {
  const state = expansion.view.value;
  if (by === 'status') state.groupByStatus = on;
  else state.groupByDay = on;
  if (on) state[by === 'status' ? 'groupByDay' : 'groupByStatus'] = false;
}
</script>
