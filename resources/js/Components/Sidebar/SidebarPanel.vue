<template>
  <!-- What the sidebar shows for the mode chosen in the rail. -->
  <BotsPanel v-if="sidebarMode.mode === 'bots'" :placement="placement" />
  <ProjectHomePanel v-else-if="sidebarMode.mode === 'projects'" :placement="placement" />
  <SidebarList v-else :placement="placement" title="Threads" :bots="false" />
</template>

<script setup lang="ts">
import BotsPanel from './BotsPanel.vue';
import ProjectHomePanel from './ProjectHomePanel.vue';
import SidebarList from './SidebarList.vue';
import { sidebarMode } from './sidebarMode';

withDefaults(defineProps<{ placement?: 'docked' | 'drawer' | undefined }>(), { placement: 'docked' });
</script>
