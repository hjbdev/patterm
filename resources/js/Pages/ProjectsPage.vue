<template>
  <div v-if="route.name === 'not-found'" class="p-5 text-sm">Page not found. <RouterLink class="underline" to="/projects">View projects</RouterLink></div>
  <div v-else-if="redirectingHome" class="h-dvh bg-[#080808]" />
  <div v-else class="flex h-dvh min-h-0 flex-col overflow-hidden bg-[#080808] text-foreground">
    <header v-if="!mobile" data-titlebar class="flex h-12 shrink-0 items-center gap-2 px-3">
      <div class="min-w-0 pl-1">
        <h1 class="text-[16px] font-semibold tracking-[-0.01em]">Projects</h1>
      </div>
      <div class="ml-auto flex shrink-0 items-center gap-1">
        <Button variant="ghost" size="sm" class="h-9 gap-2 rounded-lg px-2.5 text-[14px] text-muted-foreground hover:bg-white/[0.06] hover:text-foreground" aria-label="Search or jump to" @click="openCommandPalette">
          <Search class="h-[18px] w-[18px]" /><span class="hidden sm:inline">Search…</span><kbd class="hidden rounded border border-white/10 px-1.5 text-[11px] sm:inline">Ctrl K</kbd>
        </Button>
        <NotificationTray trigger-class="h-9 w-9 rounded-lg hover:bg-white/[0.06] hover:text-foreground" />
        <Button variant="ghost" size="icon" class="hidden h-9 w-9 rounded-lg text-muted-foreground hover:bg-white/[0.06] hover:text-foreground sm:inline-flex" aria-label="Scheduled" title="Scheduled" @click="router.push({ name: 'routines' })">
          <CalendarClock class="h-[18px] w-[18px]" />
        </Button>
        <Button variant="ghost" size="icon" class="hidden h-9 w-9 rounded-lg text-muted-foreground hover:bg-white/[0.06] hover:text-foreground sm:inline-flex" aria-label="Usage" title="Usage" @click="router.push({ name: 'usage' })">
          <Gauge class="h-[18px] w-[18px]" />
        </Button>
        <Button variant="ghost" size="icon" class="hidden h-9 w-9 rounded-lg text-muted-foreground hover:bg-white/[0.06] hover:text-foreground sm:inline-flex" aria-label="Settings" title="Settings" @click="router.push({ name: 'settings' })">
          <Settings class="h-[18px] w-[18px]" />
        </Button>
        <NewProjectDialog @created="selectCreatedProject">
          <template #trigger>
            <Button variant="ghost" size="sm" class="ml-1 hidden h-9 gap-1.5 rounded-lg bg-white/[0.09] px-3 text-[13.5px] font-medium text-foreground hover:bg-white/[0.14] sm:inline-flex" aria-label="Add project" title="Add project">
              <Plus class="h-4 w-4" /><span>Add project</span>
            </Button>
          </template>
        </NewProjectDialog>
      </div>
    </header>

    <main class="mx-1.5 flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border-t border-white/5 bg-background" :class="mobile ? ['mt-1.5', !tabsShown && 'mb-1.5'] : 'mb-1.5'">
      <div class="min-w-0 flex-1 overflow-y-auto" :data-phone-scroll="mobile ? '' : undefined">
        <!-- A phone's controls scroll with the list, in one row; bots have a tab of their own. -->
        <div v-if="mobile" class="flex items-center px-1">
          <h1 class="min-w-0 flex-1 truncate pl-2.5 text-[15px] font-semibold">Projects</h1>
          <button type="button" :class="PHONE_ACTION" aria-label="Search or jump to" @click="openCommandPalette"><Search class="h-[19px] w-[19px]" /></button>
          <NotificationTray trigger-class="h-11 w-11 rounded-lg [&_svg]:h-[19px] [&_svg]:w-[19px]" />
          <NewProjectDialog @created="selectCreatedProject">
            <template #trigger>
              <button type="button" :class="[PHONE_ACTION, 'text-foreground']" aria-label="Add project"><Plus class="h-5 w-5" /></button>
            </template>
          </NewProjectDialog>
        </div>
        <div class="mx-auto w-full px-2 pb-4 pt-1 sm:max-w-[48rem] sm:px-6 sm:pb-10 sm:pt-8">
          <GetStarted placement="page" class="mb-4" />
          <div v-if="!mobile" class="mb-2"><BotList /></div>
          <ProjectOverviewList :overviews="overviews" :now="now" :loaded="loaded" :mobile="mobile" @open-project="pickProject" />
        </div>
      </div>
    </main>
    <PhoneTabBar v-if="tabsShown" />
  </div>
</template>

<script setup lang="ts">
import { computed, inject, onBeforeUnmount, ref, watch } from 'vue';
import { RouterLink } from 'vue-router';
import { CalendarClock, Gauge, Plus, Search, Settings } from 'lucide-vue-next';
import { useBots } from '../Composables/useBots';
import NewProjectDialog from '../Components/NewProjectDialog.vue';
import NotificationTray from '../Components/NotificationTray.vue';
import BotList from '../Components/BotList.vue';
import GetStarted from '../Components/GetStarted.vue';
import PhoneTabBar from '../Components/Phone/PhoneTabBar.vue';
import ProjectOverviewList from '../Components/ProjectOverviewList.vue';
import { Button } from '../Components/ui/button';
import { useWorkbench } from '../Composables/useWorkbench';
import { useWorkbenchNavigation } from '../Composables/useWorkbenchNavigation';
import { listedProjects } from '../lib/allAgents';
import { openCommandPaletteKey } from '../lib/commandPalette';
import { phoneLayout } from '../lib/phoneLayout';
import { phoneTyping } from '../lib/phoneTabs';
import { projectOverviews } from '../lib/projectOverview';
import { readRecentProjectIds } from '../lib/recentProjects';

const { projects, loaded, refresh } = useWorkbench();
const { route, router, pickProject } = useWorkbenchNavigation();
const openCommandPalette = inject(openCommandPaletteKey, () => {});
const mobile = phoneLayout;
// Projects is one of a phone's tabs, so its bar shows here too.
const tabsShown = computed(() => mobile.value && !phoneTyping.value && route.name !== 'not-found');
const PHONE_ACTION = 'relative flex h-11 w-11 shrink-0 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring';

// Relative times on this page show minutes at most.
const now = ref(Date.now());
const clock = setInterval(() => { now.value = Date.now(); }, 30_000);
onBeforeUnmount(() => clearInterval(clock));

// A bot's own sessions never count as the project's agents; its helpers do.
const { uncounted: botHidden } = useBots();
const overviews = computed(() => projectOverviews(projects.value, botHidden.value.sessions));
const listed = computed(() => listedProjects(projects.value));

// Opening `/` on desktop enters the workbench straight into the empty composer
// for the most recently visited project (or the first listed project).
const homeTargetId = computed(() => {
  if (!listed.value.length) return null;
  const recent = readRecentProjectIds(globalThis.localStorage).find((id) => listed.value.some((item) => item.project.id === id));
  return recent ?? listed.value[0]!.project.id;
});
const redirectingHome = computed(() => route.name === 'home' && !mobile.value && (!loaded.value || Boolean(homeTargetId.value)));

watch([() => route.name, mobile, loaded, homeTargetId], ([name, isMobile, isLoaded, targetId]) => {
  if (name === 'home' && !isMobile && isLoaded && targetId) {
    void router.replace({ name: 'project', params: { projectId: targetId } });
  }
}, { immediate: true });

async function selectCreatedProject(projectId: string): Promise<void> {
  await refresh();
  await pickProject(projectId);
}
</script>
