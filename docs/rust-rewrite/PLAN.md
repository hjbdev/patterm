# Patterm in Rust: rewrite plan

Status: revision 4 (M0 spikes folded in). No code yet.

## Goal

Replace the TypeScript backend and the Electron app with Rust. Patterm becomes a
Rust server that owns every agent, process, timer and record, and thin clients
that connect to it. Closing a client never stops an agent.

1. **Phase 1:** a Rust server, built to parity with the TypeScript one, with a
   redesigned schema and client API. A tiny Rust webview shell replaces
   Electron. The existing Vue client is ported to the new API and stays as the
   interim UI.
2. **Phase 2:** a Rune client prototype against the same API.

When phase 1 cuts over, `app/`, `server/`, `mcp/shim.ts`, `routes/`,
`desktop/`, Electron and the bundled Node runtime are deleted. TypeScript
survives only in `resources/js` (the Vue client) until Rune replaces it.

## Decisions taken

| Decision | Choice |
|---|---|
| Cutover | Build to parity alongside the TS server, then cut over once. |
| Port or redesign | Redesign during the port (schema, client API, internals). |
| Live agents at cutover | Stop everything once. Conversations resume natively. Old Node hosts are never adopted. |
| Desktop before Rune | Tiny Rust webview shell loading the server URL (engine decided by spike M0.6). |
| Location | This repo, a Cargo workspace on branch `patterm/rust-rewrite`. |
| Tests | Contract tests approved: golden JSON captured from the TS server, API round trips, importer counts. |
| TS server | Bug fixes only until cutover. |
| Sign-ins | The imported scrypt password survives; each signed-in browser signs in once more. |
| Paired hosts | Cut over together: server host and desktop host. The `windows` host is not in use; it is unpaired at cutover. |
| desktop host | Runs the desktop app today, with the runtime embedded in Electron. After cutover it runs the Rust server as a systemd unit plus the shell, keeping its existing Electron data directory (`~/.config/<app name>`) as the server's data directory so native resume survives. |
| Server framework | Laravel Rust (`laravel-rust`, pinned exactly while in beta), after M0.8 passed. Patterm runs its own WebSocket through Axum's `WebSocketUpgrade` inside a Laravel route; Reverb and broadcasting are not used. Decided by Harry, 3 Dec 2026. |
| Database driver | SQLx everywhere: Laravel's database layer for app data, plain SQLx in the history crate (Laravel's layer needs its task context). No rusqlite. Measured cost: ~7 µs more per statement, roughly 40 s over a full cutover import (Harry, 3 Dec 2026). |
| History storage and search | Compressed SQLite (Harry, 3 Dec 2026, after M0.9): message payloads compressed with zstd and a trained dictionary, and a full-detail external-content FTS5 index over the same six columns, reading the compressed rows through a decompress function. Search results and snippets match today's, so raw tool output stays indexed. Projected 6.4–6.9 GB for today's 16.8 GB. Tantivy is not used; it stays the option if search speed or a deliberate ranking redesign ever matters. |
| Turso | Not now. Single-process, no custom SQL functions, no SQLx driver beyond a third-party alpha, pre-1.0. Revisit at its 1.0 (Harry, 3 Dec 2026). |
| Desktop shell engine | tao + wry on the system WebKitGTK; CEF not used (Harry, 3 Dec 2026, after M0.6). |
| Assistant voice in the shell | Microphone audio over Patterm's WebSocket through the server, since WebKitGTK has no WebRTC (Harry, 3 Dec 2026). |
| Network remote-access mode | Kept: the server listens on 127.0.0.1 plus the chosen address (Harry, 3 Dec 2026). |
| Code mode diagnostics | Accept the `psychoscript` 0.2.0 crate's error wording; error kinds and suggestions are unchanged (Harry, 3 Dec 2026). |
| Shell licence | LGPL is approved: wry may link the system WebKitGTK and GTK dynamically. CEF only if M0.6 fails on function. |
| OpenCode and memory tools | A bug, not intended. Fixed in the port (M5). Confirmed 3 Dec 2026: an OpenCode session has no `assistant_memory_*` tools. |

### What the redesign keeps

- **The data directory path.** `~/.local/share/patterm-server` stays the live
  directory after cutover. The Personal project, the assistant, bots and
  workspace routines take their working directory from it, and Claude finds
  sessions to resume by working directory, so moving it would break native
  resume (`app/Services/PersonalProject.ts:17-22`,
  `app/Services/BotService.ts:300,321,431-440`,
  `app/Services/ClaudeTaskOutput.ts:172-181`).
- **All data.** Every table in both databases and every file in the data
  directory, per the importer manifest below.
- **Agent-facing MCP tool names and meaning.** Agents, skills and 1,700+ shared
  memory notes refer to them. A tool changes only for a defect listed below.
- **The terminal damage frame format (v3).** Already Rust-encoded; the renderer
  decodes it.
- **Sign-ins.** The same scrypt password hash, length and NFKC rules, and
  `server-access.json`, so the imported password keeps working. The browser
  cookie changes: it is now Laravel's session ID rather than the TypeScript
  HMAC token. Each signed-in browser therefore signs in once more after
  cutover; this replaces the earlier "HMAC cookie format" decision.
- **Web Push subscriptions.** Same VAPID keys (`push-vapid.json`), or every
  subscribed phone silently stops getting notifications.

### What the redesign changes

| Area | Today | Rust design |
|---|---|---|
| Client API | UI calls ~200 MCP tools by name over `/api/rpc` with untyped results; events and terminal frames over `/api/events` | A typed client API generated from Rust types (TS bindings for Vue now, shared types for Rune later). Agent MCP tools and the client API are two facades over the same actions. Transport split stays: HTTP for request/response (so large replies never hit the WebSocket buffer cap), WebSocket for events, binary terminal frames and ordered control writes. See "Client transport" below. |
| Write control | Several `integrated_*` writes skip the control check over HTTP | Every write to a session or terminal is control-gated in one place. |
| Schema | 87 TS migrations, empty legacy tables, `argv`-encoded runtime state | Fresh Rust migration set. A one-shot importer reads the old databases. |
| Agent hosts | Node supervisor plus per-harness Node hosts, versioned by hashing JS files | One Rust `patterm-host` binary (terminal and harness roles as separate processes), versioned by build ID, systemd units on Linux. Older generations drain on restart; Quit stops every generation. |
| Workers | Node child processes for history import, search and embeddings | Threads. One writer thread owns `history.db` and takes both imports and embedding writes; keyword and semantic search use separate read-only WAL connections. |
| Secrets at rest | Plain JSON: MCP OAuth tokens, `mcp_servers.{env,headers,oauth_client_secret}`, `discord-tokens.json`, `paired_hosts.credential` | All sealed by the vault. The server's data key stays a 0600 file (M0.7); the desktop shell may use the OS keyring. |
| Codex launch | `PATTERM_MCP_IDENTITY` in argv in three places (`CodexAppServerService.ts:2045`, `McpDelivery.ts:164,171`) | `PATTERM_MCP_IDENTITY_FILE` (0600) read by `patterm-mcp-shim`, used at all three sites. |
| MCP helper ops | Any live agent can get any server's headers or exec env | Checked against the servers delivered to that caller. |
| Proxy credentials | Never expire | Unchanged in v1 (M0.7: Claude keeps a stale `X-Patterm-Mcp-Authorization`). |
| `--mcp-bridge` | `patterm_mcp.rs` execs Node with `mcp/shim.ts` (`patterm_mcp.rs:892-936`) | Native streamable-HTTP bridge in `patterm-mcp-shim`, sharing transport code with the MCP hub. |
| Paired hosts | Peer protocol v2 | v3. All hosts upgrade together. |
| `html_preview` | Desktop-only (Electron offscreen) | Server-side, headless Chrome over CDP, reusing the browser service. |
| `browser_open` | Returns a `patchright` module path for agents | **Intentional MCP contract change:** drops `patchright`; agents get the CDP URL. Chrome for Testing install and the shared Xvfb display stay. |
| Node at the edges | Installers, minisign check, patchright, JS MCP shim | Gone. Installers become `patterm-server` subcommands. |

### Client transport

- **HTTP:** `/health`; static files with the `patterm-session` meta injected
  into `index.html`; `/api/session`, `/api/login`, `/api/logout`;
  `/api/access/*`; typed request/response API (including large reads:
  workbench snapshot, conversation snapshot, history, diffs, usage);
  `browser_frame` long polls (up to 20 s, base64 JPEGs);
  `/api/upload`; `/api/figure-video/:sha256` (streamed); `/figure-frame`
  (sandboxed CSP); `/oauth/mcp/callback`; `/api/peer/pair`; `/api/peer/link`
  (WebSocket).
- **WebSocket `/api/events`:** events (workbench patches, data changes,
  notifications, conversation events, control changes), binary terminal frames,
  and writes that need ordering and control ownership.
- **Concurrency classes on the socket:** ordered per-process writes, where
  `integrated_interrupt` overtakes an in-flight `integrated_send`; concurrent
  requests (conversation subscriptions with their snapshot reads, up to 4 at
  once per client; as in TS, a fifth waits in the ordered lane, and M4 decides
  whether to keep that, add a bounded lane or refuse); presence, unordered.
- **Bounds (AGENTS.md):** slow consumers are disconnected and resynchronised,
  never buffered without a bound. Replies over the socket stay small; anything
  large goes over HTTP.

## Workspace layout

```txt
Cargo.toml                    workspace, including [patch.crates-io] for vendored alacritty_terminal
crates/
  patterm-core/               domain: models, actions, policies, events (no I/O)
  patterm-db/                 SQLx, migrations, repositories, importer
  patterm-protocol/           client API types (serde + TS bindings), frame codec
  patterm-terminal/           today's native/terminal-core (PTYs, alacritty, damage)
  patterm-harness/            Claude, Codex, OpenCode, Antigravity adapters
  patterm-mcp/                tool registry, socket server, code mode, hub, OAuth
  patterm-history/            history adapters, import, keyword and semantic search
  patterm-server/             axum + tokio binary: HTTP, WebSocket, wiring, CLI
  patterm-host/               host binary: terminal and harness roles
  patterm-mcp-shim/           today's patterm_mcp.rs, plus a native --mcp-bridge
  patterm-shell/              desktop webview shell
resources/js/                 Vue client, ported to the new API
```

This keeps the AGENTS.md flow: handlers (HTTP, WebSocket, MCP) validate input
and call actions in `patterm-core`; services and repositories sit below;
events drive listeners.

Stack: tokio, Laravel Rust on axum (own WebSocket on `WebSocketUpgrade`),
SQLx everywhere (Laravel's layer for app data, plain SQLx in the history crate), serde, schemars, specta or ts-rs,
rmcp 3.12.1, `psychoscript` 0.2.0, llama.cpp, a CDP client, `web-push`,
`minisign-verify`, `chrono-tz`; tao + wry for the shell.

## Coverage rule

Nothing is dropped by omission. Before M1, write `docs/rust-rewrite/COVERAGE.md`
mapping **every** source file in `app/` (all of it, including `Agents`, `Bots`,
`Harness`, `Listeners`, `Platform`, `Repositories` and `Database`), `server/`,
`desktop/`, `mcp/`, `routes/`, `database/`, `scripts/` and
`native/terminal-core` to a milestone, or marking it dropped with a reason. Every milestone closes by checking its rows. The
assignments below seed it.

## Milestones

Each milestone ends with something running. From M4 the Rust server runs for
real on a separate data directory and port beside the TS one.

**M0. Spikes.** Done. Briefs, verdicts and evidence are in `SPIKES.md` and
each `spikes/<dir>/FINDINGS.md`; their build notes are folded into the
milestones below.

1. Code mode: `psychoscript` crate adopted (M3).
2. Embeddings: stored vectors reproduced bit for bit; no re-embed (M6).
3. MCP client: rmcp adopted; Patterm keeps its OAuth policy (M7).
4. Harness hosts: Claude and Antigravity driven from tokio (M4).
5. Importer: per-table disposition in `spikes/m0-5-importer/DISPOSITION.md` (M8).
6. Shell engine: tao + wry on WebKitGTK (M1).
7. Codex, proxy and keyring: identity file, no proxy TTL, vault key file (M4, M7).
8. Laravel Rust: adopted, routing around parts of it (M1).
9. History storage and search: compressed SQLite (M6, M8).

The framework is confined to the server app; the terminal, host, shim, harness
and history engines stay plain crates. Inertia, Reverb broadcasting and the
Pusher protocol are not used.

**M1. Skeleton.**
- Workspace, licences and notices: carry the vendored `alacritty_terminal`
  patch and its NOTICE; extend `scripts/third-party-notices.mjs` (or a Rust
  replacement) to every workspace crate; licence audit, including the shell
  engine.
- `patterm-server`: config, runtime lock (same `runtime.lock.db` protocol),
  migrations, pre-migration backups (`DatabaseBackupService`), sign-in,
  Host/Origin/loopback-uid checks, `/health`, `/figure-frame`, static serving
  with session meta.
- Client API skeleton with generated TS types; WebSocket with the concurrency
  classes above.
- Settings (appearance, layout, sidebar), Personal project, project list,
  create, rename, remove (`ProjectLaunchFence`), logos, directory listing.
- `patterm-shell` with its native bridge: external links, desktop
  notifications with click-to-navigate, unread badge, single-instance focus,
  close window without stopping anything. Dropped: native directory picker
  (server picker instead) and `showItemInFolder` (copy path).
- The Vue client boots against it.

Build notes (M0.6, M0.8):
- Laravel Rust listens on one address, so take `into_router()` and run one
  `axum::serve` per listener (loopback plus the chosen address) with a shared
  shutdown signal. A custom `axum::serve::Listener` checks the loopback uid off
  the accept path; Host/Origin is a global layer.
- Disable `TrustHosts`, `TrimStrings` and `ConvertEmptyStringsToNull` in
  `configure()`. Don't use Laravel queues or its scheduler (they need a
  separate worker and cron); long-lived services start from an explicit
  ordered list and exit 75 to restart.
- Socket tasks are handed database handles explicitly (`laravel::db` panics
  inside `on_upgrade`, issue #462). Laravel's read/write split shares one
  `max_connections`, so use named connections: one writer and read-only
  readers per database. Transactions are always `BEGIN DEFERRED` (#466),
  harmless with one writer. The runtime lock is a plain
  `sqlx::SqliteConnection` holding `BEGIN EXCLUSIVE`.
- Keep the imported scrypt password verification in `ServerAccess`, but use
  Laravel's `database` session driver for sign-in, storing `owner_sessions` in
  private `app.db`. This drops the duplicated HMAC cookie runtime, signs every
  browser in once more at cutover, and gives password changes session
  revocation: each session carries the password generation it signed in
  under, so even a password written by the installer while the server is
  stopped signs old browsers out, and the driver's `UPDATE`-only write means
  an in-flight request cannot revive a deleted session. Sessions also carry
  their issue time, keeping the old absolute one-year limit, and only login,
  logout and password changes reissue the cookie, so a slow ordinary response
  cannot overwrite a newer one. A WebSocket is admitted only while the
  generation that authorised the upgrade is current; one that loses the race
  closes with 4001. Refused sign-ins are checked before Laravel starts a
  session, so they persist nothing. The peer link stays a separate,
  non-browser authentication. WebSocket writers sit on a bounded `mpsc`; a
  full queue disconnects the client.
- Shell: a persistent `WebContext` directory (wry keeps cookies in memory by
  default), a theme-matched window background (white flash otherwise), a
  permission handler scoped to the server origin (media, notifications,
  clipboard), a main-frame-only link policy, single instance over a Unix
  socket in `$XDG_RUNTIME_DIR`, `notify-rust` with click-to-navigate, and a
  `window.pattermShell` bridge. WebKitGTK has no Push API, so the client uses
  the bridge for notifications inside the shell.
- Install docs and packaging list `webkit2gtk-4.1`, `gst-plugins-good`,
  `gst-plugins-bad` and `gst-libav`.
- Licence audit: LGPL WebKitGTK, GTK, GStreamer and FFmpeg (via `gst-libav`),
  linked dynamically; MPL-2.0 crates from wry (`cssparser`, `selectors`,
  `dtoa-short`, `option-ext`); `self_cell` under Apache-2.0.

**M2. Terminals.** `patterm-host` terminal role (from terminal-core), process
spawn/stop/restart, terminal frames and control ownership, workbench snapshot
and patches, runtime reconciliation, command palette core (including Quit and
restart-all). The shell has WebGL but no WebGPU (M0.6), so renderer checks
cover WebGL resize and glyph atlas behaviour.

**M3. MCP core and code mode.**
- Socket server, `patterm-mcp-shim`, caller identity and project scoping.
- `help` and `execute` with psychoscript for Patterm tools. Permissions arrive
  in three steps: M3 applies saved `mcp_tool_permissions` policies (`allow`,
  `deny`; `ask` returns `approval_unavailable`); M4 turns `ask` into an
  interactive prompt in the conversation (`integrated_permission_reply`); M7
  extends the gate to external MCP servers.
- Core tools whose services exist by now: `whoami`, `get_project_status`,
  `session_context`, `list_processes`, `spawn_process`, `send_message`,
  `report_to_parent`, `close_process`, `get_process_output`,
  `timer_fire_when_reported_any/all`, `worktree_create`. Each later milestone
  registers its own core tools.
- Timers (persisted, consume-before-send), worktrees, diffs, worktree files
  (`@` references), uploads.

Code mode build notes (M0.1):
- Pin `psychoscript = "=0.2.0"`. Error wording follows the crate (decision);
  error kinds and suggestions are unchanged.
- A lazy `patterm` namespace keeps both missing-tool paths: `Failure::missing`
  with suggestions, and `UnknownTool` for external servers.
- Convert results with `Data::to_json_string()`, never through
  `serde_json::Value`, or lone UTF-16 surrogates are lost.
- The deadline is Patterm's: a tokio timer around the run, with an outer
  cancellation branch, that pauses while approvals wait (overlapping ones
  too) and keeps the budget already spent. Cancel by dropping the future.
  Keep Tokio's default worker offload for compute.
- Small synthetic contract cases cover translation, errors, truncation and
  cancellation. Real `execute` programs stay private. M4 and M7 exercise real
  permission waits, disconnects and concurrent approvals as those boundaries
  land.

**M4. Integrated agents. Dogfooding starts here.**
- Prerequisites: harness discovery, presets, model catalogue, sign-in status,
  transcript images.
- `patterm-host` harness role, then adapters: Claude, Codex, OpenCode,
  Antigravity. Transcript projection, conversation subscriptions, prompt ledger,
  permissions, questions, MCP elicitation forms, resume, hibernation, idle
  compaction.
- Goals (`ClaudeGoal`, `IntegratedGoal`), task output and workflows
  (`ClaudeTaskOutput`, `AntigravityTaskOutput`).
- Subagent oversight: `ParentRequestService`, `parent_request_reply`,
  `agent_request_reply`; `spawn_agent`, `get_conversation_output`.
- Basic notifications and close requests, which dogfooding needs: notification
  records and UI events, `notify_user` (with routing to parent agents),
  `request_close`. Triage, presence-based delivery and Web Push stay in M5.
- Limitation until M7: no external MCP servers through the hub.

Adapter build notes (M0.4, M0.7):
- One shared `ndjson_child` module (spawn, line reader, bounded writer,
  capture on debug) under the adapters.
- Claude: a result settles only the prompt its `user_message_uuid` names; a
  uuid-less result (resume or background wake) never ends a user's prompt.
  Unknown control requests get an error reply (Claude knows about 100
  subtypes); `request_user_dialog` gets `cancelled`.
- Antigravity: `agent-client-protocol-schema` types with Patterm's own
  JSON-RPC loop, not the `agent-client-protocol` SDK (it owns ids and the
  loop and isn't tokio). `session/load` resets model and effort, so re-apply
  them (today's `AcpSessionSettings`). Receipts, steers and subagents rest on
  private files under `brain/<id>/.system_generated/` (`logs/transcript.jsonl`,
  `messages/`, `subagents/`, `tasks/`, `steps/`, `swarm/`); a start-up
  self-check logs loudly when that layout is missing, so an agy upgrade fails
  visibly.
- Codex: app-server over WebSocket on AF_UNIX on Linux; keep today's stdio
  fallback for Windows after cutover. Wait for
  `turn/started` before interrupting, or Codex answers "no active turn". The
  host's lifetime stays independent of the server's.
- `PATTERM_MCP_IDENTITY_FILE` replaces the identity value at all three Codex
  delivery sites: written atomically, 0600, in a private per-host directory,
  and kept until that host exits for late helper calls.

**M5. Project context and attention.**
- Todos, scratchpads, references, decisions, sessions, status labels
  (`status_set`, `reference_attach`), keyword search over app records.
- Shared memory: `AssistantMemoryService`, `MemoryPushService` (including the
  Claude `UserPromptSubmit` hook), `MemoryReviewService`, and the
  `assistant_memory_*` core tools.
- Notification triage, presence-based delivery, Web Push; snooze, project
  snooze; tab layouts; onboarding.
- HTML figures: `html_render`, templates, rendered figures, figure videos.

**M6. History.** The four history adapters, watchers, import with
`SecretRedactor`, keyword search, semantic search, conversation media.
- Storage as decided after M0.9: message text, metadata and tool payloads
  compressed with zstd and a trained dictionary; full-detail external-content
  FTS5 over today's six columns, reading through a view that decompresses.
- The decompress function is registered on every reader, writer and
  maintenance connection (SQLx `lock_handle` → `as_raw_handle` →
  `sqlite3_create_function_v2`, deterministic and innocuous).
- Dictionaries have immutable IDs and a decoder cache keyed by ID. Rotation
  keeps an old dictionary until no row uses it. Dictionaries contain corpus
  text, so they get the history database's permissions.
- Each index change (FTS delete with the old projection, row update, FTS
  insert) is one transaction. This covers title edits that change child rows,
  conversation moves, deletes and tombstone replay. Artifact IDs are stable
  integers that are never recycled.
- Keep today's query conversion, bm25 weights and title precedence. Port the
  quiet and resumable visibility overlays. Check project, provider and kind
  filters, title edits, tombstones, phrase, path and prefix matches, and
  snippets against goldens captured from the TS server, starting from the
  M0.9 query set.
- Embeddings (M0.2): keep the installed model, key `bee42637390f8f4c` and
  today's passage and vector tables. The engine is a pinned llama.cpp v0.7.0
  or later (MIT), built from source behind a small Patterm-owned FFI layer, or
  a later `llama-cpp-2` once it carries v0.7.0+; 0.1.161 can't load
  `gemma-embedding2`. Re-run the stored and query vector parity check with
  the shipping build.
- Port the embedding contract exactly: passage chunking (JS `\s+` collapse,
  UTF-16 limits, the 1,000–1,200 sentence cut, SHA-256 of UTF-8), prompts
  `title: none | text: ` and `task: search result | query: `, 1,020/508 token
  caps plus BOS/EOS, mean pooling, 768 → 512 Matryoshka truncation with a
  Float64 L2 norm, 2,048-byte float32 BLOBs, the Int8 search matrix and the
  0.65 floor.

**M7. The rest.**
- External MCP: hub, OAuth (with CIMD), permissions, HTTP proxy, native
  `--mcp-bridge`.
- Routines; bots, assistant, focus mode, `assistant_overview`, `stay_quiet`;
  Discord and `discord_reply`; Codex realtime voice (`BotRelay`,
  `AssistantVoiceBrief`, `AssistantVoiceProfile`).
- Secrets: vault, runner, proxy.
- Browser service and server-side `html_preview`.
- Usage: model prices, usage alerts, Antigravity quota, quota attribution;
  auto summaries; telemetry; updates; remote access and Tailscale.
- Pairing, peer v3.

Auto-summary slice 3b before-save contract (from the slice 3a review):
- Capture the immutable settings/job and exact project/session/provider/native
  identity before the model call. Discard on cancellation, changed settings,
  removed project, superseded or non-enrolled thread, non-root session, or a
  session blocked by permission/question.
- After the provider returns, re-resolve the exact source and consumed
  prefix/message hashes in a fresh WAL snapshot. Append-only progress remains
  valid, and coverage comes from that fresh read rather than the batch's old
  source.
- Recheck eligibility and CAS the recap/title update in one APP writer
  transaction. Leave the visible summary and title untouched while coverage is
  catching up, and announce only after commit.
- Order the short publication against history rewrites and removal, for example
  on the history queue. Keep the existing history-before-APP lock order, and
  never hold a snapshot or writer across a model call.
- Callers supply an operation-local summary mask from fresh local vault values
  at preparation, and fetch it again before admission. History's cached import
  redactor still owns publication normalisation and hash coordinates.
- Shape standalone context and carried memory by masking exact raw known values
  (vault values can contain controls), cleaning, masking normalised forms,
  clipping, masking the shaped value and applying the cap again. Do the same to
  returned memory, summary, status and title; reject an empty summary with a
  fixed message that never quotes content.
- Mask whole prepared rows at equal byte length before page slicing. Keep the
  seed's original char-boundary offset; whole-row masking makes an offset
  inside a span safe. Page cuts land only on the original normalised row's
  UTF-8 boundaries, and known spans union self-overlapping matches. Original
  projection bytes, hashes, logical source offsets and append revalidation
  stay intact. Above a bounded match count, when a pattern-only match remains
  outside known spans, or when a residual known value survives inside a
  replacement marker, withhold the whole row. Standalone and result fields use
  the same conservative safe-character withholding.
- After final masking, check the full runner envelope, system prompt and
  escaped page budget. Over-budget output fails closed with no batch or save
  and no cursor advancement; a label-mask fixture covers the exact 8192-byte
  boundary. A stable over-budget slice needs admission-side budget reduction
  or retry, which is not implemented.
- Run the shared pattern predicate on untouched raw and cleaned value/row text
  before any known-value substitution, then run it again on the rendered value.
  Apply the same precheck in the scoped owner-goal reader. Any hit withholds
  the field/row conservatively, so a known replacement cannot hide a separate
  credential pattern or leave its suffix.
- Native ingest applies the same raw/clean pattern scan before cached known
  literal replacement. Any pattern whose full match, including a preserved
  structural prefix, overlaps a known value withholds that stored field; a
  known value that is exactly the whole secret portion keeps the ordinary mask
  and prefix. Cleanup must not create a confidential capture: when a control
  changes text, every cleaned capture must map back through the actual
  ANSI/CONTROL/trim removals to one contiguous untouched raw range and exactly
  match a raw capture there. A delimiter inside a token, or a removed OSC
  occurrence elsewhere, withholds the field, while escapes or whitespace
  outside the capture leave storage unchanged.
  The final check scans both rendered and cleaned-rendered text for an
  unmasked capture, treating only the fixed `[REDACTED]` placeholder as
  already masked. Ordinary pattern-only redaction is unchanged. Legacy
  standalone importer bytes stay untouched.
- Page and owner-goal masking check the untouched stored row for the legacy
  `[REDACTED]` marker before projection, so ANSI stripping cannot consume part
  of the mark and expose a credential suffix. A marked row is withheld from
  both reads, without a new schema or storing raw text.
- Drop shaped-empty optional title and status fields; the required summary keeps
  the fixed empty-result error, and memory fields may be empty. The exact UTF-8
  and escaped envelope/page limits still fail closed after masking; bounded
  smaller-page retry remains admission work.
- Save typed memory through the same mask before serialising recap, so raw
  result memory cannot reach persistence.
- Result admission is one private History queue action on the same ordering
  as alert admission and whole import jobs, so there is no second barrier and
  no APP writer or snapshot spans a provider call. The job re-reads the exact
  source and consumed cursor, releases the WAL snapshot, then rechecks scope,
  eligibility (enrollment, exact process/project/session, and a newer session
  for the same native resume ID), the settings value and its save stamp, and
  the stale/paused revision. Every successful settings save, even one that
  keeps the value identical, bumps a small monotonic auto-summary stamp in
  the same writer transaction; admission reads the value and stamp in one
  statement and fails closed on an invalid or exhausted stamp. The update's
  WHERE is the CAS. It commits the cursor
  and recap together, and for complete or partial coverage replaces the
  visible summary, status and title in the same APP transaction; catching up
  advances the internal recap only. Admission reads the vault's ready values
  on that writer transaction, shapes the parsed result again, and checks
  cleaned known literals through actual cleanup runs so an OSC-stripped copy
  cannot vouch for a split visible one. Crossing known spans are withheld
  before longest-first substitution; contained, touching-adjacent and
  straightforward exact forms keep ordinary masking. Title
  and status are checked raw, cleaned and whitespace-folded before the bounded
  shape (a stored value containing whitespace can join on folding); the
  visible summary ends with a final bounded shape, and an empty visible
  summary is rejected.
  A shared cancellation token claims the commit atomically after the last
  write, immediately before returning to COMMIT: cancellation that wins before
  the claim rolls the transaction back, and cancellation after it cannot undo
  a committed result. A batch binds its prepared session/resume/provider so a
  later relink cannot retarget it. Events follow the commit and are best-effort; queue
  diagnostics keep only scalars and a fixed text-free admission error. The
  scheduler and provider wiring stay off.

External MCP build notes (M0.3):
- Built in M7: rmcp 3.12.1 supplies transports, the client handler and
  types. OAuth (discovery, DCR, CIMD, PKCE, exchange, refresh) is Patterm's,
  ported from TS SDK 2.0.0 over reqwest, because rmcp's `AuthorizationManager`
  keeps its discovered resource private, picks the token auth method itself,
  collapses the registration failures the loopback fallback must tell apart,
  and debug-logs the authorisation code.
- Planned at M0.3: rmcp 3.12.1 supplies transports, discovery, PKCE, DCR,
  CIMD, refresh and typed elicitation. Patterm owns redirect selection and the DCR-to-loopback
  fallback, a SQLite credential adapter (issuer, redirect binding, resource
  indicator, confidential-client auth method) over today's `mcp_servers` and
  `mcp_server_credentials` shapes, and one refresh coordinator shared by the
  hub, proxy and helpers with a stale-bearer check. Keep today's scope
  precedence and the full advertised scope on first CIMD admission.
- Parity settings rmcp doesn't default to: refresh on a bare 401 (rmcp needs
  `WWW-Authenticate`), `prompt=consent` with `offline_access`, restore the
  resource indicator after `set_metadata`, turn off auto re-initialise and
  POST replay on 404 sessions, set the response cap deliberately (16 MiB by
  default), and refresh 60 s early.
- `--mcp-bridge` is a transparent relay, not an rmcp peer, and keeps native
  harness elicitation. Legacy HTTP+SSE stays out of scope.
- Before cutover: mocks for concurrent rejection, bare 401, refresh error and
  rotation, restart continuity, cached resource indicators and bridge
  subscriptions, then real providers with disposable accounts, never the live
  registrations.

Secrets and voice notes (M0.6, M0.7):
- The vault key is a file because a headless host has no Secret Service and
  the kernel persistent keyring lasts one boot.
- Revisit proxy expiry only if the proxy accepts `Authorization` for Claude
  (the header it re-runs its helper for), keeps upstream auth separate and
  rejects before forwarding, so a retry can't duplicate a tool call.
- Assistant voice: the shell captures the microphone with `getUserMedia` and
  an AudioWorklet and sends PCM over the WebSocket (decision); the server
  bridges to the realtime API. Confirm early which realtime transport the
  server can use.

**M8. Cutover (server host and desktop host together).** For each host:

1. **Pre-flight:** free disk space of at least 3× `history.db` (about 50 GB
   on devbox), with a per-filesystem calculation alongside it. Compressed
   staging (6.4–6.9 GB instead of 12.5–12.9) should bring the real need to
   about 37 GB with an 8 GiB reserve, but the 3× floor stays until a rehearsal
   on both hosts measures it. Size each filesystem for the backup, the
   retained source directory, base
   staging, rebuilt FTS, assets, bounded WAL, temporary space and the reserve,
   and run pre-flight on each host independently. Re-run embedding parity
   (stored vectors, ranking and query latency) with the shipping build on each
   host. Each host's CPU supports x86-64-v3 (AVX2), the baseline the
   embedding engine is built for. Any desktop data directory with an
   Electron-wrapped `secrets.key` is exported while Electron still exists:
   run `scripts/release/export-secrets-key.cjs` with that app's Electron
   identity and an explicit new 0600 output file, then pass the file to
   `patterm-server import ... --secrets-key FILE`; a wrapped source without
   one is refused. The importer replaces only the staged copy, pins the
   exported bytes and file identity under the source lock, and leaves the
   original wrapped key untouched. Before publishing it must open every
   carried `session_secrets` ciphertext with that staged key and its record
   ID; an empty set is allowed, a mismatch refuses. This export is
   not used to overwrite a TypeScript install; the verified data exchange
   below stays the only handoff.
2. **Drain, then stop.** With both hosts online, wait a bounded time for
   neither to have pending or claimed `peer_messages`. Then stop the TS
   server's service, then its agent and terminal host units, on both hosts;
   all agents stop. Rows still queued are settled by the importer on the frozen
   staging copy, never on the live TS database, under PEER-V3.md's rules; the
   cutover log lists each outcome, and activation asserts that no row is
   queued in either direction. Don't use the app's Quit: it deletes runtime timers, which
   steps 4 and 7 carry over. The importer marks agents that were still running
   as exited, so they can be resumed natively. From here on, the cutover
   behaves like a reboot of both hosts: resumed agents are new processes, and
   timers and peer messages aimed at stopped ones follow TS's rules after a
   reboot.
3. **Back up** with the SQLite online backup (`VACUUM INTO`, as today). Write
   a cutover manifest of source versions, hashes and byte counts, and verify
   both backups and the rollback before activation. Backup and checksums get
   their own measured time budget.
4. **Import** into a sibling staging directory: both databases (every table,
   including `conversation_deletions` tombstones) and every file in the manifest
   below, per `spikes/m0-5-importer/DISPOSITION.md`. History import batches
   still marked running are carried as interrupted, since the TS server has
   quit (Harry, 3 Dec 2026). Keep every ID (vault AAD
   binds ciphertext to record IDs), text bytes, null versus empty, timestamps
   and vector BLOBs exactly. Recover typed state from `argv`, validate links
   between the databases, and seal plaintext credentials before they reach
   staging or its WAL. Import tombstones, source identity and watermarks
   before any watcher runs. Verify coverage per table and counts or digests by
   disposition, and checksums for copied files. Rebuild app and history FTS
   separately, from content, in bounded commits. Bound the WAL with
   explicit transactions, checkpoints and disk checks
   (`wal_autocheckpoint` and `journal_size_limit` alone are not ceilings).
   An interrupted staging is restarted or discarded deterministically.
   History goes straight into the compressed layout: train the dictionary on
   the source, write it with its rows, and build the FTS index from the staged
   rows in bounded transactions. Before the swap, check that every payload
   decompresses to its source bytes, that the FTS index passes its integrity
   check against the view, that the WAL stayed bounded, and that the search
   goldens match. Also check an already-deleted native conversation, an
   incremental scan, an expired timer, a pending native submit, an existing
   sealed secret and a locally stored image.
5. **Swap:** verify the pinned source snapshot and published output. Check
   that the paths share a Linux mount and reserve a unique backup name beside
   live. Block both trees through the shared SQLite runtime-lock inode, place
   the output at the backup name and atomically exchange it with the live
   directory. Fsync the exchange and the completed phase before restoring
   normal SQLite locking on that same inode. The source remains at the backup
   name. Retry by identity after an interruption. See [IMPORT.md](IMPORT.md).
6. **Install** the Rust systemd units and start the server. After the
   verified exchange, the packaged `patterm-server install-service
   --output-dir DIR` renders the permanent `patterm.service` and `patterm.env`
   for that exchanged Rust data directory; install those files explicitly.
   This is separate from the bootstrap installer, which refuses an existing
   TypeScript install rather than overwrite it.
7. **Check:** peer v3 reconnects without re-pairing; `host_identity`,
   `paired_hosts`, `peer_grants`, `project_links`, `peer_messages` and remote
   timer watches (`host_id:process_id`) match; bots and the Personal project
   resume natively; spot-check worktrees and recent transcripts.
8. **Resume** the conversations you want.
9. **Delete** the TS backend, Electron and the bundled Node from the repo and
   the release.

Rollback: stop the Rust server and its host units (TypeScript stays stopped),
check the completed `swapped` marker, the recorded source/output tree
identities, and that both share one empty, non-symlink runtime-lock inode with
two links. An already-exchanged pair is not exchanged again. Then atomically
exchange the live and backup directories, detach the lock link from the
inactive Rust copy by path, sync both sides, and start the TypeScript server at
the live path. Use a fresh target for any later cutover. See
[IMPORT.md](IMPORT.md#rolling-back-after-activation); the lock separation and
retry were checked with synthetic directories.

Rehearse the whole sequence on each host first; budget 25 minutes for the
history import (M0.5 projects 13–18). If a build ever fails embedding parity,
re-embed under a new model key in the background, staged so the old vectors
stay live until it finishes (today's indexer deletes other model keys when it
reconciles).

**Phase 2. Rune.** A time-boxed prototype of the terminal pane and the
conversation view against `patterm-protocol`, with an embedded webview for HTML
figures. Judge it on figures, markdown, diffs, and web and mobile before
committing to it.

## Importer manifest

**Databases:** every table in `app.db` and `history.db`, per the M0.5
disposition (`spikes/m0-5-importer/DISPOSITION.md`): carried, transformed,
rebuilt, or dropped if empty. `COVERAGE.md` maps each table to its milestone.

**Files** (copy, or transform where the format changes):

| Path | Why it matters |
|---|---|
| `server-access.json` | Password and Remote access. The retained `secret` keeps an old file readable, but browser sessions are Laravel rows now, so each browser signs in once more after cutover. |
| `push-vapid.json` | Phone push subscriptions keep working |
| `secrets.key` | Vault key; ciphertext AAD is the record ID, so IDs must not change. If absent, the importer generates a fresh 0600 key to seal migrated credentials. |
| `discord-tokens.json` | **Imported into the vault; the plaintext file is not copied.** |
| `opencode-bridge-token` | OpenCode bridge |
| `secret-proxy.json`, `mcp-proxy.json` | Stable proxy ports and keys |
| `personal/`, `assistant/`, `bots/`, `routines/` | Agent working directories |
| `transcript-images/`, `figure-videos/`, `uploads/` | Content stores |
| `browser/chrome/`, `browser/profiles/` | Chrome install; agents' browser logins |
| `models/` | Embedding model (296 MB) |
| `harness/claude/quiet-replies/`, `harness/acp/settings/` | Harness state |
| `archives/` | Task-removal archives written by TS migration 000017; kept as data |

Not copied: `runtime.lock.db` (recreated), sockets, `terminal-hosts/`,
`runtime/`, per-session `harness/*` files, `debug.log`, `backups/`, and the
orphans `feed-images/`, `harness/{amp,bin,opencode-config}`,
`harness/claude-mcp.json`.

## Platforms

Linux first (systemd user units). macOS (launchd) and Windows (logon task,
named pipes, job objects) come after cutover. Until then, macOS and Windows
stay on the last TS release.

## Working rules during the rewrite

- TS server: bug fixes only until cutover.
- Use `mbx` for Rust builds.
- Contract tests test behaviour (golden JSON, round trips, counts), not source
  shapes.
- New dependencies: licence-checked before adding; no GPL, LGPL or AGPL without
  Harry's approval (AGENTS.md).

## Facts checked against real data

| Assumption | Check | Result |
|---|---|---|
| History can be rebuilt by re-importing transcripts | `history.db` against `~/.claude/projects` | **False.** Claude conversations in `history.db` go back to 1 Sep 2026; transcripts on disk start 20 Oct 2026. Migrate, don't re-import. |
| Data size | Live data directory | `app.db` 166 MB; `history.db` 16.7 GB (+1 GB WAL); ~6.3k conversations, ~1.11M messages, ~694k embedding passage references (M0.2); 87 migrations applied. |
| Code mode needs Node | crates.io, `rust/README.md` | **False.** The `psychoscript` crate is the same language in pure Rust, held to the TS reference by conformance recordings; M0.1 matched 248 real programs. |
| Harnesses need JS SDKs | Adapter sources | **False.** stream-json, JSON-RPC, HTTP + SSE, ACP. |
| Native shim is Node-free | `patterm_mcp.rs:892-936` | **False** at the time: `--mcp-bridge` execed Node. M7 ported it to `patterm-mcp-shim`'s `bridge.rs`, so it is now. |
| Data directory can move | `PersonalProject.ts:17-22` and bot/routine paths | **False.** Working directories derive from it; cutover swaps in place. |
| Paired hosts | `peer_grants` on devbox | desktop host (Linux, active, desktop app) and `windows` (last used 16 Oct 2026, not in use). |
| Free disk for copies | `df -h /` on devbox, 3 Dec 2026 | **False.** 15 GB free; `history.db` is 16.7 GB plus 1 GB WAL. |

## Review dispositions

Plan review by Gemini 4 Neon (High), verdict RED, 3 Dec 2026.

| # | Finding | Disposition |
|---|---|---|
| 1 | New data directory breaks native resume; importer misses files and tables; disk space | **Kept.** In-place swap, importer manifest, per-table disposition (M0.5), pre-flight disk check. Verified `PersonalProject.ts:17-22`. |
| 2 | `--mcp-bridge` execs Node | **Kept.** Native bridge in M7. Verified `patterm_mcp.rs:909-925`. |
| 3 | Whole subsystems missing from milestones | **Kept.** Assigned above, plus the coverage rule so it can't recur. |
| 4 | Code mode in M7 breaks M4 dogfooding | **Kept.** Patterm code mode moves to M3; core tools land with their services; M4 prerequisites added. |
| 5 | Single WebSocket conflicts with the bounded-buffer rule; HTTP surface and ordering missing | **Kept.** HTTP stays for request/response and large reads; "Client transport" section added. |
| 6 | Missing spikes: shell engine, keyring, Codex, ACP; vague M0.1 | **Kept.** M0.4 widened, M0.6 and M0.7 added, M0.1 criteria sharpened. |
| 7 | Underspecified redesign items | **Kept.** Identity file, vault scope, proxy expiry gated on M0.7, `browser_open` contract change, host generations, shell bridge scope, history writer. |
| 8 | Licences and notices missing | **Kept.** In M1 and working rules; shell engine licence is an open question. |
| 9 | Cutover written for one host | **Kept.** M8 runs on both paired hosts with peer checks. |

Re-review of revision 2, verdict YELLOW (0 blockers):

| # | Finding | Disposition |
|---|---|---|
| 1 | `notify_user` and `request_close` in M3 before their services; permission steps blurred | **Kept.** Basic notifications and close requests move to M4; permissions in three steps (M3 policy, M4 prompts, M7 external). |
| 2 | `discord-tokens.json` could be read as copied in plaintext; `secrets.key` may not exist | **Kept.** Own row, imported into the vault; importer generates a key if absent. |
| 3 | `browser_frame` listed on the WebSocket | **Kept.** Moved to HTTP. |

Earlier concerns, still standing:

| Concern | Status |
|---|---|
| Scale: ~73k lines, 262 tools, four harness projections | Kept. Milestones, coverage rule, parallel agents, dogfood from M4. |
| Undocumented Claude and Antigravity control requests | Kept. M0.4 passed; port behaviour line by line. |
| Embedding parity | Passed in M0.2; re-checked at pre-flight, with a staged re-embed as the fallback. |
| Tool catalogue bytes change for live agents | Out of scope: agents stop at cutover. Keep catalogues stable within the Rust era. |
| Adopting live Node hosts | Rejected by decision. |
| Peer v2 compatibility | Rejected: v3, hosts upgrade together. |
| OpenCode never sees memory tools (no identity in its catalogue) | Kept: a bug, fixed in M5. |
| macOS and Windows wait | Kept. See Platforms. |

### App importer review at `c29bd3de`

| # | Finding | Disposition |
|---|---|---|
| 1 | Derived path aliases could delete the source or unowned staging | **Kept.** Check resolved path containment and directory identities. A staging marker must match both the directory and its ownership token before anything is cleared. |
| 2 | Reuse or swap could activate an older import or another source or output | **Kept.** Pin the source path and source/output directory identities, input/output fingerprints and report digest. Reverify before reuse and during interrupted activation. |
| 3 | A publication rename before the `published` marker stranded retries | **Kept.** Recognise the verified output at either legal pathname and sync publication before recording it. |
| 4 | Cross-filesystem activation could strand the live pathname | **Kept.** Check mount IDs and backup placement before relocation. Reserve the unused sibling with a no-replace rename before exchanging it with live. |
| 5 | The old runtime-lock inode stopped guarding the live pathname | **Kept.** The live pathname stays present through the atomic exchange. Both trees share the original runtime-lock inode, with a durable SQLite startup block until the exchange is recorded. A Rust-only flag was rejected because deployed TypeScript does not read it. |
| — | Pending push, pairing and other schema transforms, and a real cutover | **Out of scope.** This round hardens and rehearses the app importer on synthetic fixtures. |

The file and lock assumptions were checked using temporary directories and
synthetic TypeScript migrations. The importer was killed at actual rename
and marker boundaries. A separate Node SQLite process used the deployed
`BEGIN EXCLUSIVE` protocol, including with a connection opened before the
exchange. The filesystem refusal was exercised using directories on two
mounts.

### App importer re-review at `cebe7514`

| # | Finding | Disposition |
|---|---|---|
| 1 | The documented rollback left both trees sharing the runtime lock, so the next cutover refused the live lock | **Kept, documented and checked.** The stopped rollback confirms the completed `swapped` marker, the recorded live/backup identities and an empty shared inode; it refuses a hand rollback while the 512-byte startup gate is still durable, exchanges the trees only in activation orientation, then unlinks `runtime.lock.db` only from the inactive Rust copy. Synthetic activation, gated and already-exchanged fixtures left live with one link and a fresh target passed the start checks. Activation locking is unchanged. |
| 2 | A staging retry could not clear a copied 0555 directory | **Kept.** Cleanup adds owner write and search bits to real directories inside the verified-owned staging before removal, opens them without following symlinks, keeps the existing mount and ownership guards, and never touches the source. A synthetic interruption after a 0555 copy and a symlink-to-source sentinel both cleared, with the source unchanged. |

The rollback was checked with synthetic directories, a synthetic `swapped`
marker and a hard-linked SQLite lock: a naive exchange left `nlink=2` and
failed the next `Swap::start` requirements, a durable 512-byte lock was
refused until activation finished, and the documented unlink with
`mv -T --exchange --no-copy` left `nlink=1` and passed them with a fresh
target. Exchanging into rollback orientation, then checking the recorded
identities, prevented a second exchange. Cleanup was checked by recreating the
interrupted staging layout and running the retry's clear path with a 0555
directory, a SQLite file inside it, a nested 0555 directory and symlinks
pointing at the source; the old path returned `EACCES`, while the new path
cleared the staging and left the source modes, bytes and directories
unchanged.

### App importer integration at `f5ecbb30`

| # | Finding | Disposition |
|---|---|---|
| 1 | An orphaned `history.db-wal`/`-shm` was skipped, so an app-only run could publish an incomplete split snapshot | **Kept.** With `history.db` absent, either sidecar is a named history seam and blocks a non-rehearsal run; with it present, the file copier skips them, the read-only history importer replays a complete WAL through SQLite, and a complete directory reports no history seam. The pre-wiring importer reported one. The combined wiring now stages a present `history.db`; sidecars are never copied or applied as files. Synthetic WAL-only, SHM-only, both and no-history fixtures were checked through the CLI, and a conversation committed only to `history.db-wal` was carried. |
| 2 | The deferred pairing credential's documented AAD was the bare host ID | **Kept.** `IMPORT.md` now names `paired_hosts/<host_id>/credential`, matching PEER-V3 and the landed reader. Implemented by the M8 peer slice (`patterm/rr-m8-peer-import`). |

### App importer peer tables at `66fb99fb`

| # | Finding | Disposition |
|---|---|---|
| 1 | The five paired-host tables stayed deferred after their Rust schema landed | **Kept.** `host_identity`, `peer_grants` and `project_links` carry unchanged; `paired_hosts.credential` is sealed under `paired_hosts/<host_id>/credential`; only queued `peer_messages` settle, by PEER-V3's direction and attempt rules, with each `(id, direction)` outcome in the report and no queued row allowed to verify. The usage tables and `history.db` are carried by the combined wiring; bots A2 and bots B remain seams. |

### App importer peer reuse at `4e6ab86d`

| # | Finding | Disposition |
|---|---|---|
| 1 | A strict retry could reuse a pre-peer rehearsal report that omitted paired-host data | **Kept.** Strict Verified/Published reuse now loads the authenticated report and refuses non-empty recorded seams before publication or swap, telling the operator to use a fresh target. Clean strict reuse and rehearsal reuse remain; activation gates are unchanged. Synthetic Verified, Published, clean-control, rehearsal and swap fixtures were checked. |

### Combined app+history staging (integration composition)

Composed privately on integration `7404218a` from the reviewed importer
`e9129ce3`; the vault-aware history API from `81d02113` is ported onto the
integration's current shared `Redactor`/title planner, with no duplicate
planner code and the pins unchanged.

- **Delivered:** `patterm_history::import_with_known_values`, a complete
  `Selection::All` entry point whose caller holds the source runtime lock and
  supplies a fresh target inside its owned stage. It applies the shared
  `Redactor` and provider title caps before writing or indexing, reports
  `titles_redacted`, verifies stored titles through the transformed digest and
  index integrity check, and compares message search body-only with count/ID
  diagnostics. Native caps are 120/160 UTF-16; exact 500 learned titles use
  `titles::learned_title_cap`, while legacy learned titles shorter than 500
  without provenance hide a terminal proper known-value prefix of at least 8
  UTF-16 units on the raw title, covering 498/499 post-normalisation cases
  without globally clipping ordinary titles. Exact caps admit suffixes of any
  length. One shared stored-title planner unions complete known-value spans
  (self-overlaps included), the clipped suffix and pattern confidential
  interiors before replacement, preserving capture prefixes/suffixes and
  failing the whole field on pattern errors. The union is replaced once, then
  the shared pattern pass runs on the rendered union before the cap, so a
  token newly bounded by a mask is caught. Limitation: a short legitimate
  title ending in at least 8 units of a known value is indistinguishable from
  a clip and is masked, while an unproven clipped suffix below 8 units is not
  recovered. Titles longer than 500 use the same planner with suffix discovery
  disabled. Empty strings stay distinct from NULL. The current boot repair
  already uses `stored_native_title`/`stored_learned_title` and the shared
  cap/floor rules; the legacy `import`/`import:history` path keeps bucket
  selection, staging/retry and raw parity/JSON output.
- **Parent wiring:** implemented. The four usage/source tables and the
  TypeScript migration ledger are the integration's current carries
  (`d379622a`/`ca8c2fb5` lineage); the composition adds no duplicate carry.
  The combined stage imports `history.db` with `import_with_known_values` after
  reading the readable values from the staged app vault in process, audits six
  cross-database joins by identity, and fails only references that joined
  before staging and not after. The source runtime lock, identity/report
  phases, rehearsal refusal and activation gates are unchanged. A strict
  Published rerun reuses the stored report with the output bytes and inode
  unchanged; a rehearsal rerun reuses a saved report carrying usage/history
  omissions, while a non-rehearsal reuse of it is refused in Published and
  again in Verified before the partial is renamed. The source pin covers the
  main files and non-empty WAL bytes. Beside its main database, SHM and any
  zero-length WAL are coordination files and are excluded from the pin. A
  sidecar without its main database is an orphan, a named history seam, and
  is pinned as one. A read-only open that materialises an empty WAL beside
  its database therefore cannot refuse an unchanged source. A saved marker
  that included an already-present empty WAL keeps working: the saved-pin
  check retries the exact legacy digest only for the same directory with a
  regular zero-length non-orphan WAL. Non-empty, malformed, removed and
  orphan sidecars still refuse. A published output pin ignores only a
  deliberate empty WAL/WAL-index coordination pair created by read-only
  inspection; before either normal or legacy acceptance, every present
  SQLite main and WAL/SHM leaf must be a regular, singly linked file owned by
  this process and not a symlink (`runtime.lock.db` is separate). A changed
  main database, non-empty WAL, orphan, symlink, hard link or fabricated
  artifact still fails, and an older output pin is accepted only by its exact
  legacy digest before any changed pair.
- **Dangling links:** nullable `conversations.session_id` and batch/file
  `source_id` columns keep their nulls, as TypeScript's
  `ResumeIdCaptureService` already models a missing resume ID. A stored,
  non-null ID that points nowhere is kept with the history row and reported
  as `source_missing`; it is not turned into a refusal or nulled, and dropping
  the row is out of the question. The owner's rehearsal decides whether to act
  on those historical counts; only a newly detached reference fails a run.

## Open questions

None. Answered 3 Dec 2026 and moved to "Decisions taken": LGPL approved for
the shell; `windows` not in use; the desktop host runs the desktop app (so its
`secrets.key` may be Electron-wrapped and is exported in pre-flight); OpenCode
missing memory tools is a bug.

## Risks found while starting M0

- **Disk on devbox.** 15 GB free on `/` (97% used), less than one copy of
  `history.db`. The live data directory is on the same disk, so a full disk
  breaks the running server's writes. M0 spikes read the live databases with
  `mode=ro` and short transactions instead of copying them, and M0.5 measures a
  sample and extrapolates. The M8 pre-flight (3× `history.db`, about 50 GB)
  failed then. Update, later on 3 Dec: 55 GB free after clean-up, which meets
  the floor. Compressed staging should lower the real need to about 37 GB.
