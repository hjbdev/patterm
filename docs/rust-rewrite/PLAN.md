# Patterm in Rust: rewrite plan

Status: revision 3 (after review and re-review). No code yet.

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
| Sign-ins | Survive the cutover. |
| Paired hosts | Cut over together: devbox and pc-cachy. The `windows` host is not in use; it is unpaired at cutover. |
| pc-cachy | Runs the desktop app today, with the runtime embedded in Electron. After cutover it runs the Rust server as a systemd unit plus the shell, keeping its existing Electron data directory (`~/.config/<app name>`) as the server's data directory so native resume survives. |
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
- **Sign-ins.** Same scrypt hash, HMAC cookie format and `server-access.json`.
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
| Secrets at rest | Plain JSON: MCP OAuth tokens, `mcp_servers.{env,headers,oauth_client_secret}`, `discord-tokens.json`, `paired_hosts.credential` | All sealed by the vault. The server's data key stays a 0600 file unless a persistent unlocked keyring exists (spike M0.7); the desktop shell may use the OS keyring. |
| Codex launch | `PATTERM_MCP_IDENTITY` in argv in three places (`CodexAppServerService.ts:2045`, `McpDelivery.ts:164,171`) | `PATTERM_MCP_IDENTITY_FILE` (0600) read by `patterm-mcp-shim`, used at all three sites. |
| MCP helper ops | Any live agent can get any server's headers or exec env | Checked against the servers delivered to that caller. |
| Proxy credentials | Never expire | Expire only if M0.7 shows Claude and Codex re-run their header helpers; otherwise unchanged. |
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
  requests that never block the ordered lane (conversation subscriptions with
  their snapshot reads, up to 4 at once); presence, unordered.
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
rmcp, `psychoscript` (Rust crate), a CDP client, `web-push`, `minisign-verify`,
`chrono-tz`. Shell engine and keyring per M0.6 and M0.7.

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

**M0. Spikes.** Each answers one question with a small program.

1. **Code mode:** use the `psychoscript` Rust crate directly (`rust/` in
   anomalyco/psychoscript). The TypeScript package is its reference, and
   conformance recordings from it keep the two in step, so this is a small
   port check, not a feasibility question. Every API Patterm uses has a named
   Rust counterpart: `Namespace`, `HostFunction` (a `Future`),
   `Failure::missing`, `Translate`, `Limits::max_output_bytes`, and dropping
   the future to cancel. The pausable timeout stays Patterm's own, as it is
   today: a tokio deadline around the run that pauses while a permission prompt
   waits (`McpCodeModeService.ts:244-367`). Check that today's `execute`
   programs give the same results, and pin the crate version (the npm and
   crate version numbers are separate tracks).
2. **Embeddings:** candle or llama-cpp-2 reproduces the stored EmbeddingGemma
   vectors. If not, plan a background re-embed of ~506k passages under a new
   model key.
3. **MCP client:** rmcp covers streamable HTTP, OAuth discovery, PKCE, DCR and
   CIMD with the loopback fallback, and reads today's stored credentials.
4. **Harness hosts:** drive from Rust (a) `claude -p` stream-json with
   permission prompts, `control_request` subtypes and resume, and (b) `agy acp`
   with its subagent and prompt-receipt handling.
5. **Importer:** stream a copy of the 16.7 GB `history.db` into the new schema;
   time it and measure peak disk use. Produces the per-table disposition list.
6. **Shell engine:** open the Vue production build in tao + wry on Linux
   (Wayland and X11; wry uses WebKitGTK there) and check WebGL terminal
   rendering and resize, `@pierre/diffs` and shiki (WASM), `/figure-frame` with
   video, clipboard, and WebRTC microphone for assistant voice. If WebKitGTK
   fails, try CEF (Chromium) instead.
7. **Codex, proxy and keyring:** Codex `app-server` over WebSocket on a Unix
   socket from Rust; `PATTERM_MCP_IDENTITY_FILE` with no token in argv; whether
   Claude and Codex re-run `headersHelper` when a credential expires; headless
   keyring behaviour across reboots.

8. **Laravel Rust** (`laravel-rust` 0.1.5, beta: 0.1.0 published 29 Nov 2026,
   0.1.5 on 3 Dec; MIT; on Axum and Tokio. **Passed; adopted.** See
   `SPIKES.md`.) Original brief: the framework for `patterm-server`: routing, typed
   validation, container, events and listeners, migrations, models, console
   commands, testing. Build a throwaway app that must pass every one of these
   or the framework is out:
   - Loopback plus extra listeners, a per-connection hook for the loopback uid
     check, Host/Origin checks, and routes with no session, CSRF or `APP_KEY`
     cookies (Patterm's own scrypt + HMAC cookie must survive).
   - A raw WebSocket handler through Axum's `WebSocketUpgrade` extractor, with
     binary frames and bounded buffers.
   - SQLite through SQLx: FTS5, triggers, Patterm's pragmas, `VACUUM INTO`, a
     connection holding `begin exclusive` for the process lifetime (runtime
     lock), two databases with a single-writer pool and read-only pools, and
     acceptable query speed on a copy of the 16.7 GB `history.db`.
   - Long-lived services started at boot (MCP socket, host clients, timers)
     with ordered shutdown and custom exit codes (75 to restart under
     systemd).
   - Queues and scheduling, if used, run in the server process: no separate
     worker.
   - Contract tests run on its parallel test harness.

   Out of scope whatever the result: Inertia, Reverb broadcasting and the
   Pusher protocol (Patterm's socket has its own ordering, control and
   terminal frames). The framework is confined to the server app; the
   terminal, host, shim, harness and history engines stay plain crates.

9. **History storage and search** (added 3 Dec 2026). On the M0.5 sample,
   compare today's layout with two candidates, both through SQLx:
   (1) SQLite with zstd-compressed messages (trained dictionary) and a leaner
   FTS5 index that no longer keeps its own copy of the text; (2) Tantivy for
   keyword search beside SQLite. Measure size, build and incremental write
   cost, search latency and result parity with today's search. Turso is out of
   scope. A side probe found 4–4.4× on real messages and that the FTS5 content
   copy (3.26 GB) duplicates the text (`SPIKES.md`). Harry leaned towards
   Tantivy without raw tool output, so the spike added that variant.
   **Passed; compressed SQLite adopted** (identical results, 6.4–6.9 GB). See
   `SPIKES.md`.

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

**M2. Terminals.** `patterm-host` terminal role (from terminal-core), process
spawn/stop/restart, terminal frames and control ownership, workbench snapshot
and patches, runtime reconciliation, command palette core (including Quit and
restart-all).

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

**M8. Cutover (devbox and pc-cachy together).** For each host:

1. **Pre-flight:** free disk space of at least 3× `history.db` (about 50 GB
   on devbox), with a per-filesystem calculation alongside it. Compressed
   staging (6.4–6.9 GB instead of 12.5–12.9) should bring the real need to
   about 37 GB with an 8 GiB reserve, but the 3× floor stays until a rehearsal
   on both hosts measures it. Any desktop data directory with an
   Electron-wrapped `secrets.key` is exported while Electron still exists.
2. **Quit** the TS server; all agents stop.
3. **Back up** with the SQLite online backup (`VACUUM INTO`, as today), with
   checksums.
4. **Import** into a sibling staging directory: both databases (every table,
   including `conversation_deletions` tombstones) and every file in the manifest
   below. Verify row counts per table and checksums for copied files.
   History goes straight into the compressed layout: train the dictionary on
   the source, write it with its rows, and build the FTS index from the staged
   rows in bounded transactions. Before the swap, check that every payload
   decompresses to its source bytes, that the FTS index passes its integrity
   check against the view, that the WAL stayed bounded, and that the search
   goldens match.
5. **Swap:** move `~/.local/share/patterm-server` to
   `~/.local/share/patterm-server.ts-backup-<date>`, then move staging into
   place. The live path never changes.
6. **Install** the Rust systemd units and start the server.
7. **Check:** peer v3 reconnects without re-pairing; `host_identity`,
   `paired_hosts`, `peer_grants`, `project_links`, `peer_messages` and remote
   timer watches (`host_id:process_id`) match; bots and the Personal project
   resume natively; spot-check worktrees and recent transcripts.
8. **Resume** the conversations you want.
9. **Delete** the TS backend, Electron and the bundled Node from the repo and
   the release.

Rollback: stop the Rust server and swap the backup directory back. Never run
the TS server against the Rust data directory.

**Phase 2. Rune.** A time-boxed prototype of the terminal pane and the
conversation view against `patterm-protocol`, with an embedded webview for HTML
figures. Judge it on figures, markdown, diffs, and web and mobile before
committing to it.

## Importer manifest

**Databases:** every table in `app.db` and `history.db`. M0.5 produces the
per-table disposition (carried as-is, transformed, or dropped with a reason).
Empty legacy `conversation*` tables in `app.db` are dropped.

**Files** (copy, or transform where the format changes):

| Path | Why it matters |
|---|---|
| `server-access.json` | Password and cookie secret; sign-ins survive |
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
| Data size | Live data directory | `app.db` 166 MB; `history.db` 16.7 GB (+1 GB WAL); ~6.3k conversations, ~1.11M messages, ~506k embedding passages; 87 migrations applied. |
| Code mode needs Node | crates.io, `rust/README.md` | **False.** The `psychoscript` crate is the same language in pure Rust, held to the TS reference by conformance recordings; M0.1 checks Patterm's programs. |
| Harnesses need JS SDKs | Adapter sources | **False.** stream-json, JSON-RPC, HTTP + SSE, ACP. |
| Native shim is Node-free | `patterm_mcp.rs:892-936` | **False.** `--mcp-bridge` execs Node; ported in M7. |
| Data directory can move | `PersonalProject.ts:17-22` and bot/routine paths | **False.** Working directories derive from it; cutover swaps in place. |
| Paired hosts | `peer_grants` on devbox | `pc-cachy` (Linux, active, desktop app) and `windows` (last used 16 Oct 2026, not in use). |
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
| 9 | Cutover written for one host | **Kept.** M8 runs on devbox and pc-cachy with peer checks. |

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
| Undocumented Claude and Antigravity control requests | Kept. M0.4; port behaviour line by line. |
| Embedding parity | Kept. M0.2; fallback is a background re-embed. |
| Tool catalogue bytes change for live agents | Out of scope: agents stop at cutover. Keep catalogues stable within the Rust era. |
| Adopting live Node hosts | Rejected by decision. |
| Peer v2 compatibility | Rejected: v3, hosts upgrade together. |
| OpenCode never sees memory tools (no identity in its catalogue) | Kept: a bug, fixed in M5. |
| macOS and Windows wait | Kept. See Platforms. |

## Open questions

None. Answered 3 Dec 2026 and moved to "Decisions taken": LGPL approved for
the shell; `windows` not in use; pc-cachy runs the desktop app (so its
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
