import { processesApi, statusLabelsApi } from '../api/client';
import type { StatusLabel, StatusLabelColor, StatusLabelSettings } from '../api/generated/statusLabels';
import { faceWash, facePalette } from './faces';
import { topicChanged, topicRead } from './serverQuery';

// Status labels: a short state pinned on an agent, such as "Waiting for
// review", configured in Settings › Status labels. A paired host's labels
// are read and edited there, through this server's relay.

export type { StatusLabel, StatusLabelColor, StatusLabelSettings };

// The face palette's hues and graphite, in the order pickers show them.
export const STATUS_LABEL_COLORS = ['red', 'orange', 'amber', 'yellow', 'lime', 'green', 'teal', 'cyan', 'sky', 'blue', 'indigo', 'violet', 'purple', 'pink', 'graphite'] as const satisfies readonly StatusLabelColor[];
// Fails to compile when the server adds a colour this list lacks.
const everyColor: Exclude<StatusLabelColor, (typeof STATUS_LABEL_COLORS)[number]> extends never ? true : never = true;
void everyColor;

export const STATUS_LABEL_LIMIT = 30;

export function readStatusLabels(host?: string | null): Promise<StatusLabelSettings> {
  if (host) return statusLabelsApi.list(host);
  return topicRead('settings', ['status_labels'], () => statusLabelsApi.list());
}

// Settings edits one label at a time, so the server applies each edit to the
// list as it is then, keeping labels agents added meanwhile.
export async function saveStatusLabel(label: { id: string | null; name: string; color: StatusLabelColor; description: string }, host?: string | null): Promise<StatusLabelSettings> {
  const saved = await statusLabelsApi.save(label, host);
  if (!host) topicChanged('settings');
  return saved;
}

export async function deleteStatusLabel(id: string, host?: string | null): Promise<StatusLabelSettings> {
  const saved = await statusLabelsApi.remove(id, host);
  if (!host) topicChanged('settings');
  return saved;
}

// Pins a label on an agent, by id, or clears it with null.
export async function setAgentStatus(processId: string, labelId: string | null): Promise<void> {
  await processesApi.setStatusLabel(processId, labelId);
}

// A pill's wash and a dot's fill in the label's colour.
export function statusLabelStyle(color: StatusLabelColor): { backgroundColor: string; borderColor: string; color: string } {
  const { background, border } = faceWash(color);
  return { backgroundColor: background, borderColor: border, color: color === 'graphite' ? 'hsl(var(--muted-foreground))' : facePalette(color).acc2 };
}

export function statusLabelDot(color: StatusLabelColor): string {
  return color === 'graphite' ? facePalette('graphite').top : facePalette(color).acc;
}
