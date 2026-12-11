import { ref } from 'vue';
import type { RouteLocationNormalizedLoaded } from 'vue-router';
import { ASSISTANT_BOT_ID } from './bots';

// A phone's bottom tab bar: Threads (every shown project's agents), Bots (the
// bot you last talked to), Projects, and the Library. An agent, a terminal or
// a new conversation opens over the bar, which steps aside for it.
export type PhoneTab = 'threads' | 'bots' | 'projects' | 'library';

const LIBRARY_PAGES = new Set(['library', 'worktrees', 'history', 'todos', 'scratchpads', 'media']);

// The tab a page belongs to, or null for a page that opens over the bar.
// A project's own list belongs to Projects; All agents is Threads.
export function phoneTabFor(route: Pick<RouteLocationNormalizedLoaded, 'name'>, allAgents: boolean): PhoneTab | null {
  const name = typeof route.name === 'string' ? route.name : '';
  if (name === 'bot') return 'bots';
  if (name === 'home' || name === 'projects') return 'projects';
  if (name === 'project') return allAgents ? 'threads' : 'projects';
  if (LIBRARY_PAGES.has(name)) return 'library';
  return null;
}

// The bot the Bots tab opens and wears, remembered on this device. The
// assistant until you pick another.
const BOT_KEY = 'patterm.phone.bot';
function readBot(): string {
  try {
    return localStorage.getItem(BOT_KEY) || ASSISTANT_BOT_ID;
  } catch {
    return ASSISTANT_BOT_ID;
  }
}
export const phoneBotId = ref(readBot());
export function rememberPhoneBot(botId: string): void {
  if (phoneBotId.value === botId) return;
  phoneBotId.value = botId;
  try {
    localStorage.setItem(BOT_KEY, botId);
  } catch {
    // Still remembered until the page reloads.
  }
}

// Whether a text field has focus, so the bar gives the keyboard and composer
// the bottom of the screen.
const TEXT_FIELD = 'textarea, [contenteditable=""], [contenteditable="true"], input:not([type="button"], [type="checkbox"], [type="radio"], [type="range"], [type="submit"], [type="file"], [type="color"])';
export const phoneTyping = ref(false);
if (typeof document !== 'undefined') {
  const update = () => {
    const element = document.activeElement;
    phoneTyping.value = element instanceof HTMLElement && element.matches(TEXT_FIELD);
  };
  document.addEventListener('focusin', update);
  // Focus moving between two fields passes through the body for a moment.
  document.addEventListener('focusout', () => { queueMicrotask(update); });
}

// Threads and a project's own list share the project's URL, so each history
// entry remembers which of the two it showed, and Back returns to the same one.
const THREADS_STATE = 'phoneThreads';
export function phoneThreadsEntry(): boolean {
  return history.state?.[THREADS_STATE] === true;
}
export function rememberPhoneThreads(threads: boolean): void {
  if (phoneThreadsEntry() !== threads) history.replaceState({ ...history.state, [THREADS_STATE]: threads }, '');
}
