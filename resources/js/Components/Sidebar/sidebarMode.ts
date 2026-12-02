import { reactive, watch } from 'vue';
import { allAgents } from '../../lib/allAgents';

// What the desktop sidebar shows, chosen in the rail beside it: Threads, every
// shown project's agents; Bots; or Projects, the home of the project you're
// in. Remembered on this device.
export type SidebarMode = 'threads' | 'bots' | 'projects';

const STORAGE_KEY = 'patterm.sidebar.mode';

function read(): SidebarMode {
  try {
    const value = localStorage.getItem(STORAGE_KEY);
    if (value === 'threads' || value === 'bots' || value === 'projects') return value;
  } catch {
    // Falls back to what All agents was showing.
  }
  return allAgents.active ? 'threads' : 'projects';
}

export const sidebarMode = reactive<{ mode: SidebarMode }>({ mode: read() });
// The mode decides; All agents follows it.
if (sidebarMode.mode === 'threads') allAgents.active = true;
else if (sidebarMode.mode === 'projects') allAgents.active = false;

watch(() => sidebarMode.mode, (mode) => {
  try {
    localStorage.setItem(STORAGE_KEY, mode);
  } catch {
    // The choice still applies until the page reloads.
  }
});

// Threads is All agents, so the two stay in step: leaving All agents
// elsewhere, such as from the command palette or by opening a process in a
// project it hides, lands in that project's home.
watch(() => allAgents.active, (active) => {
  if (active && sidebarMode.mode === 'projects') sidebarMode.mode = 'threads';
  else if (!active && sidebarMode.mode === 'threads') sidebarMode.mode = 'projects';
});

export function setSidebarMode(mode: SidebarMode): void {
  sidebarMode.mode = mode;
  if (mode === 'threads') allAgents.active = true;
  else if (mode === 'projects') allAgents.active = false;
}
