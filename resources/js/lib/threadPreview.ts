import type { TranscriptMessage } from './integratedConversation';

// A short-lived, per-tab reload preview. Never hydrate the live conversation,
// outgoing queue, tools, approvals or controls from browser storage.
const KEY = 'patterm.thread-previews.v1';
const MAX_AGE = 10 * 60_000;
type Entry = { key: string; at: number; rows: TranscriptMessage[] };

function recent(): Entry[] {
  const value = JSON.parse(sessionStorage.getItem(KEY) ?? '[]');
  if (!Array.isArray(value)) return [];
  const now = Date.now();
  const fresh = value.filter(entry => entry && typeof entry.key === 'string'
    && Number.isFinite(entry.at) && entry.at <= now && now - entry.at < MAX_AGE
    && Array.isArray(entry.rows)).slice(0, 4);
  if (fresh.length !== value.length) sessionStorage.setItem(KEY, JSON.stringify(fresh));
  return fresh;
}

function textOnly(rows: TranscriptMessage[]): TranscriptMessage[] {
  return rows.slice(-12).flatMap(row => {
    if (!row || row.kind !== 'text' || (row.role !== 'assistant' && row.role !== 'user')
      || row.delivery || row.parentId || row.attachments?.length || row.redactionCount
      || typeof row.id !== 'string' || typeof row.text !== 'string' || !row.text
      || row.text.length > 16384 || row.id.length > 512) return [];
    return [{ id: row.id, role: row.role, kind: 'text', text: row.text }];
  });
}

export function previewRows(key: string): TranscriptMessage[] {
  if (!key) return [];
  try {
    const entries = recent();
    return textOnly(entries.find(entry => entry.key === key)?.rows ?? []);
  } catch { return []; }
}

export function savePreview(key: string, rows: TranscriptMessage[]): void {
  if (!key) return;
  try {
    const entries = recent().filter(entry => entry.key !== key);
    const text: TranscriptMessage[] = [];
    let left = 16384;
    for (const row of textOnly(rows).reverse()) {
      left -= JSON.stringify(row).length + 1;
      if (left < 0) break;
      text.unshift(row);
    }
    if (text.length) entries.unshift({ key, at: Date.now(), rows: text });
    sessionStorage.setItem(KEY, JSON.stringify(entries.slice(0, 4)));
  } catch { /* Storage is optional. */ }
}

export function clearPreviews(): void {
  try {
    sessionStorage.removeItem(KEY);
    sessionStorage.removeItem('patterm.rune.thread-previews.v1');
  } catch { /* Storage is optional. */ }
}
