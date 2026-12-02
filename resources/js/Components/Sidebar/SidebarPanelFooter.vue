<template>
  <!-- The foot of the Bots and Projects lists, matching the agent list's. -->
  <div class="flex shrink-0 items-center gap-0.5 border-t border-white/[0.06] px-1 pt-2">
    <slot />
    <button
      type="button"
      class="flex h-8 items-center gap-1.5 rounded-tab px-2 text-[13.5px] text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
      :class="terminalDrawer.open && 'bg-primary/10 text-foreground'"
      title="Terminals (Ctrl+`)"
      aria-label="Toggle terminals drawer"
      :aria-pressed="terminalDrawer.open"
      @click="toggleTerminals"
    >
      <TerminalSquare class="h-4 w-4 shrink-0" aria-hidden="true" />
      <span>Terminals</span>
      <span v-if="sidebar.processes.value.length" class="tabular-nums text-[12px] opacity-75">{{ sidebar.processes.value.length }}</span>
    </button>
    <span class="flex-1" />
    <SidebarCollapseButton v-if="placement === 'docked'" />
  </div>
</template>

<script setup lang="ts">
import { TerminalSquare } from 'lucide-vue-next';
import { terminalDrawer } from '../../Composables/useTerminalDrawer';
import SidebarCollapseButton from './SidebarCollapseButton.vue';
import { useSidebar } from './sidebarContext';
import { useSidebarTerminals } from './sidebarTerminals';

withDefaults(defineProps<{ placement?: 'docked' | 'drawer' | undefined }>(), { placement: 'docked' });
const sidebar = useSidebar();
const toggleTerminals = useSidebarTerminals();
</script>
