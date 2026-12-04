import { computed, onMounted, onScopeDispose, shallowRef, watch } from 'vue';
import { topicChanged, topicRead, useTopicRefresh } from './serverQuery';
import { updatesApi } from '../api/client';
import type { UpdateApplied, UpdateState } from '../api/generated/updates';

export type { UpdateState };

// One copy for the top bar's dot and Settings › About.
const state = shallowRef<UpdateState | null>(null);

let reads = 0;

// Cached until the next update announcement. A slower, older read never
// replaces a newer state.
async function load(): Promise<void> {
  const read = ++reads;
  try {
    const next = await topicRead('updates', ['settings_updates_get'], () => updatesApi.state());
    if (read === reads) state.value = next;
  }
  catch { /* A failed read keeps the last state; the next announcement retries. */ }
}

// A state this client just received outdates any read under way and the
// cached one.
function remember(next: UpdateState): void {
  reads++;
  topicChanged('updates');
  state.value = next;
}

export function useUpdates(host?: string | null) {
  if (!host) {
    useTopicRefresh(['updates'], () => void load());
    onMounted(() => { void load(); });
    return state;
  }
  const remoteState = shallowRef<UpdateState | null>(null);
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
  const loadRemote = async (): Promise<void> => {
    if (disposed) return;
    const read = ++remoteReads;
    pendingReads++;
    try {
      const next = await updatesApi.state(host);
      if (!disposed && read === remoteReads) remoteState.value = next;
    } catch { /* Handled by the panel's actions if offline. */ }
    finally { pendingReads--; }
  };
  const syncPoll = (value: UpdateState | null): void => {
    const active = !disposed && (value?.status === 'checking' || value?.status === 'installing');
    if (active && !timer) {
      timer = setInterval(() => { if (pendingReads === 0) void loadRemote(); }, 2000);
    } else if (!active) {
      clearPoll();
    }
  };
  watch(remoteState, syncPoll);
  onScopeDispose(() => {
    disposed = true;
    clearPoll();
  });
  onMounted(() => { void loadRemote(); });
  return computed({
    get: () => remoteState.value,
    set: (next: UpdateState | null) => {
      remoteReads++;
      remoteState.value = next;
    }
  });
}

export async function saveUpdateSettings(settings: UpdateState['settings'], host?: string | null): Promise<UpdateState> {
  if (host) return await updatesApi.updateSettings(settings, host);
  const next = await updatesApi.updateSettings(settings);
  remember(next);
  return next;
}

export async function checkForUpdates(host?: string | null): Promise<UpdateState> {
  if (host) return await updatesApi.check(host);
  const next = await updatesApi.check();
  remember(next);
  return next;
}

// Starts the installer for the version and package digest the owner confirmed.
// On the desktop the caller then quits Patterm; a server restarts itself.
export async function applyUpdate(version: string, sha256: string, host?: string | null): Promise<UpdateApplied> {
  if (host) return await updatesApi.apply(version, sha256, host);
  const result = await updatesApi.apply(version, sha256);
  remember(result.state);
  return result;
}
