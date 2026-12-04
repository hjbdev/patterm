import { onBeforeUnmount, onMounted, shallowRef, watch } from 'vue';
import type { NotificationChange } from '../Composables/useNotifications';
import { topicChanged, topicRead, useTopicRefresh } from './serverQuery';
import { secretsApi } from '../api/client';
import type { SaveSecret, SecretInjection, SecretKind, SecretUse, SecretValues, SessionSecrets } from '../api/generated/secrets';

// Values never reach the client.
export type { SecretInjection, SecretKind, SecretUse, SessionSecret, SessionSecrets } from '../api/generated/secrets';

export interface SecretDraft {
  name: string;
  kind: SecretKind;
  values: SecretValues | null;
  // How long new values last; ignored without them.
  lifetime_days: number;
  allowed_hosts: string[];
  uses: SecretUse[];
  injection: SecretInjection | null;
}

// Mirrors LIFETIME_DAYS in crates/patterm-server/src/secrets/mod.rs.
export const SECRET_LIFETIMES = [
  { days: 1, label: '1 day' }, { days: 7, label: '7 days' }, { days: 30, label: '30 days' }, { days: 90, label: '90 days' }, { days: 365, label: '1 year' }
] as const;

export const USE_LABELS: Record<SecretUse, string> = { proxy: 'Proxy', env: 'Commands', browser: 'Browser' };

// Write-only session secrets work for both local and paired-host agents;
// values stay in the agent's own host vault and never return to clients.
export function hasSecrets(processId: string | null | undefined): processId is string {
  return Boolean(processId);
}

export function useSessionSecrets(processId: () => string | null | undefined) {
  const state = shallowRef<SessionSecrets | null>(null);
  let reads = 0;
  const load = async () => {
    const id = processId();
    const read = ++reads;
    if (!hasSecrets(id)) { state.value = null; return; }
    try {
      // A paired host's agents keep using its tools until peer v3 (M7).
      const next = id.includes(':')
        ? await window.patterm.call('secret_session_list', { process_id: id }) as SessionSecrets
        : await topicRead('secrets', ['secret_session_list', id], () => secretsApi.list(id));
      if (read === reads) state.value = next;
    } catch {
      if (read === reads) state.value = null;
    }
  };
  useTopicRefresh(['secrets'], () => void load());
  // Paired hosts announce secret requests/settlements via streamed notifications
  // rather than the local `secrets` topic, so refresh remote agents on those.
  let unsubscribeNotifications: (() => void) | undefined;
  watch(processId, () => void load());
  onMounted(() => {
    void load();
    unsubscribeNotifications = window.patterm?.onNotificationsChanged?.((raw) => {
      const id = processId();
      if (!id || !id.includes(':')) return;
      const change = raw as NotificationChange;
      if (change.type === 'reconnected' || change.type === 'reset') {
        void load();
      } else if ((change.type === 'raised' || change.type === 'updated') && change.notification.process_id === id) {
        void load();
      } else if (change.type === 'resolved') {
        void load();
      }
    });
  });
  onBeforeUnmount(() => { unsubscribeNotifications?.(); });
  return state;
}

// Answering messages the agent, so a browser client sends it over its socket
// as the agent's controller. A paired host's agents keep using its tools.
export async function secretControl(operation: 'save', args: SaveSecret): Promise<unknown>;
export async function secretControl(operation: 'remove', args: { process_id: string; secret_id: string; note?: string }): Promise<unknown>;
export async function secretControl(operation: 'save' | 'remove', args: { process_id: string }): Promise<unknown> {
  const local = !args.process_id.includes(':') && window.patterm.socketCall;
  const result = local
    ? await local(`patterm:secrets:${operation}`, args)
    : await (window.patterm.integratedCall
      ? window.patterm.integratedCall(`secret_${operation}`, args)
      : window.patterm.call(`secret_${operation}`, args));
  topicChanged('secrets');
  return result;
}
