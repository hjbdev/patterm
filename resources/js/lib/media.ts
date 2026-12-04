import type { RouteLocationRaw } from 'vue-router';
import { topicCall, topicRead } from './serverQuery';
import { historyApi, typedApi } from '../api/client';

// An image pasted into or viewed in an imported conversation, listed once per
// conversation at its first appearance.
export interface MediaItem {
  sha256: string;
  mime: string;
  sizeBytes: number;
  kind: 'pasted' | 'viewed';
  name: string | null;
  occurredAt: string | null;
  conversationId: string;
  conversationTitle: string | null;
  sessionId: string | null;
  messageId: string | null;
}

export interface MediaPage { items: MediaItem[]; total: number }

export function listMedia(projectId: string, args: { session_id?: string; kind?: MediaItem['kind']; limit?: number; offset?: number } = {}): Promise<MediaPage> {
  if (projectId.includes(':') && !typedApi()) return topicCall<MediaPage>('history', 'media_list', { project_id: projectId, ...args });
  return topicRead('history', ['media_list', projectId, args], () => historyApi.media(projectId, args));
}

// Lightbox entries that open the message each image came from. A paired read
// may return a raw conversation ID from the legacy tool path; the read
// project's host scopes it, while an already qualified ID and the raw message
// ID stay as they are.
export function mediaGallery(items: MediaItem[], projectId: string, host?: string | null, readProjectId?: string | null): Array<{ key: string; sha256: string; name?: string; to: RouteLocationRaw }> {
  const readHost = readProjectId?.includes(':') ? readProjectId.slice(0, readProjectId.indexOf(':')) : null;
  return items.map((item) => {
    const conversation = readHost && !item.conversationId.includes(':') ? `${readHost}:${item.conversationId}` : item.conversationId;
    return {
      key: `${conversation}:${item.sha256}`,
      sha256: item.sha256,
      ...(item.name ?? item.conversationTitle ? { name: (item.name ?? item.conversationTitle)! } : {}),
      to: { name: 'history', params: { projectId }, query: { conversation, ...(item.messageId ? { message: item.messageId } : {}), ...(host ? { host } : {}) } }
    };
  });
}
