import { reactive, watch } from 'vue';

const HEIGHT_STORAGE_KEY = 'patterm.terminalDrawer.height';
const DEFAULT_HEIGHT = 280;
const MIN_HEIGHT = 160;
const MAX_HEIGHT = 640;

export function clampDrawerHeight(height: number): number {
  if (!Number.isFinite(height)) return DEFAULT_HEIGHT;
  return Math.max(MIN_HEIGHT, Math.min(MAX_HEIGHT, Math.round(height)));
}

function readStoredHeight(): number {
  try {
    const raw = globalThis.localStorage?.getItem(HEIGHT_STORAGE_KEY);
    return raw ? clampDrawerHeight(Number(raw)) : DEFAULT_HEIGHT;
  } catch {
    return DEFAULT_HEIGHT;
  }
}

export const terminalDrawer = reactive({
  open: false,
  activeProcessId: null as string | null,
  heightPx: readStoredHeight()
});

watch(() => terminalDrawer.heightPx, (value) => {
  try {
    globalThis.localStorage?.setItem(HEIGHT_STORAGE_KEY, String(clampDrawerHeight(value)));
  } catch {
    // Height still applies for the current session.
  }
});

export function openTerminalDrawer(processId?: string | null): void {
  terminalDrawer.open = true;
  if (processId !== undefined) terminalDrawer.activeProcessId = processId;
}

export function closeTerminalDrawer(): void {
  terminalDrawer.open = false;
}

export function toggleTerminalDrawer(): void {
  terminalDrawer.open = !terminalDrawer.open;
}

export function selectDrawerProcess(processId: string): void {
  terminalDrawer.activeProcessId = processId;
  terminalDrawer.open = true;
}

export function resetDrawerHeight(): void {
  terminalDrawer.heightPx = DEFAULT_HEIGHT;
}

export async function spawnDrawerShell(projectId: string, refresh: () => Promise<void>): Promise<string | null> {
  const result = await window.patterm.call('process_create', { project_id: projectId }) as { process_id?: string; pty_process_id?: string } | null;
  await refresh();
  const processId = typeof result?.process_id === 'string' ? result.process_id : null;
  openTerminalDrawer(processId ?? undefined);
  return processId;
}
