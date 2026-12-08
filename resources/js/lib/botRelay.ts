import { reactive } from 'vue';
import { botsApi, typedApi } from '../api/client';
import type { BotMessage, BotPresence } from '../api/generated/bots';

// What reaches each bot besides the user: its session, voice call, Focus
// state, chat messages and live user-turn presence, kept current by the
// server's bot events. Mirrors app/Services/BotRelay.

export interface BotRelayState {
  bot_id: string;
  enabled: boolean;
  process_id: string | null;
  // available: voice is on and the bot runs a Codex profile.
  voice: { available: boolean; active: boolean };
  // allowed: the bot may use Focus mode at all.
  focus: { enabled: boolean; since: string | null; pending: number; allowed: boolean };
}

export interface BotRealtimeEvent {
  botId: string;
  method: string;
  params: Record<string, unknown>;
}

export type { BotMessage, BotPresence };

export const botStates = reactive<Record<string, BotRelayState>>({});
export const botPresences = reactive<Record<string, BotPresence>>({});
// Presence events seen per bot, so a snapshot read across a newer event
// doesn't put back what that event replaced.
const presenceEvents = new Map<string, number>();

const stateListeners = new Set<(state: BotRelayState) => void>();
const realtimeListeners = new Set<(event: BotRealtimeEvent) => void>();
const messageListeners = new Set<(message: BotMessage) => void>();
const messageUpdatedListeners = new Set<(message: BotMessage) => void>();
let listening = false;

export function isBotState(value: unknown): value is BotRelayState {
  const state = value as Partial<BotRelayState> | null;
  return Boolean(state) && typeof state === 'object' && typeof state!.bot_id === 'string' && 'process_id' in state! && typeof state!.voice === 'object' && typeof state!.focus === 'object';
}

function isBotMessage(value: unknown): value is BotMessage {
  const message = value as Partial<BotMessage> | null;
  return Boolean(message) && typeof message === 'object' && typeof message!.id === 'string' && typeof message!.botId === 'string';
}

function isBotPresence(value: unknown): value is BotPresence {
  const presence = value as Partial<BotPresence> | null;
  return Boolean(presence) && typeof presence === 'object' && typeof presence!.botId === 'string' && typeof presence!.active === 'boolean';
}

export function applyBotState(state: BotRelayState): void {
  botStates[state.bot_id] = state;
  for (const listener of stateListeners) listener(state);
}

export function startBotEvents(): void {
  if (listening) return;
  listening = true;
  window.patterm.onAssistantEvent((raw) => {
    const event = raw as {
      type?: string;
      state?: unknown;
      bot_id?: unknown;
      method?: unknown;
      params?: unknown;
      message?: unknown;
      presence?: unknown;
    };
    if (event.type === 'state' && isBotState(event.state)) applyBotState(event.state);
    else if (event.type === 'realtime' && typeof event.method === 'string' && typeof event.bot_id === 'string') {
      const params = event.params && typeof event.params === 'object' ? event.params as Record<string, unknown> : {};
      for (const listener of realtimeListeners) listener({ botId: event.bot_id, method: event.method, params });
    } else if (event.type === 'message' && isBotMessage(event.message)) {
      for (const listener of messageListeners) listener(event.message);
    } else if (event.type === 'message_updated' && isBotMessage(event.message)) {
      for (const listener of messageUpdatedListeners) listener(event.message);
    } else if (event.type === 'presence' && isBotPresence(event.presence)) {
      applyPresence(event.presence);
    }
  });
  // A backgrounded app can lose its socket while a voice call carries on
  // directly with OpenAI; catch up on whatever changed meanwhile.
  window.patterm.onConnectionChanged?.((state) => { if (state === 'connected') void refreshBotStates(); });
  void refreshBotStates();
}

function applyPresence(presence: BotPresence): void {
  presenceEvents.set(presence.botId, (presenceEvents.get(presence.botId) ?? 0) + 1);
  botPresences[presence.botId] = presence;
}

// Presence arrives only as events, and background turns send none, so an
// indicator whose closing event was missed while the socket was down would
// otherwise stay up through later background work. The server's snapshot
// puts it right; a bot it doesn't list, such as another host's, can't be
// confirmed and stops showing activity until its next event.
function applyPresenceSnapshot(presences: readonly BotPresence[], seen: ReadonlyMap<string, number>): void {
  const unchanged = (botId: string) => (presenceEvents.get(botId) ?? 0) === (seen.get(botId) ?? 0);
  const listed = new Set<string>();
  for (const presence of presences) {
    if (!isBotPresence(presence)) continue;
    listed.add(presence.botId);
    if (unchanged(presence.botId)) botPresences[presence.botId] = presence;
  }
  for (const [botId, presence] of Object.entries(botPresences)) {
    if (presence.active && !listed.has(botId) && unchanged(botId)) botPresences[botId] = { botId, active: false };
  }
}

export async function refreshBotStates(): Promise<void> {
  const seen = new Map(presenceEvents);
  const result = await botsApi.states();
  for (const state of result.bots) if (isBotState(state)) applyBotState(state);
  applyPresenceSnapshot(result.presences ?? [], seen);
}

export async function refreshBotState(botId: string): Promise<BotRelayState | null> {
  const state = await botsApi.state(botId);
  if (!isBotState(state)) return null;
  applyBotState(state);
  return state;
}

export function onBotState(listener: (state: BotRelayState) => void): () => void {
  stateListeners.add(listener);
  return () => { stateListeners.delete(listener); };
}

export function onBotRealtime(botId: string, listener: (event: BotRealtimeEvent) => void): () => void {
  const scoped = (event: BotRealtimeEvent) => { if (event.botId === botId) listener(event); };
  realtimeListeners.add(scoped);
  return () => { realtimeListeners.delete(scoped); };
}

export function onBotMessage(botId: string, listener: (message: BotMessage) => void): () => void {
  const scoped = (message: BotMessage) => { if (message.botId === botId) listener(message); };
  messageListeners.add(scoped);
  return () => { messageListeners.delete(scoped); };
}

export function onBotMessageUpdated(botId: string, listener: (message: BotMessage) => void): () => void {
  const scoped = (message: BotMessage) => { if (message.botId === botId) listener(message); };
  messageUpdatedListeners.add(scoped);
  return () => { messageUpdatedListeners.delete(scoped); };
}

// Turning focus off delivers everything held as one digest.
export async function setBotFocus(botId: string, enabled: boolean): Promise<void> {
  const state = typedApi()
    ? await botsApi.setFocus(botId, enabled)
    : await window.patterm.call('bot_set_focus_mode', { bot_id: botId, enabled }) as BotRelayState;
  if (isBotState(state)) applyBotState(state);
}
