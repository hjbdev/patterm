# M0 spike results

Each spike's full write-up is `spikes/<dir>/FINDINGS.md`. **Folded:** every
spike's recommended plan changes are in `PLAN.md` (3 Dec 2026). The two
"What the redesign changes" rows that waited on M0.7 (secrets at rest, proxy
credentials) now state its result. Not folded: M0.8's plain Axum, rusqlite and
`oneshot` tests (they conflict with Harry's decisions); M0.4's replay fixtures
(a test type outside the approved set, so it needs the orchestrator's OK); and
M0.4's size estimates, which stay in its FINDINGS.

| Spike | Verdict | Summary |
|---|---|---|
| M0.1 Code mode | **PARTIAL** (adopt) | Pin `psychoscript =0.2.0`. All 200 successful real programs match npm 0.4.0 exactly; the 48 differences are error wording only (the crate release predates npm 0.4.0's messages). 17× faster per program, 58× faster cold. |
| M0.2 Embeddings | **PASS** | Rust on llama.cpp v0.7.0 reproduced 520 stored passage vectors and 20 query vectors bit for bit; same top-10 for every query. Keep model key `bee42637390f8f4c`; no re-embed. |
| M0.3 MCP client | **PARTIAL** (adopt) | rmcp 3.12.1 passes every wire flow on local mocks; Patterm keeps redirect policy, credential adapter and one refresh coordinator (~1.4–2.3k lines in M7). |
| M0.4 Harness hosts | **PASS** | A plain tokio host drove `claude -p` (33/33 checks) and `agy acp` (18/18) live, including permissions, elicitation, steer receipts, subagents, interrupt and resume. |
| M0.5 Importer | **PASS** (extrapolated) | Full history import projects to 13–18 minutes (plan for a 25-minute window); new `history.db` about 13 GB; cutover needs ~43–50 GB free. Per-table disposition in `spikes/m0-5-importer/DISPOSITION.md`. |
| M0.6 Shell engine | **PARTIAL** (decision: Harry) | tao + wry on WebKitGTK runs the Vue client headless: WebGL terminal, diffs, H.264 video, clipboard, notifications, links, single instance. No WebRTC (assistant voice breaks) and no WebGPU. Stock CEF has WebRTC but no H.264. Real-desktop checklist for the desktop host pending. |
| M0.7 Codex, proxy and keyring | **PASS** | Rust drove the real Codex app-server (approval, interrupt, resume); identity file kept every token out of argv; proxy credentials keep no TTL; vault key stays a 0600 file. |
| M0.9 History storage and search | **PASS, compressed SQLite adopted** (Harry, 3 Dec) | Compression plus FTS5 reading the compressed messages: 16.8 → 6.4–6.9 GB with identical results and snippets. Tantivy: 5.8–6.4 GB, 5× faster p95 search, but different ranking and snippets and a sync worker. Dropping raw tool output saves ~0.5 GB more and loses error-message searches. |
| M0.8 Laravel Rust | **PASS, initially adopted (3 Dec); later superseded** by plain Axum + SQLx | Every criterion passed, mostly by routing around the framework (`into_router()`, own WebSocket, named DB pools). Later stripped in favor of plain Axum + SQLx + `Arc<AppState>` (see below). |

## M0.1 Code mode

- **Pin** crates.io `psychoscript = "=0.2.0"` (source revision `24d94bc`); no
  unreleased fix needed.
- **Corpus:** 248 distinct real Patterm `execute` programs mined read-only
  from history (kept private, gitignored), plus 25 synthetic probes.
- **Parity:** every successful result matches npm 0.4.0. The 48 failures differ
  only in message text (newer npm adds an `Error:` prefix and a stack frame);
  error kinds and suggestions are identical. Against the crate's own matching
  TS source, Rust matches all 248 and all 25 probes. Accept the wording change,
  or move to a later crate release when one ships.
- **Host shape passed:** lazy `patterm` namespace with `missing` suggestions,
  external `UnknownTool`, translate settings, 128,000-byte output budget, a
  tokio deadline that pauses during approvals (overlapping approvals too) and
  keeps the budget spent before them, and cancellation by dropping the future.
- **Trap:** convert results with `Data::to_json_string()`, not through
  `serde_json::Value`, or lone UTF-16 surrogates are lost.
- **Speed:** 0.074 ms vs 1.263 ms median per program; 6.7 ms vs 391 ms for a
  fresh process to first result.
- `self_cell` is Apache-2.0 OR GPL-2.0-only; use it under Apache-2.0.

## M0.2 Embeddings

- **Exact match.** Rust calling the llama.cpp v0.7.0 C ABI (the same CPU build
  `node-llama-cpp` 3.22.2 ships) matched stored vectors bit for bit: cosine 1.0
  everywhere, max component delta 0, identical top-10 under both the Float32
  and the worker's Int8 scoring.
- **Engine route:** `llama-cpp-2` 0.1.161 bundles llama.cpp v0.6.0-dev, which
  lacks the `gemma-embedding2` architecture, so it cannot load the model. M6
  builds a pinned llama.cpp (MIT) from source behind a small Patterm-owned FFI
  layer, or uses a later `llama-cpp-2` once it carries v0.7.0+, re-running the
  parity check either way.
- **Contract to port (M6):** passage chunking (JS `\s+` collapse, UTF-16
  limits, 1,000–1,200 sentence cut, SHA-256 of UTF-8), prompts
  `title: none | text: ` and `task: search result | query: `, 1,020/508 token
  caps plus BOS/EOS, mean pooling, 768 → 512 Matryoshka truncation with Float64
  L2 norm, 2,048-byte float32 BLOBs, Int8 search matrix, 0.65 floor.
- **Counts:** 694,470 passage references today (the plan's 506k was older);
  unique hashes fewer.
- **Throughput** (4 threads, shared box): Rust 2.07, TS 2.85 passages/s overall,
  Rust faster per median batch; noisy. A contingency re-embed would take about
  68–93 hours, so keep it staged behind the old vectors if ever needed.
- **Before cutover:** re-run parity with the shipping Rust build on both paired hosts.

## M0.3 MCP client

**Adopt rmcp 3.12.1** (Apache-2.0) for transports, discovery, PKCE, DCR, CIMD,
refresh and typed elicitation. PARTIAL only because application policy stays
Patterm's, as expected.

- **Passed on local mocks:** DCR, CIMD, RFC 8414 → OIDC fallback, both
  DCR-to-loopback CIMD fallback triggers, S256 PKCE, Streamable HTTP with JSON
  and SSE, mid-session 401 with refresh and rotation, stdio.
- **Stored credentials:** all 14 server rows and 11 credential rows decode in
  Rust; all 10 token records map to rmcp types offline. Keep today's
  `mcp_servers` / `mcp_server_credentials` shapes at cutover.
- **Patterm still owns (M7):** redirect selection and the loopback fallback
  trigger; a SQLite credential adapter (issuer, redirect binding, resource
  indicator, confidential-client auth method); one refresh coordinator shared
  by hub, proxy and helpers with a stale-bearer check; the hub; the proxy; and
  `--mcp-bridge` as a transparent relay, not an rmcp peer.
- **Parity traps:** rmcp only refreshes on a 401 with `WWW-Authenticate`
  (TS also retries a bare 401); no `prompt=consent` with `offline_access`;
  resource indicator not restored by `set_metadata`; auto re-initialise and
  POST replay on 404 sessions are on by default (turn off for parity); 16 MiB
  response cap by default; refresh timing differs (TS refreshes 60 s early).
- **Before cutover:** more mock coverage (concurrent rejection, bare 401,
  restart continuity, bridge subscriptions) and a test against real providers
  with disposable accounts, never the live registrations.
- **M7 outcome:** rmcp is used for transports, the client handler and types.
  OAuth was ported from the TS SDK over reqwest instead of
  `AuthorizationManager`: rmcp keeps the discovered resource private, chooses
  the token auth method from metadata, collapses the registration failures
  the loopback fallback classifies, and debug-logs the authorisation code.

## M0.4 Harness hosts

Live runs: Claude Code 2.1.329 on haiku, Antigravity 1.5.23 on
gemini-4-hydrogen.

- **Claude, 33/33:** Patterm's exact flags and env; `initialize`,
  `get_settings`; permission allow and deny; AskUserQuestion; ExitPlanMode;
  MCP elicitation; `set_model`, effort, permission mode, session title;
  interrupt with a pending prompt and mid-stream; background task and
  `stop_task`; `--resume` in a new process. `request_user_dialog`,
  `hook_callback` and `mcp_message` checked against fixtures only.
- **Antigravity, 18/18:** `initialize` with the system-prompt extension;
  `session/new`; permissions; `ask_question` elicitation; a mid-turn steer whose
  receipt (a Rust port of the inbox protobuf) confirmed in 3 ms; cancel in
  32 ms; a subagent seen as a tool call and on disk; `session/load` in a new
  process replaying 19 updates. Every frame parsed into
  `agent-client-protocol-schema` v1 types.
- **Use** `agent-client-protocol-schema` (types only) with Patterm's own
  JSON-RPC loop, not the `agent-client-protocol` SDK, which owns ids and the
  loop and isn't tokio.
- **Surprises:** a resumed Claude session with a background task emits a
  zero-turn `result` first, so match results by uuid (TS already does);
  `session/load` resets agy's model and effort (why `AcpSessionSettings`
  exists); agy receipts, steers and subagents rest on private files, so add a
  start-up self-check that fails loudly after an agy upgrade; Claude knows about
  100 control subtypes, so keep the catch-all error reply.
- **Size:** about 3.5–4k lines (Claude) and 3.8–4.3k (Antigravity) in Rust.
- **Not exercised:** Claude `auto` mode, compaction, `api_retry`; agy
  workflows, swarm and image receipts.
- Fixtures are committed. The live captures stay on disk but out of git (the
  repo is public and they list personal skills and home paths); redact them
  before they become M4 replay fixtures.

## M0.5 Importer

Method, forced by 15 GB free disk: a full paged read of the live databases
(short read-only transactions, longest page 1.5 s) plus two rusqlite sample
imports of about 5% of conversations each, with an FTS5 rebuild.

- **Reads:** all of `history.db` in 322 s (16.9 GB of values, 52 MB/s); the
  `app.db` snapshot in 1.5 s. The old FTS index is 8.5 GB of that.
- **Sample imports:** 505 MB and 1.12 GB staged; WAL peaks 14 and 34 MB; both
  passed foreign-key and FTS5 integrity checks.
- **Projected full import:** 13–18 minutes for copy plus FTS rebuild; budget 25
  minutes in rehearsal. Backup, checksum and vault conversion times are not yet
  measured.
- **Projected disk:** new `history.db` about 12.5–13 GB (smaller than today, as
  FTS is rebuilt rather than copied); about 34 GB of new space and 55 GB total
  footprint during cutover; pre-flight needs ~43 GB free (46 GB with a second
  asset copy). Keep the plan's 3× (~50 GB) as the floor.
- **Importer must:** rebuild FTS from content rather than copy it; carry
  tombstones and import watermarks before any watcher runs; keep every ID (vault
  AAD binds ciphertext to record IDs); seal migrated plaintext credentials before
  they reach staging or its WAL; keep text bytes, null vs empty, timestamps and
  vector BLOBs exactly; bound the staging WAL with explicit transactions and
  checkpoints; make the directory swap crash-safe with an fsynced phase marker.
- **Before cutover:** a full rehearsal on each host with enough free disk.

## M0.8 Laravel Rust

`laravel-rust` 0.1.5 (0.1.0 was 29 Nov 2026, 0.1.5 on 3 Dec; the plan had the
date wrong). Every gate criterion passed, but:

- **Escape hatches everywhere:** one listen address only, so multiple
  listeners and the uid hook needed `into_router()` plus our own `axum::serve`;
  three default middlewares had to go (`TrustHosts` 400s every non-`APP_URL`
  host in production; `TrimStrings` and `ConvertEmptyStringsToNull` rewrite
  JSON); no service lifecycle API; queues need a separate `queue:work` process
  and the scheduler is cron-driven; `laravel::db` panics inside a WebSocket
  `on_upgrade` (open issue #462); transactions are always `BEGIN DEFERRED`
  (#466); the read/write split shares one pool limit.
- **Fit:** its DB, models and `resolve` need a task-local `Context`, which
  would tie engine crates to the framework. What's left is Axum.
- **Cost:** 460 vs 117 crates; 12m17s vs 2m04s build CPU; 28.4 vs 4.0 MB
  stripped binary. Beta: five releases in four days, 53 open issues.
- **SQLx vs rusqlite on the live `history.db`:** SQLite-bound queries tie (FTS
  rank on a common term ~115 ms both), but SQLx adds ~7 µs per statement (30
  point lookups 0.07 vs 0.27 ms). That matters for the history writer.
- **Proved for M1, keep:** a custom `axum::serve::Listener` with the loopback
  uid check off the accept path; one `axum::serve` per listener with a shared
  shutdown signal; Host/Origin as a global layer; Patterm's scrypt + HMAC
  cookie verified against Node-minted cookies and hashes; WebSocket writers on a
  bounded `mpsc` where a full queue disconnects the client (slow consumer
  dropped after 62 of 5,000 frames with a 32-frame queue); ordered services with
  exit 75 on restart; FTS5, triggers, Patterm's pragmas, `VACUUM INTO` and the
  lifetime `BEGIN EXCLUSIVE` lock (cross-process against Node).
- **Recommended rules if not adopted:** no async SQL driver; rusqlite with one
  writer thread per database and `SQLITE_OPEN_READONLY` readers; contract tests
  via `tower::ServiceExt::oneshot`.
- **Decision (Harry, 3 Dec 2026): adopt Laravel Rust.** Patterm's own
  WebSocket runs through Axum's `WebSocketUpgrade` inside a Laravel route; no
  Reverb or broadcasting. Socket tasks get their own database handle (issue
  #462). Disabling `TrustHosts`, `TrimStrings` and `ConvertEmptyStringsToNull`
  is configuration in `configure()`.
- **Superseded:** `laravel-rust` (`laravel`, `laravel_database`) was later
  removed in favor of plain `axum`, `sqlx` (`Database` writer/reader pools in
  `patterm-server`, plain SQLx in `patterm-history`), and explicit `Arc<AppState>`
  (`App`), keeping all proven behavior (checked listeners, bounded sockets,
  `owner_sessions`, SQLx migrations, and contract tests via `oneshot`).

## Side probe: compressing history (3 Dec 2026)

Where `history.db`'s 16.8 GB goes (from M0.5's disposition): FTS5 index data
5.26 GB, FTS5 content shadow 3.26 GB (a second full copy of the indexed text,
because the table is not external-content), `conversation_messages` 3.48 GB,
embedding vectors 1.20 GB, everything else under 0.3 GB.

zstd on 20,000 random real messages (83.4 MB of text, metadata and tool
summaries; Python 3.14 `compression.zstd`, libzstd 1.5.7):

| Method | Ratio |
|---|---:|
| Per row, level 3, no dictionary | 2.68× |
| Per row, level 3, 112 KB trained dictionary | 3.99× |
| Per row, level 9, 112 KB trained dictionary | 4.43× |
| Per conversation block, level 3 | 3.71× |
| Per conversation block, level 19 | 4.12× |

Per-row compression with a trained dictionary beats whole-conversation blocks
and keeps random access to single messages.

## M0.6 Shell engine

Measured on its own Xvfb display with software GL, against a throwaway TS
server. This box has no GTK or WebKitGTK, so the spike ran inside a
bubblewrap overlay of 80 pinned Arch packages (`sysroot/fetch.sh`).

- **Works (wry 2.4 MB binary on system `webkit2gtk-4.1` 2.52.6):** Vue client
  and sign-in; WebGL1 and WebGL2, with the terminal on its WebGL backend,
  reflowing on resize; `@pierre/diffs` with shiki's WASM engine in a worker;
  H.264 figure video (via `gst-libav`); clipboard both ways; `getUserMedia`
  through the shell's permission handler; native and Web notifications with
  click-to-navigate; external links via `xdg-open`; single-instance focus;
  closing the window leaves the server running.
- **Missing in WebKitGTK:** `RTCPeerConnection` (Arch's build, like other
  distros', leaves WebRTC off; upstream gates it behind a private experimental
  option), so **assistant voice breaks**; no WebGPU (WebGL is the production
  path); no Push API.
- **CEF compared:** has WebRTC, but stock CEF can't play H.264 or AAC (figure
  videos show a blank player), ships a 285 MB `libcef.so` (1.6 GB
  distribution) and needs a Chromium update every release.
- **Fixes M1 needs:** a persistent `WebContext` directory (wry keeps cookies in
  memory by default, so sign-in was lost on restart); a dark window background
  (white flash on resize otherwise); origin-scoped permission handler;
  main-frame-only link policy; a `window.pattermShell` bridge.
- **Options for voice** (Harry's call): mic audio over the WebSocket through
  the server, which then talks to the realtime API (the spike's suggestion;
  check Codex realtime supports that transport); CEF with proprietary codecs
  built in; or no voice in the shell until Rune.
- **Licence notices:** MPL-2.0 crates (`cssparser`, `selectors` and others) and
  LGPL WebKitGTK, GTK and GStreamer.
- **Pending:** Harry runs the real-desktop shell checklist on
  the desktop host (real GPU, Wayland and X11, mic, resize, fractional scaling, IME).

## M0.9 History storage and search

Two samples (about 10% and 4% of messages), SQLx 0.9.1 with bundled SQLite
3.54.1, Tantivy 0.27.0 (MIT), zstd with a 112 KiB trained dictionary. Search
contract ported from `AgentHistoryReadService` and `HistoryFtsMatches`; 59
query cases. Full write-up and per-query diagnoses in
`spikes/m0-9-history-search/`.

| Layout | Full history (inferred) | Search p95 | Top-20 match with today | Snippets identical |
|---|---:|---:|---:|---:|
| Today, rebuilt fresh | 12.5–12.9 GB (live file 16.8) | 42 ms | 100% | 100% |
| SQLite: compressed + FTS5 reads them | 6.4–6.9 GB | 43 ms | 100% | 100% |
| SQLite, tool output capped | 5.9–6.3 GB | 28 ms | 58% | 91% |
| SQLite, no word positions | 5.5–6.1 GB | 1.9 s | phrases and paths fail | — |
| Tantivy, full | 5.8–6.4 GB | 8 ms | 75% | 10% |
| Tantivy, no raw tool output | 5.3–5.8 GB | 6 ms | 36% | 10% |

- **SQLite, compressed + external content:** identical ranks and snippets on
  every query in both samples and all 190,464 scoped matches. The decompress
  function registers through SQLx (`lock_handle` → `as_raw_handle` →
  `sqlite3_create_function_v2`) and must be installed on every connection.
  Store dictionaries by immutable ID and keep old ones while rows use them;
  protect them like the database, as they contain corpus text.
- **Tantivy:** finds everything today finds (+13 extra matches), but ranks
  differently (field-level BM25, no FTS5 whole-document normalisation) and picks
  different snippets. Needs a SQLite outbox and one sync worker; SIGKILL at both
  commit boundaries recovered with no duplicates. Each commit costs ~186 ms, so
  batch appends. It saves only ~0.5 GB more than the SQLite layout; most of
  the saving in every layout comes from compression and dropping the
  duplicate text.
- **Leaving raw tool output out:** saves another ~0.5 GB, but 481 winning
  results stopped matching: `command not found` lost all 20, `undefined
  reference` and `permission denied` lost 19 each. Today's adapters put largely
  verbatim output in `tool_output_summary`, so "summaries only" is not yet a
  real split.
- **Decision (Harry, 3 Dec 2026): compressed SQLite** with full-detail
  external-content FTS5, keeping today's results and snippets, raw tool output
  included. Tantivy is not used. Build notes are in `PLAN.md` M6 and M8.

## M0.7 Codex, proxy and keyring

Real CLIs (Codex 0.169.0, Claude Code 2.1.329) against scripted local model
endpoints, so no quota was used.

- **Codex app-server:** a Rust `tungstenite` client over an AF_UNIX WebSocket
  ran a turn, accepted a command approval, interrupted a turn and resumed the
  thread in a fresh process. Wait for `turn/started` before interrupting, or
  Codex answers "no active turn".
- **Identity file:** the real shim, with only its identity lookup changed,
  read a 0600 `PATTERM_MCP_IDENTITY_FILE` at all three Codex delivery sites;
  `ps` showed no identity or proxy bearer in any argv. Write it atomically in a
  private per-host directory and keep it until that host exits.
- **Proxy expiry:** Codex re-runs its header helper on a 401 and retries.
  Claude does **not** when the credential is in Patterm's
  `X-Patterm-Mcp-Authorization` header: it keeps the stale value and falls into
  OAuth discovery. With the credential in `Authorization`, Claude re-runs the
  helper and retries. Decision: keep today's no-TTL proxy credentials for v1.
- **Keyring:** no Secret Service on this headless host (not running, not
  activatable, no PAM unlock); the kernel persistent keyring lasts only one
  boot. The server's vault key stays a 0600 file.
