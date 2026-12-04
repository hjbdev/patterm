import { computed, inject, provide, reactive, ref, shallowRef, watch, type InjectionKey } from 'vue';
import { useRouter } from 'vue-router';
import { toast } from 'vue-sonner';
import { buildFamilies, type HistoryFamiliesPage, type HistoryNode, type HistorySearchHit, type HistoryThread } from '../lib/historyFamilies';
import { topicCall, topicRead, useTopicRefresh } from '../lib/serverQuery';
import { historyApi, typedApi } from '../api/client';
import { isOpenCodeVersionMismatch } from '../../../app/Services/OpenCodeServiceErrors';
import { toastLaunchError } from '../lib/launchErrors';
import { useWorkbenchNavigation } from './useWorkbenchNavigation';

export type HistoryProvider = 'claude' | 'codex' | 'opencode' | 'agy';

const PAGE_SIZE = 40;
const SEARCH_DELAY_MS = 180;

// One list per window: the sidebar, the history page and the phone list all
// read the same families, so scrolling one keeps its place in the others.
const state = reactive({
  projectId: null as string | null,
  // The linked remote project reads use, when an explicit host names one.
  readProjectId: null as string | null,
  host: null as string | null,
  provider: null as HistoryProvider | null,
  total: 0,
  hasMore: true,
  loading: false,
  error: ''
});
const roots = shallowRef<HistoryThread[]>([]);
const descendants = shallowRef<HistoryThread[]>([]);
// Families whose subagents show, kept while the window is open.
const open = reactive(new Set<string>());
const query = ref('');
// Codex's Guardian approval reviews crowd out real threads, so search leaves
// them out unless asked.
const searchReviews = ref(false);
const hits = shallowRef<HistorySearchHit[]>([]);
const searching = ref(false);
let generation = 0;
let searchGeneration = 0;
let searchTimer: ReturnType<typeof setTimeout> | null = null;

function reset(projectId: string | null, readProjectId: string | null, host: string | null, provider: HistoryProvider | null): void {
  generation++;
  state.projectId = projectId;
  state.readProjectId = readProjectId;
  state.host = host;
  state.provider = provider;
  state.total = 0;
  state.hasMore = true;
  state.loading = false;
  state.error = '';
  roots.value = [];
  descendants.value = [];
}

// A paired host's families come from its tools; this host's from the API.
function readFamilies(projectId: string, provider: HistoryProvider | null, limit: number, offset: number): Promise<HistoryFamiliesPage> {
  const args = { project_id: projectId, ...(provider ? { provider } : {}), limit, offset };
  if (projectId.includes(':') && !typedApi()) return topicCall<HistoryFamiliesPage>('history', 'history_families', args);
  return topicRead('history', ['history_families', args], () => historyApi.families(projectId, { ...(provider ? { provider } : {}), limit, offset }));
}

async function loadMore(): Promise<void> {
  const projectId = state.readProjectId;
  if (!projectId || state.loading || !state.hasMore) return;
  const read = generation;
  state.loading = true;
  try {
    const page = await readFamilies(projectId, state.provider, PAGE_SIZE, roots.value.length);
    if (read !== generation) return;
    const known = new Set(roots.value.map((thread) => thread.id));
    roots.value = [...roots.value, ...page.conversations.filter((thread) => !known.has(thread.id))];
    descendants.value = [...descendants.value, ...page.descendants];
    state.total = page.total;
    state.hasMore = page.hasMore;
  } catch (caught) {
    if (read === generation) state.error = caught instanceof Error ? caught.message : 'Could not load conversation history';
  } finally {
    if (read === generation) state.loading = false;
  }
}

// New imports land at the top: read again as many families as are shown.
async function refresh(): Promise<void> {
  const projectId = state.readProjectId;
  if (!projectId) return;
  const read = ++generation;
  // The refresh supersedes a page still being read and stands in for it
  // until its own page lands, so no page is read alongside it.
  state.loading = true;
  try {
    const page = await readFamilies(projectId, state.provider, Math.min(100, Math.max(PAGE_SIZE, roots.value.length)), 0);
    if (read !== generation) return;
    roots.value = page.conversations;
    descendants.value = page.descendants;
    state.total = page.total;
    state.hasMore = page.hasMore;
  } catch {
    // The next import or scroll tries again; keep what is shown.
  } finally {
    if (read === generation) state.loading = false;
  }
}

function runSearch(): void {
  if (searchTimer) clearTimeout(searchTimer);
  const text = query.value.trim();
  const read = ++searchGeneration;
  const projectId = state.readProjectId;
  if (!text || !projectId) {
    hits.value = [];
    searching.value = false;
    return;
  }
  searching.value = true;
  searchTimer = setTimeout(async () => {
    try {
      const input = {
        query: text,
        ...(state.provider ? { provider: state.provider } : {}),
        include_duplicates: false,
        include_approval_reviews: searchReviews.value,
        limit: 40
      };
      const result: { conversations?: HistorySearchHit[] } = projectId.includes(':') && !typedApi()
        ? await window.patterm.call('history_search', { ...input, project_id: projectId }) as { conversations?: HistorySearchHit[] }
        : await historyApi.search(projectId, input);
      if (read === searchGeneration) hits.value = result.conversations ?? [];
    } catch {
      if (read === searchGeneration) hits.value = [];
    } finally {
      if (read === searchGeneration) searching.value = false;
    }
  }, SEARCH_DELAY_MS);
}
watch([query, searchReviews, () => state.provider], runSearch);

export function useHistoryFamilies(projectId: () => string | null, readProjectId: () => string | null = projectId, host: () => string | null = () => null) {
  const router = useRouter();
  const { selectLaunchedAgent } = useWorkbenchNavigation();
  watch([projectId, readProjectId, host], ([id, readId, selectedHost]) => {
    if (id === state.projectId && readId === state.readProjectId && selectedHost === state.host && (roots.value.length || state.loading)) return;
    reset(id, readId, selectedHost, state.provider);
    query.value = '';
    void loadMore();
  }, { immediate: true });
  useTopicRefresh(['history'], () => void refresh());

  const families = computed<HistoryNode[]>(() => buildFamilies(roots.value, descendants.value));
  const threads = computed(() => new Map([...roots.value, ...descendants.value].map((thread) => [thread.id, thread])));

  function setProvider(provider: HistoryProvider | null): void {
    if (provider === state.provider) return;
    reset(state.projectId, state.readProjectId, state.host, provider);
    void loadMore();
  }

  function toggle(id: string, next = !open.has(id)): void {
    if (next) open.add(id);
    else open.delete(id);
  }

  // Opens the families above a thread, so the selected row is in view.
  function reveal(id: string): void {
    for (let at = threads.value.get(id)?.parentConversationId; at; at = threads.value.get(at)?.parentConversationId) open.add(at);
  }

  function select(id: string, messageId?: string | null): void {
    if (!state.projectId) return;
    reveal(id);
    void router.push({
      name: 'history',
      params: { projectId: state.projectId },
      query: { conversation: id, ...(messageId ? { message: messageId } : {}), ...(state.host ? { host: state.host } : {}) }
    });
  }

  const resuming = ref<string | null>(null);
  async function resume(thread: Pick<HistoryThread, 'id' | 'projectId'>): Promise<void> {
    const projectId = state.readProjectId;
    if (!projectId || resuming.value) return;
    resuming.value = thread.id;
    try {
      const args = { conversation_id: thread.id, project_id: projectId };
      // A paired host's conversation resumes on that host; this host's
      // resumes over whichever transport its page advertises.
      const result = projectId.includes(':') && !typedApi()
        ? await window.patterm.call('history_resume', args) as { session_id?: unknown }
        : await historyApi.resume(args);
      if (typeof result?.session_id === 'string') await selectLaunchedAgent(result.session_id);
    } catch (cause) {
      const message = cause instanceof Error ? cause.message : String(cause);
      const remote = thread.id.includes(':') || Boolean(projectId.includes(':'));
      if (isOpenCodeVersionMismatch(message) && !remote) toastLaunchError(cause, message, () => void resume(thread));
      else toast.error('Could not resume the conversation', { description: message });
    } finally {
      resuming.value = null;
    }
  }

  return {
    families,
    threads,
    total: computed(() => state.total),
    hasMore: computed(() => state.hasMore),
    loading: computed(() => state.loading),
    error: computed(() => state.error),
    provider: computed(() => state.provider),
    setProvider,
    loadMore,
    open,
    toggle,
    reveal,
    select,
    resume,
    resuming,
    query,
    searchReviews,
    hits,
    searching
  };
}

export type HistoryFamilies = ReturnType<typeof useHistoryFamilies>;

export const historyFamiliesKey: InjectionKey<HistoryFamilies> = Symbol('historyFamilies');

// For a list and the rows inside it.
export function provideHistoryFamilies(projectId: () => string | null, readProjectId?: () => string | null, host?: () => string | null): HistoryFamilies {
  const families = readProjectId ? useHistoryFamilies(projectId, readProjectId, host) : useHistoryFamilies(projectId);
  provide(historyFamiliesKey, families);
  return families;
}

export function injectHistoryFamilies(): HistoryFamilies {
  const families = inject(historyFamiliesKey);
  if (!families) throw new Error('History families missing');
  return families;
}
