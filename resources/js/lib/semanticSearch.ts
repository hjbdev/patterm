import { computed, onMounted, onScopeDispose, shallowRef, watch } from 'vue';
import { semanticApi, typedApi } from '../api/client';
import { topicChanged, topicRead, useTopicRefresh } from './serverQuery';

// Mirrors SemanticSearchState in app/Services/SemanticSearch/SemanticSearchService.ts.
// The TypeScript service has two index phases Rust doesn't, so the shared
// shape stays the wider one.
export interface SemanticSearchState {
  enabled: boolean;
  model: {
    label: string;
    quantization: string;
    bytes: number;
    license: string;
    modelCardUrl: string;
    dimensions: number;
    install:
      | { status: 'absent' }
      | { status: 'downloading'; receivedBytes: number; totalBytes: number }
      | { status: 'verifying' }
      | { status: 'installed' }
      | { status: 'error'; error: string };
  };
  index: {
    state: 'off' | 'starting' | 'loading' | 'indexing' | 'waiting' | 'idle' | 'schema_missing' | 'error';
    counts: { conversations: number; indexed: number; pending: number; failed: number; passages: number; lastError: string | null } | null;
    error: string | null;
  };
  threads: number;
}

const state = shallowRef<SemanticSearchState | null>(null);
let reads = 0;

// One transport: typed on a Rust local page, the legacy tool elsewhere. A
// paired host always goes through the legacy call so its own settings remain
// that host's; the Rust routes are owner-local and never relay.
const readState = async (host?: string | null): Promise<SemanticSearchState> =>
  !host && typedApi()
    ? await semanticApi.status()
    : await window.patterm.call('settings_semantic_search_get', {}, host ?? undefined) as SemanticSearchState;

const updateState = (enabled: boolean, host?: string | null): Promise<SemanticSearchState> =>
  !host && typedApi()
    ? semanticApi.update({ enabled })
    : window.patterm.call('settings_semantic_search_update', { enabled }, host ?? undefined) as Promise<SemanticSearchState>;

const installState = (host?: string | null): Promise<SemanticSearchState> =>
  !host && typedApi()
    ? semanticApi.install()
    : window.patterm.call('settings_semantic_search_install', {}, host ?? undefined) as Promise<SemanticSearchState>;

const cancelState = (host?: string | null): Promise<SemanticSearchState> =>
  !host && typedApi()
    ? semanticApi.cancel()
    : window.patterm.call('settings_semantic_search_cancel_install', {}, host ?? undefined) as Promise<SemanticSearchState>;

async function load(): Promise<void> {
  const read = ++reads;
  try {
    const next = await topicRead('semantic-search', ['settings_semantic_search_get'], () => readState());
    if (read === reads) state.value = next;
  } catch { /* The next announcement retries. */ }
}

// Polling bypasses the topic cache so progress is live.
async function poll(): Promise<void> {
  const read = ++reads;
  try {
    const next = await readState();
    if (read === reads) state.value = next;
  } catch { /* The panel keeps its last state until the next read succeeds. */ }
}

async function apply(next: Promise<SemanticSearchState>, host?: string | null): Promise<SemanticSearchState> {
  const value = await next;
  if (!host) {
    reads++;
    topicChanged('semantic-search');
    state.value = value;
  }
  return value;
}

function needsPoll(value: SemanticSearchState | null): boolean {
  if (!value) return false;
  if (value.model.install.status === 'downloading' || value.model.install.status === 'verifying') return true;
  return value.index.state === 'starting'
    || value.index.state === 'loading'
    || value.index.state === 'indexing'
    || value.index.state === 'waiting'
    || value.index.state === 'schema_missing';
}

export function useSemanticSearch(host?: string | null) {
  if (!host) {
    useTopicRefresh(['semantic-search'], () => void load());
    let timer: ReturnType<typeof setInterval> | null = null;
    let pending = false;
    let disposed = false;
    const clearPoll = (): void => {
      if (timer) {
        clearInterval(timer);
        timer = null;
      }
    };
    const refresh = async (): Promise<void> => {
      if (disposed || pending) return;
      pending = true;
      try {
        await poll();
      } finally {
        pending = false;
      }
    };
    const syncPoll = (value: SemanticSearchState | null): void => {
      // The TypeScript/Electron backend announces progress on the topic; only
      // the typed Rust page needs bounded polling.
      const active = !disposed && typedApi() && needsPoll(value);
      if (active && !timer) {
        timer = setInterval(() => void refresh(), 1500);
      } else if (!active) {
        clearPoll();
      }
    };
    watch(state, syncPoll);
    onScopeDispose(() => {
      disposed = true;
      clearPoll();
    });
    onMounted(() => { void load(); });
    return { state, refresh: load };
  }

  const remoteState = shallowRef<SemanticSearchState | null>(null);
  let remoteReads = 0;
  let pendingReads = 0;
  let disposed = false;
  let timer: ReturnType<typeof setInterval> | null = null;

  const clearPoll = (): void => {
    if (timer) {
      clearInterval(timer);
      timer = null;
    }
  };
  const refresh = async (): Promise<void> => {
    if (disposed) return;
    const read = ++remoteReads;
    pendingReads++;
    try {
      const next = await readState(host);
      if (!disposed && read === remoteReads) remoteState.value = next;
    } catch { /* The user can retry from the panel. */ }
    finally { pendingReads--; }
  };
  const syncPoll = (value: SemanticSearchState | null): void => {
    const active = !disposed && needsPoll(value);
    if (active && !timer) {
      timer = setInterval(() => { if (pendingReads === 0) void refresh(); }, 1500);
    } else if (!active) {
      clearPoll();
    }
  };
  watch(remoteState, syncPoll);
  onScopeDispose(() => {
    disposed = true;
    clearPoll();
  });
  return {
    state: computed({
      get: () => remoteState.value,
      set: (next: SemanticSearchState | null) => {
        remoteReads++;
        remoteState.value = next;
      }
    }),
    refresh
  };
}

export const setSemanticSearchEnabled = (enabled: boolean, host?: string | null): Promise<SemanticSearchState> =>
  apply(updateState(enabled, host), host);

export const installEmbeddingModel = (host?: string | null): Promise<SemanticSearchState> =>
  apply(installState(host), host);

export const cancelEmbeddingModelInstall = (host?: string | null): Promise<SemanticSearchState> =>
  apply(cancelState(host), host);

// Deferred on the Rust path; the panel hides these controls there.
export const rebuildSemanticIndex = async (host?: string | null): Promise<SemanticSearchState> => {
  if (!host && typedApi()) throw new Error('Rebuilding the semantic index is not available on this host yet.');
  return apply(window.patterm.call('settings_semantic_search_rebuild', {}, host ?? undefined) as Promise<SemanticSearchState>, host);
};

export const removeEmbeddingModel = async (host?: string | null): Promise<SemanticSearchState> => {
  if (!host && typedApi()) throw new Error('Removing the embedding model is not available on this host yet.');
  return apply(window.patterm.call('settings_semantic_search_remove', { confirmed: true }, host ?? undefined) as Promise<SemanticSearchState>, host);
};
