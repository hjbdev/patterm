import type { z } from 'zod';
import type {
  AgentHistoryReadService,
  ConversationSessionState,
  HistoryArtifactRow,
  conversationHistorySearchInput,
  conversationSearchInput,
  historyArtifactSearchInput
} from './AgentHistoryReadService';

type MessageSearch = ReturnType<AgentHistoryReadService['search']>;
type ConversationSearch = ReturnType<AgentHistoryReadService['searchConversations']>;

// History's full-text searches, wherever they run.
export interface HistoryKeywordSearch {
  artifacts(input: z.input<typeof historyArtifactSearchInput>): Promise<HistoryArtifactRow[]>;
  messages(input: z.input<typeof conversationHistorySearchInput>): Promise<MessageSearch>;
  conversations(input: z.input<typeof conversationSearchInput>, sessions?: readonly ConversationSessionState[]): Promise<ConversationSearch>;
}

export type HistorySearchCall =
  | { method: 'artifacts'; input: z.input<typeof historyArtifactSearchInput> }
  | { method: 'messages'; input: z.input<typeof conversationHistorySearchInput> }
  | { method: 'conversations'; input: z.input<typeof conversationSearchInput>; sessions: ConversationSessionState[] };

export type HistorySearchWorkerRequest =
  | { type: 'start'; appDataPath: string; quietReplies: string | null }
  | ({ type: 'search'; id: number } & HistorySearchCall);

export interface HistorySearchWorkerEvent { type: 'result'; id: number; value?: unknown; error?: string }

export function runHistorySearch(read: AgentHistoryReadService, call: HistorySearchCall): unknown {
  if (call.method === 'artifacts') return read.searchArtifacts(call.input);
  if (call.method === 'messages') return read.search(call.input);
  return read.searchConversations(call.input, call.sessions);
}

// Searches on the calling thread, for tests and for hosts without a worker.
export function inProcessHistorySearch(read: AgentHistoryReadService): HistoryKeywordSearch {
  return {
    artifacts: async (input) => read.searchArtifacts(input),
    messages: async (input) => read.search(input),
    conversations: async (input, sessions = []) => read.searchConversations(input, sessions)
  };
}
