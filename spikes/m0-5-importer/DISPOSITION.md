# M0.5 importer table disposition

The app database is the provided snapshot. The history database is live.
Counts come from successive short read transactions, so the history
tables can reflect different instants. Quiesce both at cutover.

App sizes use SQLite dbstat table pages, excluding separate indexes.
History sizes estimate bytes from decoded column payload (UTF-8/BLOB byte
counts and 8 bytes per number). They exclude page slack, SQLite record and
overflow overhead, and conventional indexes. FTS virtual row payload is
shown for scan coverage. Its pages belong to the shadow tables, so summing
both double-counts the content. Bytes are decimal.

The migration column identifies the original or replacement definition
and selected later changes against the snapshot schema. Numbers refer to
database/migrations and database/historyMigrations, respectively. Runtime
owners refer to code under app/. **Carry** preserves logical rows and
identifiers. The Rust schema creates its own indexes and triggers.

## Runtime and legacy data

The app snapshot contains 3,885 sessions. Of these, 590 have structured
sessions.runtime_state. Another 2,401 lack structured state and have a
recognised supervised host marker in processes.argv[1]. One joined row
has a hibernation marker in argv. Migration
2026_11_24_000071_add_session_runtime_state.ts only adds the column.
app/Agents/SessionRuntimeState.ts still decodes argv positions 0–4
(executable, host kind, socket, decimal PID and config path) and
--patterm-hibernated. Preserve structured-field precedence and fallbacks,
including the legacy hibernated sentinel. Distinguish real command argv
from packed launch bookkeeping. After M8 Quit, reinitialise ephemeral
sockets/PIDs/config files and preserve resume ID, adapter data, executable
and resumability. Treat legacy identity-bearing launch arguments as
secret-bearing.

The six empty legacy history tables in app.db are distinct from the five
configured conversation_import_sources rows, which still belong to app.db.
The Rust importer should fail on unexpected nonempty legacy data unless
an explicit merge is supported. Preserve existing task-removal archives
in rollback and include them in durable backup if they are the only surviving
copy of archived records.


## `app.db`

| Table | Rows | Approx. bytes | Migration | Runtime writes and reads | Disposition | Treatment |
|---|---:|---:|---|---|---|---|
| `app_artifacts_fts` | 59,234 | 33,228,082 (virtual) | 014, 017 | SearchService writes/searches; RemoveProjectAction prunes | **Rebuild** | Project sessions and timeline with existing fields, tokenizer and access rules. |
| `app_artifacts_fts_config` | 1 | 4,096 | FTS5 | SQLite FTS5 writes/reads via virtual table | **Rebuild** | Generated from the fresh virtual table. |
| `app_artifacts_fts_content` | 59,234 | 38,658,048 | FTS5 | SQLite FTS5 writes/reads via virtual table | **Rebuild** | Generated from the fresh virtual table. |
| `app_artifacts_fts_data` | 5,220 | 21,024,768 | FTS5 | SQLite FTS5 writes/reads via virtual table | **Rebuild** | Generated from the fresh virtual table. |
| `app_artifacts_fts_docsize` | 59,234 | 884,736 | FTS5 | SQLite FTS5 writes/reads via virtual table | **Rebuild** | Generated from the fresh virtual table. |
| `app_artifacts_fts_idx` | 3,651 | 69,632 | FTS5 | SQLite FTS5 writes/reads via virtual table | **Rebuild** | Generated from the fresh virtual table. |
| `app_artifacts_fts_rows` | 59,234 | 3,883,008 | 068 | SearchService writes/reads; RemoveProjectAction prunes | **Rebuild** | Generate alongside the new FTS rowids. |
| `assistant_inbox` | 0 | 4,096 | 031 | BotInbox writes/reads; RemoveProjectAction prunes | **Carry** | Keep queued messages and delivery identity; reconcile interrupted claims. |
| `assistant_memory` | 1,959 | 1,314,816 | 046, 061 | AssistantMemoryService writes/reads | **Carry** | Keep IDs, revisions, replacement chains, authors, project labels and shared visibility. |
| `auto_summary_enrollments` | 1,160 | 28,672 | 048 | AutoSummaryService writes/reads | **Carry** | Keep opt-ins by session. |
| `auto_summary_memory` | 735 | 1,400,832 | 048 | AutoSummaryHistory writes/reads | **Carry** | Keep stored memory and coverage/hash checkpoints. |
| `auto_summary_usage` | 26,395 | 3,321,856 | 050 | AutoSummaryUsageService writes; UsageService reads | **Carry** | Preserve summary spend and timestamps. |
| `conversation_deletions` | 0 | 4,096 | 011 | Legacy app-side history; current AgentHistoryDeleteService and importer use history.db | **Drop if empty** | History DB owns authoritative tombstones. Refuse or explicitly merge nonempty legacy data. |
| `conversation_import_batches` | 0 | 4,096 | 011 | Legacy app-side history; current import queue/read services use history.db | **Drop if empty** | History DB replaces this table. |
| `conversation_import_files` | 0 | 4,096 | 011 | Legacy app-side history; current import worker/read service use history.db | **Drop if empty** | History DB replaces this table. |
| `conversation_import_sources` | 5 | 4,096 | 011 | AgentHistorySourceService writes/reads configured and watched roots | **Carry** | Keep ID, provider, source kind and host-local path. Preserve generated source identity rules. |
| `conversation_import_watermarks` | 0 | 4,096 | 013 | Legacy app-side history; current AgentHistoryWatermarkService uses history.db | **Drop if empty** | History DB replaces this table. |
| `conversation_messages` | 0 | 4,096 | 011 | Legacy app-side history; SearchService has a legacy fallback | **Drop if empty** | History DB replaces this table. |
| `conversations` | 0 | 4,096 | 011 | Legacy app-side history; SearchService has a legacy fallback | **Drop if empty** | History DB replaces this table. |
| `decisions` | 58 | 61,440 | 067 | ProjectContextService writes/reads | **Carry** | Keep IDs, project, revision and references. |
| `diff_snapshots` | 0 | 4,096 | 001, 017 | Initial schema and task-removal migration; TaskRemovalArchiveService archives old task-only state; no current snapshot writer/reader found | **Drop if empty** | Current diffs use worktrees. Archive and account for nonempty rows before dropping. |
| `external_references` | 2,098 | 626,688 | 018 | ProjectContextService writes; ProjectContextService, SessionContextService and AutoSummaryService read | **Carry** | Keep IDs, provider/resource metadata and URLs. |
| `figure_templates` | 5 | 81,920 | 066 | FigureTemplateService writes/reads | **Carry** | Keep template IDs and HTML/settings. |
| `harness_installations` | 5 | 4,096 | 001 | DiscoverHarnessesAction writes; WorkbenchRepository, model catalogue and launch/onboarding read | **Rebuild** | Rediscover installed harnesses on the same host; keep explicit overrides from settings. |
| `harness_rate_limit_readings` | 7,010 | 389,120 | 051 | UsageService writes/reads | **Carry** | Keep historical quota observations. |
| `harness_rate_limits` | 8 | 4,096 | 033 | UsageService writes/reads | **Carry** | Keep latest limit readings until refreshed. |
| `host_identity` | 1 | 4,096 | 041 | HostService writes/reads | **Carry** | Keep exact local host ID and peer identity. |
| `integrated_held_prompts` | 0 | 4,096 | 032 | IntegratedAgentService writes/reads; RemoveProjectAction prunes | **Transform** | Keep prompt and delivery identity; reconcile stopped-runtime state, prevent accidental replay. |
| `integrated_submissions` | 12,307 | 2,691,072 | 022 | IntegratedAgentService writes/reads; RemoveProjectAction prunes | **Transform** | Keep submission/idempotency and attachment metadata; settle interrupted deliveries without replaying ambiguous native sends. |
| `mcp_server_credentials` | 11 | 69,632 | 025 | McpOAuthService and McpServerRegistry write/read | **Transform** | Seal tokens and any secret-bearing client/discovery state using stable server identity; preserve OAuth bindings without token rotation. |
| `mcp_servers` | 14 | 4,096 | 025, 072 | McpServerRegistry writes/reads | **Transform** | Keep tools, URLs and IDs; vault-seal env, headers and client secret. |
| `mcp_tool_permissions` | 6 | 4,096 | 072 | McpServerRegistry writes/reads | **Carry** | Keep decisions and server/tool identity independent of delivery shim. |
| `memory_review_marks` | 4,205 | 303,104 | 061 | MemoryReviewService writes/reads | **Carry** | Keep reviewed objects, timestamps and marks. |
| `migrations` | 75 | 12,288 | Migrator | Migrator writes/reads; DatabaseBackupService checks version ledger | **Rebuild** | Start the Rust ledger and record the source schema in the import report. |
| `notifications` | 11,040 | 5,619,712 | 023 | NotificationService writes/reads; CodexAppServerService and UsageAlertService read | **Carry** | Keep read/delivery state, IDs and deduplication metadata. |
| `opencode_pending_prompts` | 0 | 4,096 | 063 | OpenCodeServerService writes/reads; RemoveProjectAction prunes | **Transform** | Keep prompt/native correlation, fingerprint and retry state; reconcile prior requests before replay. |
| `paired_hosts` | 0 | 4,096 | 041 | HostService writes/reads | **Transform** | Keep remote host ID and URL; seal stable outbound credential bytes. |
| `peer_grants` | 2 | 4,096 | 041 | HostService writes/reads | **Carry** | Keep token hashes, grant IDs, revocations and remote host bindings. |
| `peer_messages` | 232 | 303,104 | 043 | CrossHostService writes/reads; RemoveProjectAction prunes | **Carry** | Keep IDs, relay states, metadata and host-scoped deduplication; reconcile pending sends. |
| `processes` | 4,600 | 3,792,896 | 001–003, 070–071 | ProcessLauncher, HarnessLauncher, IntegratedAgentService and runtime reconciliation write; workbench, identity, timer and harness services read | **Transform** | Keep IDs, kind, owner and historical exit fields; retire live PID/socket references after Quit. Split true argv from packed harness state. |
| `project_links` | 7 | 4,096 | 042 | HostService and ProjectLinkService write/read | **Carry** | Keep local and remote IDs and scoped links. |
| `projects` | 24 | 57,344 | 001, 028, 049 | Project actions, PersonalProject and BotService write; workbench, context and history linker read | **Carry** | Keep IDs, names, kind, paths, metadata and context revision epoch. |
| `push_subscriptions` | 1 | 4,096 | 023 | PushService writes/reads | **Carry** | Keep endpoints and keys; use same VAPID pair, protect on-disk contents. |
| `rendered_figures` | 111 | 385,024 | 073 | RenderedFigureStore writes/reads | **Carry** | Keep content/hash and aliases; copy file-backed assets from manifest. |
| `revisions` | 0 | 4,096 | 001 | Legacy schema; no current SQL owner found; context revisions use projects.context_revision | **Drop if empty** | Archive any unexpected rows first. |
| `routine_runs` | 207 | 811,008 | 035–038 | RoutineService writes/reads; BotRelay, QuotaAttribution and MemoryReviewService read | **Transform** | Keep reports and run IDs; settle interrupted runs with explicit recovery state. |
| `routines` | 89 | 344,064 | 035, 044, 069 | RoutineService writes/reads; BotRelay and QuotaAttribution read | **Carry** | Keep schedule, TZ, next run, ownership, remote creator and delivery settings. |
| `runtime_timers` | 1 | 4,096 | 020 | TimerService writes/reads | **Transform** | Keep deadlines and host-qualified watches; reconcile stopped local activities and deliver overdue callbacks once. |
| `scratchpad_references` | 37 | 4,096 | 018 | ProjectContextService writes/reads through attachment map | **Carry** | Keep attachment identity and links. |
| `scratchpads` | 161 | 3,883,008 | 018 | ProjectContextService writes/reads; SessionContextService reads | **Carry** | Keep IDs, content, dates and revisions. |
| `session_references` | 4,380 | 458,752 | 018 | SessionContextService writes/reads; AutoSummaryService reads | **Carry** | Keep reference relationships. |
| `session_scratchpads` | 158 | 20,480 | 018 | SessionContextService and ProjectContextService write/read | **Carry** | Keep join identity and revision semantics. |
| `session_secrets` | 17 | 16,384 | 058, 064 | SecretService and SessionContextService write/read; SecretVault seals/opens | **Carry** | Keep ciphertext, exact ID/AAD, scope, expiry and vault key. Verify Electron key unwrap separately. |
| `session_worktrees` | 955 | 155,648 | 026 | SessionContextService and ProjectContextService write/read | **Carry** | Keep attachments and their worktree/session IDs. |
| `sessions` | 3,885 | 2,093,056 | 001, 005, 057, 070–071 | HarnessLauncher and Integrated services write; workbench, ConversationLinker and resume services read | **Transform** | Import structured runtime state and legacy fallback; retain exact native resume and session IDs, harness, model, role, bot/link and directory. |
| `settings` | 22 | 69,632 | 001, 045 | SettingsService, AssistantMemoryService, BotInbox, DiscordService and SearchService write/read | **Transform** | Decode known keys and retain unknowns losslessly. Reset derived search version and vault-seal any secret values. |
| `sqlite_schema` | 221 | 61,440 | SQLite | SQLite maintains from DDL; migrators and importer inspect | **Rebuild** | Declare fresh target tables, indexes and triggers. |
| `sqlite_sequence` | 3 | 4,096 | SQLite | SQLite AUTOINCREMENT machinery | **Rebuild** | If retaining a numeric identity allocator, seed it at or above the source watermark. TS ledger counters can reset. |
| `sqlite_stat1` | 88 | 12,288 | SQLite | SQLite ANALYZE writes; planner reads | **Rebuild** | Regenerate against new indexes. |
| `timeline_events` | 55,615 | 43,782,144 | 001 | TimelineService and NotificationService write; ConversationOutputService, SearchService, TimerService and NotificationService read | **Carry** | Keep IDs, actor/target references, event timestamps and metadata. |
| `todo_assignments` | 44 | 12,288 | 018 | ProjectContextService and SessionContextService write/read | **Carry** | Keep owners, relation IDs and session links. |
| `todo_dependencies` | 32 | 4,096 | 018 | ProjectContextService writes/reads | **Carry** | Keep edge IDs and dependency direction. |
| `todo_leases` | 0 | 4,096 | 018 | ProjectContextService and SessionContextService write/read | **Transform** | Keep expiry and ownership; reconcile ended owners with native lease semantics. |
| `todo_references` | 45 | 12,288 | 018 | ProjectContextService writes/reads through attachment map | **Carry** | Keep attachment identity and links. |
| `todos` | 125 | 200,704 | 018 | ProjectContextService and SessionContextService write/read; WorkbenchRepository and AutoSummaryService read | **Carry** | Keep IDs, status, revision, owner and ordering. |
| `worktrees` | 600 | 221,184 | 001, 017, 049 | WorktreeService writes; workbench, SessionContextService, ConversationLinker and launchers read | **Carry** | Keep IDs, paths, branch/base and Git state. Worktree directories stay in place. |

## `history.db`

| Table | Rows | Approx. bytes | Migration | Runtime writes and reads | Disposition | Treatment |
|---|---:|---:|---|---|---|---|
| `conversation_deletions` | 0 | 0 | 001 | AgentHistoryDeleteService writes; AgentHistoryImportService and AgentHistoryImportWorker read | **Carry** | Keep tombstone ID, provider/external ID uniqueness, source provenance and timestamps. Apply before enabling watchers. |
| `conversation_history_fts` | 1,361,017 | 3,245,793,120 (virtual) | 001, 003 | HistorySearchIndexService writes; HistoryFtsMatches reads; AgentHistoryDeleteService prunes | **Rebuild** | Derive from redacted conversations/messages. Keep title precedence, tokenizer, scope and snippet fields. |
| `conversation_history_fts_config` | 1 | 15 | FTS5 | SQLite FTS5 writes/reads via virtual table | **Rebuild** | Generated from the fresh virtual table. |
| `conversation_history_fts_content` | 1,361,154 | 3,257,136,009 | FTS5 | SQLite FTS5 writes/reads via virtual table | **Rebuild** | Generated from the fresh virtual table. |
| `conversation_history_fts_data` | 1,314,983 | 5,255,257,803 | FTS5 | SQLite FTS5 writes/reads via virtual table | **Rebuild** | Generated from the fresh virtual table. |
| `conversation_history_fts_docsize` | 1,361,477 | 19,575,478 | FTS5 | SQLite FTS5 writes/reads via virtual table | **Rebuild** | Generated from the fresh virtual table. |
| `conversation_history_fts_idx` | 319,052 | 7,505,949 | FTS5 | SQLite FTS5 writes/reads via virtual table | **Rebuild** | Generated from the fresh virtual table. |
| `conversation_history_index_state` | 7,814 | 3,314,693 | 002, 003 | HistorySearchIndexService writes/reads | **Rebuild** | Derive header/body signature, counts and project per successfully rebuilt conversation. |
| `conversation_history_rows` | 1,361,477 | 59,904,988 | 004 | HistorySearchIndexService writes; HistoryFtsMatches reads; AgentHistoryDeleteService prunes | **Rebuild** | Regenerate mapping to destination FTS rowids. |
| `conversation_import_batches` | 88,749 | 13,709,950 | 001 | AgentHistoryImportQueueService and AgentHistoryImportService write; AgentHistoryReadService and HistoryEmbeddingIndexer read | **Transform** | Keep identity, counts and audit history. Settle interrupted running batches explicitly. |
| `conversation_import_files` | 7,805 | 5,299,984 | 001 | AgentHistoryImportService writes; import worker, read and watermark services read | **Carry** | Keep ID, provider/path uniqueness, parser version, status and mtime/hash metadata including retired/error rows. |
| `conversation_import_watermarks` | 4 | 1,037 | 001 | AgentHistoryWatermarkService writes/reads; AgentHistoryDeleteService clears | **Carry** | Keep identity and watermark state. Invalidate deliberately when Rust parser source/version semantics differ. |
| `conversation_media` | 13,621 | 5,644,534 | 007 | AgentHistoryImportService writes; ConversationMediaService and AgentHistoryReadService read | **Carry** | Keep conversation, message seq, locator, path, SHA256 and MIME/length. Validate stored and native media access. |
| `conversation_messages` | 1,353,622 | 3,476,170,100 | 001 | AgentHistoryImportService writes; read, search, summary and embedding services read | **Carry** | Keep IDs and sequence, nullable fields, tool summaries, already-redacted bytes and metadata. |
| `conversation_skill_uses` | 6,126 | 622,110 | 006 | AgentHistoryImportService writes; UsageService reads | **Carry** | Keep attribution and subagent flag. |
| `conversation_usage` | 684,930 | 102,182,901 | 005, 012 | AgentHistoryImportService writes; UsageService, QuotaAttribution and ConversationLinker read | **Carry** | Keep model/provider, counters, Claude session links, subagent flags and nullable costs. |
| `conversations` | 8,832 | 5,303,820 | 001, 003, 011 | AgentHistoryImportService and ConversationTitleSync write; history read/search/link, embedding and summary services read | **Carry** | Keep IDs, provider identity, app-level links, metadata and both titles. Keep backing transcripts required for usage. |
| `history_embedding_passages` | 694,484 | 122,229,184 | 010 | HistoryEmbeddingIndexer writes; EmbeddingWorker and HybridHistorySearchService read | **Carry** | Keep message/conversation FKs and model/hash/chunk/seq. Publish against compatible vectors only. |
| `history_embedding_queue` | 10 | 760 | 010 | Message triggers and HistoryEmbeddingIndexer write; HistoryEmbeddingIndexer reads | **Transform** | Keep pending generations and backoff. Restore runtime enqueue triggers after copy; reconcile missing/stale work. |
| `history_embedding_state` | 8,813 | 740,292 | 010 | HistoryEmbeddingIndexer writes; EmbeddingWorker and HybridHistorySearchService read | **Carry** | Keep published state only if model parity and relationships validate; otherwise queue replacements. |
| `history_embedding_vectors` | 562,229 | 1,196,423,312 | 010 | HistoryEmbeddingIndexer writes; EmbeddingWorker and HybridHistorySearchService read | **Carry** | Keep composite key and exact blob encoding when compatible. Keep reusable queued cache; prune unreferenced vectors only once queue is safe. |
| `migrations` | 12 | 1,013 | Migrator | History Migrator writes/reads; DatabaseBackupService checks ledger | **Rebuild** | Start Rust ledger and record source schema separately. |
| `provider_rate_limit_readings` | 30,921 | 1,515,129 | 009 | AgentHistoryImportService writes; UsageService and importer read | **Carry** | Keep quota observation history. |
| `provider_rate_limits` | 3 | 330 | 005 | AgentHistoryImportService writes; UsageService reads | **Carry** | Keep current provider windows and reset timestamps. |
| `sqlite_schema` | 71 | 16,439 | SQLite | SQLite maintains from DDL; migrators and importer inspect | **Rebuild** | Declare fresh target tables, indexes and triggers. |
| `sqlite_sequence` | 1 | 18 | SQLite | SQLite AUTOINCREMENT machinery | **Rebuild** | If retaining a numeric identity allocator, seed it at or above the source watermark. TS ledger counters can reset. |
| `sqlite_stat1` | 41 | 2,748 | SQLite | SQLite ANALYZE writes; planner reads | **Rebuild** | Regenerate against new indexes. |
| `summary_prose` | 404,047 | 90,199,505 | 008 | SummaryProseIndex writes; AutoSummaryHistory and SummaryProseIndex read | **Carry** | Keep message anchors and summary coverage hashes unless rebuild parity is verified. |
| `summary_prose_sources` | 8,807 | 1,019,876 | 008 | SummaryProseIndex writes; AutoSummaryHistory and SummaryProseIndex read | **Carry** | Keep revision, content hash and totals with the prose rows. |
