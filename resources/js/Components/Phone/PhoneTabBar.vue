<template>
  <!-- A phone's one bar: Threads, the bot you last talked to, Projects and
       the Library. Tapping the tab you're on goes to its top; in Bots it
       opens the bots to switch between. -->
  <nav aria-label="Primary" class="phone-tabs flex h-14 shrink-0 items-stretch bg-[#080808] px-1">
    <button
      v-for="tab in tabs"
      :key="tab.id"
      type="button"
      :data-phone-tab="tab.id"
      class="relative flex min-w-0 flex-1 flex-col items-center justify-center rounded-xl transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
      :class="current === tab.id ? 'text-foreground' : 'text-muted-foreground'"
      :aria-label="tab.label"
      :aria-current="current === tab.id ? 'page' : undefined"
      :aria-haspopup="tab.id === 'bots' && current === 'bots' ? 'dialog' : undefined"
      :aria-expanded="tab.id === 'bots' && current === 'bots' ? botsOpen : undefined"
      @click="select(tab.id)"
    >
      <span class="relative flex h-7 w-14 items-center justify-center rounded-full transition-colors duration-200" :class="current === tab.id && 'bg-white/[0.12]'">
        <BotAvatar v-if="tab.id === 'bots' && bot" :avatar="bot.bot.avatar" :size="22" />
        <component :is="tab.icon" v-else class="h-[21px] w-[21px]" :stroke-width="current === tab.id ? 2.2 : 1.8" aria-hidden="true" />
        <span v-if="tab.count" class="absolute -top-0.5 right-2.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-amber-400 px-1 text-[10px] font-semibold tabular-nums leading-none text-black ring-2 ring-[#080808]" aria-hidden="true">{{ tab.count }}</span>
        <span v-else-if="tab.dot" class="absolute -top-0.5 right-2.5 h-2 w-2 rounded-full bg-primary ring-2 ring-[#080808]" aria-hidden="true" />
      </span>
      <span class="mt-0.5 flex max-w-full items-center truncate px-0.5 text-[11px] leading-[14px]" :class="current === tab.id && 'font-medium'">
        <span class="truncate">{{ tab.name }}</span>
        <ChevronUp v-if="tab.id === 'bots' && current === 'bots'" class="-mr-1 ml-0.5 h-3 w-3 shrink-0 opacity-70" aria-hidden="true" />
      </span>
    </button>
  </nav>

  <Sheet v-model:open="botsOpen">
    <SheetContent side="bottom" hide-close class="flex max-h-[85dvh] flex-col gap-0 rounded-t-2xl p-0 pb-[env(safe-area-inset-bottom)]" @open-auto-focus="focusCurrentBot">
      <SheetHeader class="flex flex-row items-center justify-between px-4 pb-2 pt-3 text-left">
        <SheetTitle class="text-base">Switch bot</SheetTitle>
        <SheetDescription class="sr-only">Choose the bot the Bots tab opens.</SheetDescription>
        <SheetClose as-child>
          <Button variant="ghost" size="icon" class="h-9 w-9 shrink-0 text-muted-foreground" aria-label="Close"><X class="h-4 w-4" /></Button>
        </SheetClose>
      </SheetHeader>
      <div ref="sheetList" class="min-h-0 flex-1 overflow-y-auto px-1.5 pb-2">
        <BotList phone panel all />
        <div class="mx-3 my-2 border-t border-white/[0.06]" />
        <button type="button" class="flex min-h-12 w-full items-center gap-3 rounded-lg px-3 text-left text-[15px] text-muted-foreground transition-colors hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring" @click="manageBots">
          <Settings2 class="h-[18px] w-[18px] shrink-0" aria-hidden="true" />Manage bots
        </button>
      </div>
    </SheetContent>
  </Sheet>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { Bot as BotIcon, ChevronUp, Folders, Library, MessagesSquare, Settings2, X } from 'lucide-vue-next';
import BotAvatar from '../BotAvatar.vue';
import BotList from '../BotList.vue';
import { Button } from '../ui/button';
import { Sheet, SheetClose, SheetContent, SheetDescription, SheetHeader, SheetTitle } from '../ui/sheet';
import { useBots } from '../../Composables/useBots';
import { unreadUrgency } from '../../Composables/useNotifications';
import { useWorkbench } from '../../Composables/useWorkbench';
import { allAgents, listedProjects, projectShown } from '../../lib/allAgents';
import { botHomeProjectId, botShownIn } from '../../lib/bots';
import { phoneBotId, phoneTabFor, rememberPhoneBot, type PhoneTab } from '../../lib/phoneTabs';
import { projectOverviews } from '../../lib/projectOverview';
import { projectSnoozed } from '../../lib/projectSnooze';
import { readRecentProjectIds } from '../../lib/recentProjects';
import { useUpdates } from '../../lib/updates';

const route = useRoute();
const router = useRouter();
const { projects } = useWorkbench();
const { rows, uncounted } = useBots();

const current = computed(() => phoneTabFor(route, allAgents.active));
const listed = computed(() => listedProjects(projects.value));
const listedIds = computed(() => listed.value.map((project) => project.project.id));

// The project the Threads, Library and Bots tabs open in: the one you're in,
// or else the one you were in last.
const routeProjectId = computed(() => typeof route.params.projectId === 'string' && listedIds.value.includes(route.params.projectId) ? route.params.projectId : null);
const homeProjectId = computed(() => routeProjectId.value
  ?? readRecentProjectIds(globalThis.localStorage).find((id) => listedIds.value.includes(id))
  ?? listedIds.value[0]
  ?? null);

const botsOpen = ref(false);
const sheetList = ref<HTMLElement | null>(null);

// Opening a bot makes it the one the tab wears.
watch(() => route.name === 'bot' ? String(route.params.botId) : null, (botId) => {
  if (botId) rememberPhoneBot(botId);
  botsOpen.value = false;
}, { immediate: true });
const bot = computed(() => rows.value.find((row) => row.bot.id === phoneBotId.value) ?? rows.value[0] ?? null);

// Settings waits in the Library, so an update marks it.
const updates = useUpdates();
const updateAvailable = computed(() => updates.value?.status === 'available');
// Agents waiting on you in the projects Threads shows.
const waiting = computed(() => projectOverviews(listed.value, uncounted.value.sessions)
  .filter((overview) => !projectSnoozed(overview.project) && projectShown(allAgents, overview.project.id))
  .reduce((total, overview) => total + overview.waiting, 0));
// Another bot has a reply you haven't read.
const otherBotUnread = computed(() => rows.value.some((row) => row.bot.id !== bot.value?.bot.id && Boolean(unreadUrgency(row.session?.processId))));

const tabs = computed(() => {
  const botName = bot.value?.bot.name ?? 'Bots';
  return [
    { id: 'threads' as const, name: 'Threads', label: 'Threads', icon: MessagesSquare, count: waiting.value, dot: false },
    { id: 'bots' as const, name: botName, icon: BotIcon, count: 0, dot: otherBotUnread.value,
      label: current.value === 'bots' ? `Bots: ${botName}, switch bot` : `Bots: open ${botName}` },
    { id: 'projects' as const, name: 'Projects', label: 'Projects', icon: Folders, count: 0, dot: false },
    { id: 'library' as const, name: 'Library', label: updateAvailable.value ? 'Library, an update is available' : 'Library', icon: Library, count: 0, dot: updateAvailable.value }
  ];
});

function select(tab: PhoneTab): void {
  if (tab === current.value) {
    reselect(tab);
    return;
  }
  const projectId = homeProjectId.value;
  if (tab === 'projects' || !projectId) {
    void router.push({ name: 'projects' });
  } else if (tab === 'threads') {
    // The layout turns All agents on from the new entry's state. Forced, so
    // Threads gets its own entry even over the same project's list.
    void router.push({ name: 'project', params: { projectId }, state: { phoneThreads: true }, force: true });
  } else if (tab === 'library') {
    void router.push({ name: 'library', params: { projectId } });
  } else {
    const shown = bot.value;
    if (!shown) { botsOpen.value = true; return; }
    const besideProject = routeProjectId.value && botShownIn(shown.bot, routeProjectId.value) ? routeProjectId.value : botHomeProjectId(shown.bot, listedIds.value);
    void router.push(besideProject ? { name: 'bot', params: { projectId: besideProject, botId: shown.bot.id } } : { name: 'botLink', params: { botId: shown.bot.id } });
  }
}

// The tab you're on again: Bots opens the bots to switch between; the others
// go back to their first page, or to its top.
function reselect(tab: PhoneTab): void {
  if (tab === 'bots') {
    botsOpen.value = !botsOpen.value;
    return;
  }
  if (tab === 'projects' && route.name === 'project') {
    void router.push({ name: 'projects' });
    return;
  }
  if (tab === 'library' && route.name !== 'library' && homeProjectId.value) {
    void router.push({ name: 'library', params: { projectId: homeProjectId.value } });
    return;
  }
  document.querySelector<HTMLElement>('[data-phone-scroll]')?.scrollTo({ top: 0, behavior: 'smooth' });
}

function focusCurrentBot(event: Event): void {
  const current = sheetList.value?.querySelector<HTMLElement>('[aria-current="page"]');
  if (!current) return;
  event.preventDefault();
  current.focus();
}

function manageBots(): void {
  botsOpen.value = false;
  void router.push({ name: 'settings', query: { tab: 'bots' } });
}
</script>

<style scoped>
/* The bar stays put while a page slides in or out above it. */
.phone-tabs {
  view-transition-name: phone-tabs;
}
</style>
