import { computed, ref, shallowRef, watch } from 'vue';
import type { Router } from 'vue-router';
import { toast } from 'vue-sonner';
import { startPushAvatars } from '../lib/pushAvatars';

export type NotificationUrgency = 'low' | 'normal' | 'high';

export interface NotificationRecord {
  id: string;
  project_id: string | null;
  process_id: string | null;
  session_id: string | null;
  // Who raised it: an agent's own notify_user or close request comes from mcp.
  source: 'mcp' | 'terminal' | 'integrated' | 'runtime' | 'system';
  kind: string;
  urgency: NotificationUrgency;
  delivery: 'in_app' | 'all';
  // Raised while its project was snoozed; older hosts omit it.
  held?: boolean;
  audience: 'user' | 'parent';
  title: string;
  body: string;
  occurrences: number;
  created_at: string;
  updated_at: string;
  read_at: string | null;
  resolved_at: string | null;
  url: string;
  project_name: string | null;
  process_name: string | null;
  host?: string;
}

interface Unread {
  process_id: string | null;
  project_id: string | null;
  count: number;
  urgency: NotificationUrgency;
  // Its project is snoozed; older hosts omit it.
  snoozed?: boolean;
  // The newest unread notification's body, such as a bot's reply; older hosts omit it.
  preview?: string | null;
}

export type NotificationChange =
  | { type: 'raised' | 'updated'; notification: NotificationRecord }
  | { type: 'read' | 'resolved'; ids: string[] }
  | { type: 'counts' }
  | { type: 'reset' }
  | { type: 'reconnected' };

const RANK: Record<NotificationUrgency, number> = { low: 0, normal: 1, high: 2 };
const PRESENCE_HEARTBEAT_MS = 30_000;

const unread = shallowRef<Unread[]>([]);
const toastsEnabled = ref(true);
// New notifications appear at the top of an open tray, so it replaces toasts.
const trayOpen = ref(false);
// Sonner calls onDismiss for toast.dismiss() as well as for the close button,
// so toasts we clear ourselves are listed here to keep them unread.
const quietDismissals = new Set<string | number>();
// Sonner dismisses a swiped toast from its pointerup handler, which runs
// between the window pointerup listeners below. A swipe only hides the
// toast; the close button, which dismisses on click, marks it read.
let releasingPointer = false;
let started = false;

// A page that shows a process without naming it in its route, such as a
// bot's, which is addressed by its bot ID.
const viewedProcess = ref<string | null>(null);

export function setViewedProcess(processId: string | null): void {
  viewedProcess.value = processId;
}

const unreadIndex = computed(() => {
  const byProcess = new Map<string, NotificationUrgency>();
  const previewByProcess = new Map<string, string>();
  const byProject = new Map<string, number>();
  let total = 0;
  let highest: NotificationUrgency | null = null;
  for (const row of unread.value) {
    if (row.process_id && !byProcess.has(row.process_id)) byProcess.set(row.process_id, row.urgency);
    if (row.process_id && row.preview && !previewByProcess.has(row.process_id)) previewByProcess.set(row.process_id, row.preview);
    if (row.project_id) byProject.set(row.project_id, (byProject.get(row.project_id) ?? 0) + row.count);
    if (!row.snoozed) {
      total += row.count;
      if (!highest || RANK[row.urgency] > RANK[highest]) highest = row.urgency;
    }
  }
  return { byProcess, previewByProcess, byProject, total, highest };
});

function dismissQuietly(id?: string): void {
  for (const shown of toast.getToasts()) if (id === undefined || shown.id === id) quietDismissals.add(shown.id);
  toast.dismiss(id);
}

// Highest unread urgency for a process, for the dot beside its tab.
export function unreadUrgency(processId: string | null | undefined): NotificationUrgency | null {
  if (!processId) return null;
  return unreadIndex.value.byProcess.get(processId) ?? null;
}

// The newest unread notification's text for a process, such as a bot's reply.
export function unreadPreview(processId: string | null | undefined): string | null {
  return processId ? unreadIndex.value.previewByProcess.get(processId) ?? null : null;
}

// Snoozed projects' notifications stay in the tray's list but out of its
// count, the window title, and the app badge.
export function totalUnread(): number {
  return unreadIndex.value.total;
}

// Any unread notification, snoozed projects' included, for Mark all read.
export function anyUnread(): boolean {
  return unread.value.length > 0;
}

export function highestUnread(): NotificationUrgency | null {
  return unreadIndex.value.highest;
}

export function projectUnread(projectId: string): number {
  return unreadIndex.value.byProject.get(projectId) ?? 0;
}

export function setNotificationTrayOpen(open: boolean): void {
  trayOpen.value = open;
  if (open) dismissQuietly();
}

export function setNotificationToasts(enabled: boolean): void {
  toastsEnabled.value = enabled;
}

// Installs the client side of notifications once: Sonner toasts, unread
// badges, presence reports, and read receipts for the process in view.
export function startNotifications(router: Router): void {
  if (started || !window.patterm?.onNotificationsChanged) return;
  started = true;
  const api = window.patterm;
  const shell = window.pattermShell;
  const baseTitle = document.title;

  const visible = () => document.visibilityState === 'visible';
  const focused = () => visible() && document.hasFocus();
  const route = () => router.currentRoute.value.path;
  // Only a process's own terminal counts as seeing its notification. Project
  // and system notifications link to pages that contain every tab.
  const inView = (notification: NotificationRecord) => {
    if (!notification.process_id || !focused()) return false;
    if (notification.process_id === viewedProcess.value) return true;
    const params = router.currentRoute.value.params ?? {};
    if (notification.session_id && params.sessionId === notification.session_id) return true;
    if (params.processId === notification.process_id) return true;
    // Qualified remote URLs encode `:` as `%3A`, while vue-router keeps `:` unencoded in `route.path`.
    // Query-targeted URLs (such as `/routines?run=...`) must match `fullPath`, never the bare page path.
    const resolved = typeof router.resolve === 'function' ? router.resolve(notification.url) : null;
    if (resolved ? resolved.fullPath !== resolved.path : notification.url.includes('?')) {
      const targetFullPath = resolved ? resolved.fullPath : decodeURIComponent(notification.url);
      return router.currentRoute.value.fullPath === targetFullPath;
    }
    const target = resolved ? resolved.path : decodeURIComponent(notification.url);
    return route() === target || route().startsWith(`${target}/`);
  };

  // Notification changes can arrive in bursts; coalesce reads into one in flight.
  let refreshing: Promise<void> | null = null;
  let again = false;
  function refresh(): Promise<void> {
    if (refreshing) { again = true; return refreshing; }
    refreshing = load().finally(() => {
      refreshing = null;
      if (again) { again = false; void refresh(); }
    });
    return refreshing;
  }

  async function load(): Promise<void> {
    const state = await api.notificationState().catch(() => null) as { unread?: Unread[] } | null;
    if (!state?.unread) return;
    unread.value = state.unread;
    const total = totalUnread();
    // Chrome prefixes an installed app's title with its name unless the title
    // starts with it, so the count goes after: "Patterm (7)".
    document.title = total ? `${baseTitle} (${total})` : baseTitle;
    const badge = navigator as Navigator & { setAppBadge?(count?: number): Promise<void>; clearAppBadge?(): Promise<void> };
    void (total ? badge.setAppBadge?.(total) : badge.clearAppBadge?.())?.catch(() => {});
    shell?.setBadge(total);
  }

  // The shell has no Web Push, so it shows the desktop notification the
  // server would push (NotificationDelivery): after the same delay, unless it
  // was read meanwhile or this window has the focus. Unlike the server, it
  // ignores focus in other clients.
  const desktopTimers = new Map<string, ReturnType<typeof setTimeout>>();
  function showOnDesktop(notification: NotificationRecord): void {
    if (!shell) return;
    cancelDesktop(notification.id);
    if (notification.delivery !== 'all' || notification.held) return;
    desktopTimers.set(notification.id, setTimeout(() => {
      desktopTimers.delete(notification.id);
      if (focused()) return;
      const { id, title, host, body, urgency, url } = notification;
      shell.notify({ id, title: host ? `${title} on ${host}` : title, body, urgency, url });
    }, notification.urgency === 'high' ? 0 : 5_000));
  }

  function cancelDesktop(id: string): void {
    clearTimeout(desktopTimers.get(id));
    desktopTimers.delete(id);
  }

  function markViewedRead(): void {
    if (!focused()) return;
    const { params } = router.currentRoute.value;
    if (viewedProcess.value) void api.notificationsRead({ process_id: viewedProcess.value }).catch(() => {});
    else if (typeof params.sessionId === 'string') void api.notificationsRead({ session_id: params.sessionId }).catch(() => {});
    else if (typeof params.processId === 'string') void api.notificationsRead({ process_id: params.processId }).catch(() => {});
  }

  function show(notification: NotificationRecord): void {
    // A snoozed project's notifications wait for its summary.
    if (!toastsEnabled.value || trayOpen.value || notification.held || notification.audience !== 'user' || RANK[notification.urgency] < RANK.normal) return;
    if (!visible() || notification.read_at || notification.resolved_at) return;
    if (inView(notification)) return;
    // A drag that starts on the close icon dismisses again on the click that
    // ends it, so a swiped toast ignores later dismissals.
    let swiped = false;
    toast(notification.title, {
      id: notification.id,
      ...(notification.body ? { description: notification.body } : {}),
      ...(notification.urgency === 'high' ? { duration: Infinity } : {}),
      closeButton: true,
      action: { label: 'Open', onClick: () => { void router.push(notification.url); } },
      onDismiss: () => {
        swiped ||= releasingPointer;
        if (quietDismissals.delete(notification.id) || swiped) return;
        void api.notificationsRead({ ids: [notification.id] }).catch(() => {});
      }
    });
  }

  function reportPresence(): void {
    void api.presenceUpdate({ visible: visible(), focused: focused(), route: route() }).catch(() => {});
  }

  api.onNotificationsChanged((raw) => {
    const change = raw as NotificationChange;
    if (change.type === 'raised') {
      show(change.notification);
      showOnDesktop(change.notification);
      if (inView(change.notification)) void api.notificationsRead({ ids: [change.notification.id] }).catch(() => {});
    } else if (change.type === 'read' || change.type === 'resolved') {
      for (const id of change.ids) {
        dismissQuietly(id);
        cancelDesktop(id);
      }
    }
    void refresh();
  });
  api.onNavigate?.((url) => { void router.push(url); });
  void api.notificationSettings().then((settings) => {
    if (settings && typeof settings === 'object' && 'toasts' in settings) toastsEnabled.value = Boolean(settings.toasts);
  }).catch(() => {});

  window.addEventListener('pointerup', () => { releasingPointer = true; }, true);
  window.addEventListener('pointerup', () => { releasingPointer = false; });
  window.addEventListener('pointercancel', () => { releasingPointer = false; });

  const onAttention = () => { reportPresence(); markViewedRead(); };
  document.addEventListener('visibilitychange', onAttention);
  window.addEventListener('focus', onAttention);
  window.addEventListener('blur', reportPresence);
  watch([() => router.currentRoute.value.fullPath, viewedProcess], onAttention);
  setInterval(() => { if (focused()) reportPresence(); }, PRESENCE_HEARTBEAT_MS);
  // Opening the app from a push notification lands here with the service
  // worker's target already in the URL.
  navigator.serviceWorker?.addEventListener('message', (event: MessageEvent) => {
    const data = event.data as { type?: string; url?: string } | null;
    if (data?.type === 'patterm:navigate' && typeof data.url === 'string') void router.push(data.url);
  });

  startPushAvatars();

  reportPresence();
  void refresh().then(markViewedRead);
}
