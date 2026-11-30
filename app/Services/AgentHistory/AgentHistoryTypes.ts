export type AgentHistoryProvider = 'claude' | 'codex' | 'opencode' | 'agy';

export const HISTORY_IMPORT_STALE_MS = 5 * 60_000;

export interface ParsedConversation {
  provider: AgentHistoryProvider;
  providerConversationId: string;
  title: string | null;
  cwd: string | null;
  providerVersion: string | null;
  startedAt: string | null;
  updatedAt: string | null;
  endedAt: string | null;
  status: 'active' | 'imported';
  sourcePath: string;
  metadata: Record<string, unknown>;
  messages: ParsedMessage[];
  // One row per model response. Input excludes cached tokens; output
  // includes reasoning, which is also reported on its own.
  usage?: ParsedUsage[];
  // The newest quota windows the transcript recorded.
  rateLimits?: ParsedRateLimit[];
  // Each change in a quota window's usage, oldest first, for its pace.
  rateLimitReadings?: ParsedRateLimitReading[];
  // Each time a skill was loaded, by the agent or by the user's command.
  skills?: ParsedSkillUse[];
  // Images the user pasted or the agent viewed, in transcript order.
  media?: ParsedMedia[];
}

// An image stays in the native transcript; the index records where to read
// it back. A JSONL image is a string at `pointer` inside the record at
// `offset`; an OpenCode image is one in a row's JSON data.
export type MediaLocator =
  | { type: 'jsonl'; offset: number; length: number; pointer: Array<string | number> }
  | { type: 'sqlite'; table: 'part' | 'session_message'; rowId: string; pointer: Array<string | number> };

export interface ParsedMedia {
  // The seq of the message the image belongs to, or the one before it.
  messageSeq: number | null;
  kind: 'pasted' | 'viewed';
  mime: string;
  sha256: string;
  sizeBytes: number;
  // The image's file path or name, when the transcript records one.
  name: string | null;
  occurredAt: string | null;
  locator: MediaLocator;
}

export interface ParsedSkillUse {
  name: string;
  invokedBy: 'agent' | 'user';
  occurredAt: string | null;
  subagent: boolean;
}

export interface ParsedUsage {
  model: string | null;
  occurredAt: string | null;
  inputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  // The part of cacheWriteTokens cached for an hour, which costs more.
  cacheWrite1hTokens: number;
  outputTokens: number;
  reasoningTokens: number;
  costUsd: number | null;
  subagent: boolean;
  // The Claude Code session that also recorded this response, when OpenCode's
  // claude-agent ran it. Its fuller Claude record replaces this one once imported.
  claudeSessionId?: string | null;
}

export interface ParsedRateLimit {
  key: string;
  label: string;
  usedPercent: number;
  windowMinutes: number | null;
  resetsAt: string | null;
  observedAt: string;
}

// About five weekly windows, so the Usage page can compare a window with the
// ones before it. Only changes are stored, a few dozen a day per window.
export const RATE_LIMIT_READING_RETENTION_MS = 35 * 24 * 60 * 60_000;

export interface ParsedRateLimitReading {
  label: string;
  usedPercent: number;
  observedAt: string;
}

export interface ParsedMessage {
  providerMessageId: string | null;
  parentProviderMessageId: string | null;
  turnId: string | null;
  seq: number;
  role: 'user' | 'assistant' | 'system' | 'tool' | 'unknown';
  kind: 'message' | 'tool_call' | 'tool_result' | 'summary' | 'event';
  text: string;
  toolName: string | null;
  toolStatus: string | null;
  toolInputSummary: string | null;
  toolOutputSummary: string | null;
  providerCreatedAt: string | null;
  tokenCount: number | null;
  metadata: Record<string, unknown>;
}

export interface ParsedHistoryStream {
  provider: AgentHistoryProvider;
  sourcePath: string;
  sourceKind: string;
  parserVersion: string;
  warnings: string[];
  conversations: Iterable<ParsedConversation>;
}

export interface ParsedHistoryFile extends ParsedHistoryStream {
  conversations: ParsedConversation[];
}

export interface ParseHistoryFileOptions {
  providerConversationIds?: string[];
  // Conversations already imported from the file, read again after a parser
  // change even where the adapter would now skip them, such as archived ones.
  importedProviderConversationIds?: string[];
}

export interface HistoryFileFingerprint {
  sizeBytes: number | null;
  mtimeMs: number | null;
  contentHash: string | null;
  metadata: Record<string, unknown>;
  digest: string;
}

export interface HistorySourceCandidate {
  provider: AgentHistoryProvider;
  sourceKind: 'default' | 'manual_file' | 'manual_directory' | 'opencode_db';
  path: string;
  exists: boolean;
  enabled?: boolean;
  watch_enabled?: boolean;
}

export interface ProviderHistoryAdapter {
  readonly provider: AgentHistoryProvider;
  readonly parserVersion: string;
  // `env` is the environment agents launch with, which can move a CLI's home.
  defaultSources(homeDir: string, env?: NodeJS.ProcessEnv): HistorySourceCandidate[];
  discoverFiles(sourcePath: string): string[];
  discoverFilesSince?(sourcePath: string, sinceMtimeMs: number, forcePaths?: string[]): string[];
  quickFingerprintFile?(filePath: string): HistoryFileFingerprint;
  changedProviderConversationIds?(previousFingerprint: Record<string, unknown> | null, currentFingerprint: Record<string, unknown>): string[] | null;
  parseFile(filePath: string, options?: ParseHistoryFileOptions): ParsedHistoryFile;
  parseFileStream?(filePath: string, options?: ParseHistoryFileOptions): ParsedHistoryStream;
  fingerprintFile?(filePath: string): HistoryFileFingerprint;
}

export interface RedactedText {
  text: string;
  redactionCount: number;
}

export const TOOL_INPUT_CAP = 8_192;
export const TOOL_OUTPUT_CAP = 16_384;
export const MESSAGE_TEXT_CAP = 128_000;
