<template>
  <div class="flex h-full min-h-0 flex-col">
    <div class="flex h-11 shrink-0 items-center gap-1 pl-3.5 pr-1.5">
      <h2 class="min-w-0 flex-1 truncate text-[15px] font-semibold">Bots</h2>
      <Button variant="ghost" size="icon" class="h-8 w-8 rounded-lg text-muted-foreground hover:bg-white/[0.06]" title="Manage bots" aria-label="Manage bots" @click="manage">
        <Settings2 class="h-4 w-4" />
      </Button>
    </div>
    <div class="min-h-0 flex-1 overflow-y-auto overflow-x-hidden px-0.5 pb-2 [scrollbar-width:thin]">
      <BotList panel all :project-id="sidebar.projectId.value" />
      <div v-if="loaded && !rows.length" class="flex flex-col items-center gap-3 px-6 py-12 text-center">
        <BotIcon class="h-7 w-7 text-muted-foreground" aria-hidden="true" />
        <p class="text-[14px] text-muted-foreground">No bots are on</p>
        <Button variant="outline" size="sm" @click="manage">Set up a bot</Button>
      </div>
    </div>
    <SidebarPanelFooter :placement="placement" />
  </div>
</template>

<script setup lang="ts">
import { useRouter } from 'vue-router';
import { Bot as BotIcon, Settings2 } from 'lucide-vue-next';
import { useBots } from '../../Composables/useBots';
import BotList from '../BotList.vue';
import { Button } from '../ui/button';
import { useSidebar } from './sidebarContext';
import SidebarPanelFooter from './SidebarPanelFooter.vue';

withDefaults(defineProps<{ placement?: 'docked' | 'drawer' | undefined }>(), { placement: 'docked' });
const router = useRouter();
const sidebar = useSidebar();
const { rows, loaded } = useBots();

function manage(): void {
  void router.push({ name: 'settings', query: { tab: 'bots' } });
}
</script>
