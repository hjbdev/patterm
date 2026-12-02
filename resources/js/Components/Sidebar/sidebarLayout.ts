import { computed, reactive, watch, type ComputedRef } from 'vue';
import { useWindowSize } from '@vueuse/core';
import { touchScreen } from '../../lib/touch';

// How the sidebar sits on this device: collapsed to the rail or not, its
// width, and the overlays it opens on narrow windows and phones.
const COLLAPSED_KEY = 'patterm.sidebar.collapsed';
const WIDTH_KEY = 'patterm.sidebar.width';

// Resizable widths, in CSS pixels. Stored per device, like the session context panel.
export const SIDEBAR_WIDTH = { min: 236, max: 460, default: 304 } as const;

export function clampSidebarWidth(width: number): number {
  return Math.round(Math.min(SIDEBAR_WIDTH.max, Math.max(SIDEBAR_WIDTH.min, width)));
}

function storedWidth(): number {
  const width = Number(localStorage.getItem(WIDTH_KEY));
  return Number.isFinite(width) && width > 0 ? clampSidebarWidth(width) : SIDEBAR_WIDTH.default;
}

export const sidebarLayout = reactive({
  collapsed: localStorage.getItem(COLLAPSED_KEY) === '1',
  width: storedWidth(),
  // The sidebar over the workspace when the window is too narrow to dock it.
  drawerOpen: false
});

watch(() => sidebarLayout.collapsed, (collapsed) => localStorage.setItem(COLLAPSED_KEY, collapsed ? '1' : '0'));
watch(() => sidebarLayout.width, (width) => localStorage.setItem(WIDTH_KEY, String(width)));

// Whether the window is too narrow to dock the sidebar: it narrows to keep
// 720 px of workspace, then shows over the workspace once even its minimum
// width doesn't fit. A tablet keeps its list beside a narrower workspace.
export function useSidebarFit(): { fitWidth: ComputedRef<number>; narrow: ComputedRef<boolean> } {
  const { width } = useWindowSize();
  const fitWidth = computed(() => width.value - (touchScreen() ? 480 : 720));
  return { fitWidth, narrow: computed(() => fitWidth.value < SIDEBAR_WIDTH.min) };
}

// Shows the sidebar: docked again, or over the workspace when it can't dock.
export function showSidebar(narrow: boolean): void {
  if (narrow) sidebarLayout.drawerOpen = true;
  else sidebarLayout.collapsed = false;
}
