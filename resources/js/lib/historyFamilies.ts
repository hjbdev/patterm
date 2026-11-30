import type { ConversationRecord } from '../types';

// An imported conversation in the history browser, placed in its family.
export interface HistoryThread extends ConversationRecord {
  nativeTitle?: string | null;
  parentConversationId: string | null;
  descendantCount: number;
  // A harness's own helper thread, such as Codex's Guardian approval reviews.
  threadRole: 'approval_review' | null;
}

// A thread with the subagents it started, as the sidebar nests them. Approval
// reviews fold into one line under the thread they judged.
export interface HistoryNode {
  thread: HistoryThread;
  children: HistoryNode[];
  reviews: HistoryThread[];
}

export interface HistoryFamiliesPage {
  conversations: HistoryThread[];
  descendants: HistoryThread[];
  total: number;
  hasMore: boolean;
}

// A search hit, with the family it sits in when it is a subagent's.
export interface HistorySearchHit extends ConversationRecord {
  root: { id: string; title: string | null } | null;
  threadRole?: HistoryThread['threadRole'];
  match?: { messageId: string | null; preview: string | null };
}

export function buildFamilies(roots: readonly HistoryThread[], descendants: readonly HistoryThread[]): HistoryNode[] {
  const nodes = new Map<string, HistoryNode>();
  const node = (thread: HistoryThread) => {
    let found = nodes.get(thread.id);
    if (!found) nodes.set(thread.id, found = { thread, children: [], reviews: [] });
    return found;
  };
  const top = roots.map(node);
  for (const thread of descendants) {
    const parent = thread.parentConversationId ? nodes.get(thread.parentConversationId) : undefined;
    if (!parent) continue;
    if (thread.threadRole === 'approval_review') parent.reviews.push(thread);
    else parent.children.push(node(thread));
  }
  return top;
}

// Agents below a node, not counting approval reviews.
export function subagentCount(node: HistoryNode): number {
  return node.children.reduce((total, child) => total + 1 + subagentCount(child), 0);
}

export function threadTitle(thread: Pick<ConversationRecord, 'title' | 'providerConversationId' | 'id'> & { threadRole?: HistoryThread['threadRole'] }): string {
  if (thread.threadRole === 'approval_review') return 'Approval review';
  const title = thread.title?.replace(/\s+/g, ' ').trim();
  return title || thread.providerConversationId || thread.id;
}

export function threadTime(thread: Pick<ConversationRecord, 'updatedAt' | 'importedAt'>): string {
  return thread.updatedAt ?? thread.importedAt;
}

const DAY_MS = 86_400_000;
function startOfDay(at: number): number {
  const date = new Date(at);
  date.setHours(0, 0, 0, 0);
  return date.getTime();
}

// The heading a time falls under: Today, Yesterday, a weekday this week, then
// Last week, then months, with the year once it isn't this one.
export function dayLabel(value: string, now = Date.now()): string {
  const at = Date.parse(value);
  if (Number.isNaN(at)) return 'Earlier';
  const today = startOfDay(now);
  if (at >= today) return 'Today';
  if (at >= today - DAY_MS) return 'Yesterday';
  if (at >= today - 6 * DAY_MS) return new Date(at).toLocaleDateString(undefined, { weekday: 'long' });
  if (at >= today - 13 * DAY_MS) return 'Last week';
  const date = new Date(at);
  return date.getFullYear() === new Date(now).getFullYear()
    ? date.toLocaleDateString(undefined, { month: 'long' })
    : date.toLocaleDateString(undefined, { month: 'long', year: 'numeric' });
}

export function groupByDay<T>(items: readonly T[], time: (item: T) => string, now = Date.now()): Array<{ label: string; items: T[] }> {
  const groups: Array<{ label: string; items: T[] }> = [];
  for (const item of items) {
    const label = dayLabel(time(item), now);
    const last = groups.at(-1);
    if (last?.label === label) last.items.push(item);
    else groups.push({ label, items: [item] });
  }
  return groups;
}

// A compact time for a row's corner: the clock today, the weekday this week,
// then the date.
export function shortTime(value: string, now = Date.now()): string {
  const at = Date.parse(value);
  if (Number.isNaN(at)) return '';
  const today = startOfDay(now);
  const date = new Date(at);
  if (at >= today) return date.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
  if (at >= today - 6 * DAY_MS) return date.toLocaleDateString(undefined, { weekday: 'short' });
  return date.getFullYear() === new Date(now).getFullYear()
    ? date.toLocaleDateString(undefined, { day: 'numeric', month: 'short' })
    : date.toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
}

// How long a thread ran, from its first to its last message.
export function threadDuration(thread: Pick<ConversationRecord, 'startedAt' | 'updatedAt'>): string {
  if (!thread.startedAt || !thread.updatedAt) return '';
  const minutes = Math.round((Date.parse(thread.updatedAt) - Date.parse(thread.startedAt)) / 60_000);
  if (!Number.isFinite(minutes) || minutes < 1) return '';
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} h ${minutes % 60 ? `${minutes % 60} min` : ''}`.trim();
  const days = Math.round(hours / 24);
  return `${days} ${days === 1 ? 'day' : 'days'}`;
}
