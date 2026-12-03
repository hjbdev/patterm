# M0.8 Laravel Rust: findings

## 1. Verdict

**PASS on the gate, but don't adopt it.** Every M0.8 criterion passes, but most only
because I routed around the framework: its server, shutdown, default middleware, read/write
pools and `Context` all had to be bypassed or switched off. What's left (routing, middleware,
a container, a test client) is a thin layer over Axum that plain Axum already has. It costs 4×
the dependencies, 8× the binary size and 6× the compile CPU, and it's a 4-day-old beta mostly
written by an agent. Recommendation: **plain Axum + rusqlite**, as the plan's workspace layout
already says.

## 2. Question

Should `patterm-server` be a Laravel Rust app (`laravel-rust` 0.1.5, beta, MIT, on Axum +
Tokio + SQLx), or plain Axum with rusqlite? The framework is out if any of these fails:
listeners and per-connection hooks, Host/Origin checks, cookie-free routes with Patterm's own
cookie, raw WebSocket with binary frames and bounded buffers, the SQLite needs (FTS5,
triggers, pragmas, `VACUUM INTO`, the lifetime `begin exclusive` lock, two databases with a
single writer and read-only pools, query speed), long-lived services with ordered shutdown
and exit code 75, queues and scheduling inside the server process, and contract tests on its
harness.

## 3. What was built, and how to rerun it

`spikes/m0-8-laravel-rust/` is a Laravel Rust app (lib `app`, bin `m08`):

- `src/lib.rs`: `configure()`, which removes `TrimStrings`, `ConvertEmptyStringsToNull` and
  `TrustHosts` and adds a global `patterm_guard` middleware (a port of `WebServer.allowed()`).
  Routes are registered with `routing.routes()`, so there's no session, CSRF or `/api` prefix.
  Also here: the `require_sign_in` middleware, `/health`, `/api/session`, `/api/login`,
  `/api/echo`, `/api/restart`, and `/api/events`, a WebSocket on Axum's `WebSocketUpgrade`
  with a 32-frame bounded queue.
- `src/access.rs`: `ServerAccess.ts` ported byte-for-byte (scrypt `N=2^15,r=8,p=1`, NFKC,
  `scrypt$N$r$p$salt$hash`, and `patterm_session=<ms>.<b64url HMAC-SHA256(secret, "session.<ms>")>`).
- `src/peer.rs`: `CheckedListener`, an `axum::serve::Listener` that checks each socket's
  `/proc/net/tcp{,6}` uid on a separate task before Axum sees the socket.
- `src/main.rs serve`: takes the runtime lock, then `Application::boot`, then starts the
  mcp-socket, timers and host-clients services. It serves `application.into_router()` on
  `127.0.0.1:47180` and `127.0.0.2:47181`. SIGTERM exits 0; `/api/restart` exits 75. Services
  stop in reverse order.
- `src/dbsetup.rs`: four Laravel connections: `app` and `history` as SQLx pools of one
  writer each, and `app_read` and `history_read` as read-only pools of 4, all with Patterm's
  pragmas.
- `src/dbcheck.rs`: `lockcheck`, which runs the lock protocol across processes against Node
  `node:sqlite`, and `dbcheck`.
- `src/bench.rs`: six history queries on the live `history.db` (read-only), each timed through
  Laravel's `db` wrapper, native SQLx and rusqlite.
- `src/probe.rs`: `wsprobe`, black-box HTTP and WebSocket checks.
- `tests/contract.rs`: four `#[laravel::test]` round trips. The parent asked for these; there
  is no wider suite.
- `plain-axum/`: the same surface on plain Axum + rusqlite. It exists only to compare compile
  time and size.

```sh
cd spikes/m0-8-laravel-rust
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
mbx build && B=target/debug/m08
$B setup                       # scratch/data/server-access.json, password "correct horse"
$B lockcheck                   # needs node >= 22 on PATH
$B dbcheck
$B serve & echo $! > /tmp/m08.pid
M08_NODE_COOKIE=$(node -e '...HMAC as in ServerAccess.ts...') $B wsprobe
kill $(cat /tmp/m08.pid)
M08_EXPECT_UID=12345 $B serve   # every loopback connection is now refused
mbx build --release && target/release/m08 bench ~/.local/share/patterm-server/history.db
mbx test --test contract
```

## 4. Evidence

All of this was measured on 3 Dec 2026, on a devbox with 12 cores, using Rust 1.100.1,
laravel-rust 0.1.5, axum 0.8.9, sqlx 0.9.1 and rusqlite 0.43. SQLx and rusqlite share
libsqlite3-sys 0.40, which bundles SQLite 3.54.1.

### Per-criterion table

| Criterion | Result | How (and the escape hatch it needed) |
|---|---|---|
| Loopback + extra listeners | **PASS, via escape hatch** | `Application::serve` binds one `SERVER_HOST:SERVER_PORT`, and `serve_on` is private. `Application::into_router()` (documented: "to serve the application yourself") is served by my own `axum::serve` on two listeners. Both answered (`second listener 127.0.0.2:47181: 200`). |
| Per-connection loopback uid hook | **PASS, via escape hatch** | The framework has no hook. A custom `Listener` checks uids off the accept path. With a forced mismatch, curl got `exit=56` (reset) and the log showed `rejecting 127.0.0.1:48150: uid Some(1000) != 12345`. A custom `Listener` needs `.tap_io(\|_\| ())` to get `ConnectInfo<SocketAddr>`; Laravel does the same internally. |
| Host/Origin validation | **PASS** | A global `#[middleware]` returned 403 for a foreign Host, a foreign Origin, cross-site fetch metadata and a WebSocket upgrade without an Origin. **Gotcha:** the default `TrustHosts` answers **400 to every request** outside `APP_URL` in production (it did, for every request in the first run), so it has to be removed. |
| No session/CSRF/APP_KEY cookies | **PASS** | `routing.routes()` runs no `web` group. No `Set-Cookie` header on any response or on the WebSocket upgrade, and the server boots without `APP_KEY`. I removed `TrimStrings` and `ConvertEmptyStringsToNull`. They run globally and would have altered JSON bodies (`"  padded  "` and `""` now come back verbatim). |
| Patterm scrypt + HMAC cookie | **PASS** | Login set `patterm_session=…; Path=/; Max-Age=31536000; HttpOnly; SameSite=Strict`. A **Node-minted** cookie was accepted, a **Node `crypto.scrypt` hash** of `"pässword ﬁ"` verified (`verify=true`, wrong password `false`), and a Rust-minted cookie worked on the second listener. Laravel's own hashing (bcrypt) and auth are unused. |
| Raw WebSocket, binary, bounded | **PASS** | The `WebSocketUpgrade` extractor works in a Laravel handler: 20 × 64 KiB binary frames arrived in order. With a slow consumer (it stopped reading), the 32-frame queue filled and the server dropped it after 62 of 5,000 frames, then `/health` returned 200. **Gotcha (open issue #462, reproduced):** inside `on_upgrade`, `laravel::db::*` or `resolve()` **panics**, because the task has no `Context` (`db inside on_upgrade -> db: panicked true`). Pass handles in explicitly. |
| FTS5 | **PASS** | `fts5(... tokenize='porter unicode61')`, `bm25`, `snippet` and porter stemming (`pragma` matched `pragmas` in 2,000 rows). |
| Triggers | **PASS** | The upsert trigger fired 2,000 times (`generation=1999`). |
| Patterm pragmas | **PASS** | The writer showed `journal_mode=wal synchronous=1 foreign_keys=1 busy_timeout=5000 cache_size=-32000 mmap_size=134217728 temp_store=2`. Readers showed the same plus `query_only=1`. Set through `SqliteConnectOptions::pragma` or `ConnectionConfig::initialize`. |
| `VACUUM INTO` | **PASS** | A bound parameter works as it does in Node. The backup had `integrity_check=ok` and the right row count. |
| Lifetime `begin exclusive` lock | **PASS** | Plain `sqlx::SqliteConnection` (re-exported by Laravel) runs `pragma busy_timeout = 0; begin exclusive`. **Across processes against Node:** while Rust held the lock, Node got `BUSY database is locked`, and so did a second Rust connection. While Node held it, Rust got `(code: 5) database is locked`. Each side could acquire it after the other released. Laravel's pools add nothing here. |
| Two DBs, single writer + read-only pools | **PASS, via escape hatch** | Laravel's read/write split (`.read(Endpoint)`) shares **one `max_connections`** between the writer and reader pools, so it can't express "1 writer + 4 readers". I used four named connections instead. Writes on a read pool were refused (`attempt to write a readonly database`). Four reads ran in 1.8 ms during an open write transaction. A second write queued on the one-connection pool for 302 ms instead of `SQLITE_BUSY`. Transactions are `BEGIN DEFERRED` with no option (open issue #466); that's harmless with one writer, but it's another fixed choice. |
| Query speed on live `history.db` (`mode=ro`) | **PASS, but slower per statement** | See the table below. SQLite-bound queries tie. Each statement costs about **7 µs more under SQLx** (it runs on a worker thread with a channel round trip). |
| Long-lived services, ordered shutdown | **PASS, via escape hatch** | The framework has no service lifecycle. It has ticks, `task::background` and `booted`, and ticks only start inside its private `serve_on`. My own loop: lock, boot, mcp-socket, timers, host-clients, listeners. Shutdown drains the listeners, then closes the pools, host-clients, timers, mcp-socket and lock, in that order (from the log). |
| Exit code 75 | **PASS** | `/api/restart` gave process exit code 75; SIGTERM gave 0. Through the framework's own `run`, a custom command can also return `u8` 75. |
| Queues/scheduling in-process | **PASS (by not using them)** | `queue:work` is a separate process, and the scheduler is `schedule:run` from cron or `schedule:work`. The only in-process options are the `sync` queue, `task::background` and ticks. Patterm keeps its own timers and routines, so it would use none of these. |
| Contract tests on the parallel harness | **PASS** | 4 `#[laravel::test]` HTTP round trips (health, foreign Host, 401, sign in then echo) passed in parallel in 2.13 s. Tests need `.header("host", …)` because requests target `APP_URL`. In test mode, pools collapse to one pinned connection, which doesn't fit Patterm's split pools. |

### History query timings (measured, release build, ms, p50 / p95 of 15 runs)

Run 2 (run 1 was within noise of it; both are saved in `bench-history-run{1,2}.txt`):

| query | rows | Laravel `db` | native SQLx | rusqlite |
|---|---|---|---|---|
| FTS rank 'websocket' top 30 | 30 | 4.23 / 8.56 | 4.49 / 10.26 | 3.89 / 9.34 |
| FTS rank 'error' top 30 (common) | 30 | 118.10 / 147.74 | 113.10 / 187.28 | 115.43 / 141.75 |
| FTS row lookup × 30 (`HistoryFtsMatches` loop) | 30 | 0.26 / 0.27 | 0.29 / 0.42 | **0.07 / 0.10** |
| FTS snippet × 10 | 10 | 1.34 / 1.41 | 1.40 / 1.59 | 1.22 / 1.25 |
| Conversation list page (25, with counts) | 25 | 2.78 / 3.14 | 2.87 / 5.52 | 2.72 / 3.54 |
| Message page (80) | 80 | 0.40 / 0.43 | 0.35 / 0.60 | **0.13 / 0.14** |

What this means (my inference from the numbers above): rusqlite is about 2.5 µs per point
lookup against about 9 µs for SQLx, roughly 3.5×. Wherever SQLite itself dominates, there's no
gap. The plan's single history writer thread, which handles the importer and the embedding
writes, runs millions of small statements. At about 7 µs extra each, 20 M statements would
cost roughly 2–3 extra minutes per full import.

### Size and compile time (measured; uncached `cargo build --release` into fresh target dirs)

| | Laravel app (`m08`) | plain Axum + rusqlite |
|---|---|---|
| Unique crates in the normal graph | 460 | 117 |
| Clean release build | 2 m 04 s wall, **12 m 17 s CPU** | 1 m 02 s wall, 2 m 04 s CPU (mostly the bundled SQLite C build) |
| Rebuild after touching app code | 7.4 s | 1.5 s |
| Binary (unstripped / stripped) | 39.3 MB / **28.4 MB** | 4.9 MB / 4.0 MB |
| Target dir | 1.1 GB | 236 MB |

The Laravel binary also includes the bench and probe code (tungstenite client, rusqlite), so
the framework accounts for nearly all of the difference. This is with
`default-features = false`, so no Inertia or minijinja. It still pulls in reqwest, rustls,
ring, bcrypt, cookie, the console UI crates and 38 `laravel-rust-*` crates.

### Beta risk (read on 3 Dec 2026)

- **Releases:** 0.1.0 came out on 29 Nov 2026, followed by 0.1.1–0.1.5 within four days
  (0.1.5 on **3 Dec**; the plan says 29 Nov, which is 0.1.0's date). There are no GitHub
  releases. `UPGRADE.md` is a stub. Minor versions may break the API before 1.0.
- **Repository:** created 5 Oct 2026, 835 stars, 21 contributors. **1,803 of about 2,400
  commits are by `ampagent`** (an AI agent), and 557 are by taylorotwell.
- **Open issues relevant to Patterm:** 53 are open (9 closed), and most were filed in the
  last three days. #462: no public `Context` or shutdown hook for raw WebSockets and long-lived
  tasks (reproduced above). #466: SQLite transactions are always `BEGIN DEFERRED`. #464: no
  programmatic migration API. #442: statement-cache wrong-rows bug (MySQL repro). #709:
  graceful reloads. #529: "standalone single binary?". #468: SQLite schema dumps shell out to
  the `sqlite3` CLI.
- **Size:** about 120k lines of framework (http 44k, database 39k, core 20k, …) plus 37k
  lines of docs, aimed at Postgres, Inertia and React web apps on Laravel Cloud.

### How much Patterm would use, and the crate-layout fit (judgement)

**What Patterm would keep:** the router (it's Axum's), `#[middleware]` (Axum's `from_fn`
does the same), the container (`Inject<T>`, which is Axum `State` with extra steps), the test
client (`tower::ServiceExt::oneshot` does the same), and perhaps `#[laravel::input]`
validation. But that targets forms and redirects, while Patterm's typed client API wants serde
+ schemars + specta/ts-rs types.

**What Patterm would bypass or remove:** `serve` and shutdown, ticks, sessions, CSRF,
encrypted cookies, `TrustHosts`, `TrimStrings`, `ConvertEmptyStringsToNull`, auth, bcrypt
hashing, read/write endpoints, queues, the scheduler, Inertia, views, mail, notifications,
Reverb and workflows.

**What fights the plan:**
1. `laravel::db`, models, `resolve()` and `config()` read a task-local `Context` set up by the
   kernel. Any engine crate that used them (patterm-db, patterm-history, the importer, harness
   hosts) would depend on the framework *and* on running inside its context. Raw tasks panic
   (#462). That breaks "the framework is confined to the server app; engines stay plain
   crates". The only clean split is engines on rusqlite or plain SQLx, which leaves Laravel
   doing almost nothing.
2. The plan's `patterm-core` (actions with no I/O) and its "UI → command → action" flow are
   Patterm's own Laravel-*style* layering, and they need no framework. Laravel Rust's handlers
   want to call models and `db::query!` directly.
3. SQLx is async-only. The plan's history design (one writer thread, separate read-only WAL
   connections) maps directly onto rusqlite connections on threads. SQLx would add a worker
   thread per connection and the per-statement cost measured above.
4. Migrations compile in through `build.rs` and `db::migrations!`, and have no programmatic
   API (#464). The plan's fresh migration set plus a one-shot importer is easier to own with
   rusqlite.

## 5. Surprises and gaps

- `TrustHosts` silently breaks every request on a non-`APP_URL` host in production (400 with
  an HTML error page), and `TrimStrings` and `ConvertEmptyStringsToNull` rewrite JSON input
  globally. Both would bite Patterm's API if a later dependency update re-added them.
- `laravel::Error` doesn't implement `std::error::Error`, so `anyhow`'s `?` doesn't work on
  framework results. You end up writing `laravel::Result` everywhere or mapping by hand.
- `sqlx 0.9` rejects `format!`-built SQL unless it's wrapped in `AssertSqlSafe`. That's a
  minor annoyance but relevant to Patterm's dynamic `in (…)` lists, which would all need
  wrapping.
- A read-only reader (`SQLITE_OPEN_READONLY`) is what `mode=ro` means; SQLx's URI form
  `sqlite:file:…?mode=ro` failed to open (code 14). `read_only(true)` works and never sets
  `immutable`.
- With `into_router()`, the framework's shutdown state is never set, so `task::background` work
  isn't drained and ticks never run. That's fine for Patterm, which wouldn't use them, but
  it's a sign the escape hatch is second-class.
- The plan's 0.1.5 publish date (29 Nov) is wrong: 0.1.5 came out on 3 Dec, and 0.1.0 on
  29 Nov.

## 6. Recommended plan changes (PLAN.md)

1. **Decisions taken:** add a row: "Server framework: plain Axum + Tokio + tower. Laravel Rust
   was evaluated in M0.8 and not adopted (criteria pass only via escape hatches; 4× deps, 7×
   stripped size, 6× build CPU; `Context`-bound DB conflicts with plain engine crates; beta
   from 29 Nov 2026)."
2. **Stack line:** change "axum (through Laravel Rust if M0.8 passes), rusqlite or SQLx (SQLx
   if Laravel Rust)" to "axum, rusqlite (bundled, FTS5)".
3. **M0.8 item:** mark it done, with the date correction, and drop "(through Laravel Rust…)"
   elsewhere.
4. **M1 `patterm-server`:** state the pieces this spike proved and that M1 should keep:
   - a custom `axum::serve::Listener` that checks the loopback uid off the accept path (wrap
     it with `.tap_io(|_| ())` for `ConnectInfo`);
   - one `axum::serve` per listener with a shared graceful-shutdown signal;
   - Host/Origin as a global `from_fn` layer;
   - the `ServerAccess` port (Node-minted cookies and Node scrypt hashes verified);
   - WebSocket writers fed by a bounded `mpsc` whose `try_send` failure disconnects the
     client;
   - an explicit ordered service list with exit code 75 on restart.
5. **patterm-db / patterm-history:** keep rusqlite, with one writer connection on its own
   thread per database and read-only `SQLITE_OPEN_READONLY` connections for search. Add "no
   async SQL driver" as a rule, citing the per-statement cost measured here.
6. **Tests:** contract round trips use `tower::ServiceExt::oneshot` on the router. A framework
   harness isn't needed.

## 7. Licences

All dependencies are permissive. 460 packages: MIT or Apache-2.0 for most, plus Unicode-3.0,
Unlicense/MIT, Zlib, ISC, BSD-2/3, BSL-1.0 and CDLA-Permissive-2.0. Only `r-efi` mentions LGPL,
as an `MIT OR Apache-2.0 OR LGPL-2.1-or-later` choice, which we take as MIT. There's no GPL or
AGPL. Crates I added directly: laravel-rust 0.1.5 (MIT), axum 0.8.9 (MIT), sqlx 0.9.1
(MIT/Apache-2.0), rusqlite 0.43 (MIT), libsqlite3-sys 0.40 (MIT, with SQLite in the public
domain), scrypt 0.11, hmac 0.12, sha2 0.10, subtle, base64, rand 0.8 (all MIT/Apache-2.0),
unicode-normalization 0.1 ((MIT OR Apache-2.0) AND Unicode-3.0), tokio-tungstenite 0.26 (MIT),
and libc (MIT/Apache-2.0).

## 8. Unknowns left

- **Concurrent load on the live history.db:** I measured single-connection latency only. If
  it matters, a multi-reader test (4 rusqlite threads against 4 SQLx pool connections) would
  close it, but it doesn't change the recommendation.
- **The slow-consumer bound:** this used a 32-frame queue. In M1, tune it against real
  terminal frame rates. The resynchronisation protocol after a disconnect is out of scope here.
- **The NFKC detail:** I normalised the password with NFKC before scrypt, as Node does, and
  checked it with a non-ASCII password and a ligature. I didn't test it against the live
  `server-access.json` because of the secret rules. M1's importer test should verify against a
  copy.
- **Whether Laravel Rust matures:** if it reaches 1.0 with a public `Context` and shutdown API
  (#462), a lifecycle hook and per-endpoint pool sizes, it might be worth another look for
  phase 2. Nothing in Patterm's plan needs it.
