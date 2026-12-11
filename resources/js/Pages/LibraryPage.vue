<template>
  <!-- A phone's Library: the project's pages first, then Patterm's app-wide
       destinations under a calm divider. A desktop opens the project's rows
       in the sidebar's Library menu. -->
  <div class="h-full min-h-0 overflow-y-auto" data-phone-scroll>
    <nav aria-label="Library" class="mx-auto w-full max-w-xl px-2 pb-[calc(1.5rem+env(safe-area-inset-bottom))] pt-px sm:px-6 sm:pt-6">
      <h1 v-if="!phoneLayout" class="mb-2 px-3 text-[14.5px] font-medium">Library</h1>
      <p v-else class="px-3 pb-1 pt-2 text-[11.5px] font-medium uppercase tracking-wider text-muted-foreground/70">Project</p>
      <LibraryRows />
      <PhoneTerminals v-if="phoneLayout" :row-class="ROW" :icon-class="ICON" :count-class="COUNT" />
      <template v-if="phoneLayout">
        <div class="mx-3 my-2 border-t border-white/[0.06]" />
        <p class="px-3 pb-1 pt-1 text-[11.5px] font-medium uppercase tracking-wider text-muted-foreground/70">Patterm</p>
        <RouterLink :to="{ name: 'routines' }" :class="ROW">
          <CalendarClock :class="ICON" />
          <span class="min-w-0 flex-1 truncate">Scheduled</span>
          <span v-if="routineCount" :class="COUNT">{{ routineCount }}</span>
        </RouterLink>
        <RouterLink :to="{ name: 'usage' }" :class="ROW">
          <Gauge :class="ICON" />
          <span class="min-w-0 flex-1 truncate">Usage</span>
        </RouterLink>
        <RouterLink :to="{ name: 'settings' }" :class="ROW">
          <Settings :class="ICON" />
          <span class="min-w-0 flex-1">
            <span class="block truncate">Settings</span>
            <span v-if="updateAvailable" :class="[DETAIL, 'flex items-center gap-1.5']"><span class="h-1.5 w-1.5 shrink-0 rounded-full bg-primary" aria-hidden="true" />Patterm {{ updates?.latest?.version }} available</span>
          </span>
        </RouterLink>
        <button v-if="onboarding.status.value?.dismissed" type="button" :class="ROW" @click="reopenGetStarted">
          <ListChecks :class="ICON" />
          <span class="min-w-0 flex-1 truncate">Get started</span>
        </button>
      </template>
    </nav>
  </div>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue';
import { RouterLink, useRoute, useRouter } from 'vue-router';
import { CalendarClock, Gauge, ListChecks, Settings } from 'lucide-vue-next';
import { useOnboarding } from '../Composables/useOnboarding';
import LibraryRows from '../Components/LibraryRows.vue';
import PhoneTerminals from '../Components/Phone/PhoneTerminals.vue';
import { phoneLayout } from '../lib/phoneLayout';
import { listAutomations, type AutomationRecord } from '../lib/automations';
import { useUpdates } from '../lib/updates';

const ROW = 'flex min-h-12 w-full items-center gap-3 rounded-lg px-3 py-1.5 text-left text-[15px] transition-colors hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring';
const ICON = 'h-[18px] w-[18px] shrink-0 text-muted-foreground';
const DETAIL = 'block truncate text-[13px] text-muted-foreground';
const COUNT = 'shrink-0 text-sm tabular-nums text-muted-foreground';

// How many automations are active.
const automations = ref<AutomationRecord[]>([]);
listAutomations().then((list) => { automations.value = list; }, () => undefined);
const routineCount = computed(() => automations.value.filter((item) => item.status === 'active').length);

const updates = useUpdates();
const updateAvailable = computed(() => updates.value?.status === 'available');

// Get started shows at the top of the project's list, so reopening it goes there.
const router = useRouter();
const route = useRoute();
const onboarding = useOnboarding();
function reopenGetStarted(): void {
  void onboarding.restore();
  void router.push({ name: 'project', params: { projectId: String(route.params.projectId) } });
}
</script>
