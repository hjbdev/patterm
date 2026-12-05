# Rust conventions

How the Rust server is put together, written from the code M1 built. Read it
with `WORKING.md`, which has the rules for working on the rewrite; this file
says how the code itself is shaped. When the code and this file disagree, fix
whichever is wrong in the same change.

## Crates

| Crate | Holds | Depends on |
|---|---|---|
| `patterm-protocol` | Client API types: requests, responses, settings, change topics. serde plus `ts-rs`, nothing else. | — |
| `patterm-server` | The `patterm-server` binary and its library: config, runtime lock, `app.db`, migrations, backups, sign-in, HTTP, settings. | Laravel Rust, `patterm-protocol` |
| `patterm-terminal` | The terminal engine (PTYs, alacritty state, damage frames v3) and its socket host, as a library, plus the TypeScript server's sidecar binary and the `patterm-mcp` shim, whose protocol stays compatible. | — |
| `patterm-host` | The `patterm-host <role>` binary the server runs as systemd units. The terminal role is `patterm-terminal`'s socket host; the harness role joins in M4. | `patterm-terminal` |
| `patterm-history` | `history.db`: compressed storage, keyword search, reads, and the importer from the TS `history.db`. Plain SQLx. | SQLx, zstd |
| `patterm-shell` | The Linux desktop shell: one tao + wry window onto a server URL, and the `window.pattermShell` bridge. Owns nothing on the server. | tao, wry, the system WebKitGTK |

PLAN's `patterm-core` (domain, no I/O) and `patterm-db` (SQLx, repositories)
don't exist yet. App data goes through Laravel's database layer, which needs
the task-local application context, so repositories live in `patterm-server`
beside the actions that call them. Split a crate out when a second binary
(the host, the shell) needs the same code, not before.

Add each new crate to `default-members` in the root `Cargo.toml`. Plain
`mbx build` and `mbx test` build those; `patterm-shell` is left out because it
needs the WebKitGTK and GTK development packages, which devbox doesn't have.

New crates take the workspace's edition, licence and lints:

```toml
[lints]
workspace = true
```

## The flow

AGENTS.md's `UI -> command -> action -> services/models -> events/listeners`
maps onto Laravel Rust like this:

| AGENTS.md | Rust | Example |
|---|---|---|
| Controller | A handler in `src/http/`, registered in `routes` or `api_routes` | `http::settings::update` |
| Request | A `patterm-protocol` type read by `ApiJson<T>` | `AppearanceSettings` |
| Action | A function that does one use case, called by handlers (and later by MCP tools) | `settings::update` |
| Model, repository | SQL through `laravel::db::connection(..)` in the action's module | the `settings` queries |
| Policy | Middleware or a check at the top of the action | `http::require_sign_in` |
| Event | A `#[derive(laravel::event::Event)]` struct in `src/events.rs` | `DataChanged` |
| Listener | A `#[laravel::event::listener]` function | the WebSocket broadcaster (M1, second half) |
| Migration | A file in `crates/patterm-server/database/migrations/` | `..._create_settings_table.rs` |
| Job | A task spawned with `laravel::task::spawn`, started from `main.rs`'s ordered startup | — |

Handlers stay thin: read the input, call the action, return its result. An
action never sees HTTP types, so the MCP facade can call the same function.

Laravel's queues and scheduler aren't used: they need a separate worker and
cron. Long-lived services start from the explicit, ordered list in `main.rs`
and stop in reverse.

## Laravel Rust

- `configure()` in `lib.rs` builds the application. Laravel reads a fixed
  environment from `laravel_env()`, never the process's environment or a
  `.env` file, so a stray `APP_DEBUG` can't change the server. Patterm's own
  settings are `PATTERM_*` variables, read once into `ServerConfig`.
- `APP_BASE_PATH` is the data directory. Laravel serves `<base>/public`
  before routing, and the data directory has none.
- Removed middleware: `TrimStrings` and `ConvertEmptyStringsToNull` (the API
  takes JSON as sent), `TrustHosts`, `HandleCors` and `SpoofMethods`.
  `http::guard` runs first instead: Host, Origin, fetch metadata and
  Tailscale headers, then Patterm's security headers on every response.
- Laravel listens on one address, so `main.rs` takes `into_router()` and runs
  one `axum::serve` per address with a shared stop signal. `CheckedListener`
  checks the loopback uid off the accept path.
- `laravel::db` panics outside the application's context, such as in a
  WebSocket's `on_upgrade` (laravel/rust-framework#462). The `/api/events`
  handler takes the upgrade request's `Context` and runs the socket inside
  it with `Context::scope`, so socket operations use `laravel::db` like any
  handler. `laravel::task::spawn` carries the context into spawned tasks;
  `tokio::spawn` does not, so wrap its future in `Context::scope`.
- The same goes for any extra listener served with `axum::serve` outside
  Laravel's router, such as the secret proxy: take `Context::current()` at
  start-up and run both the serve task and each request's handler inside
  `context.scope(..)`, or the first `laravel::db` call panics.
- Laravel's transactions are always `BEGIN DEFERRED` (#466). With one writer
  connection that is harmless; don't add a second writer.
- Laravel's `migrations!` macro compiles the migration files in; there is no
  `down`. The migrator itself comes from `laravel_database`, which `laravel`
  doesn't re-export.

## Databases

- `app.db` has two named connections: `database::APP`, one writer, and
  `database::APP_READ`, read-only readers with `query_only`. Reads use the
  readers; anything that writes uses the writer. Laravel's own read/write
  split is not used: it shares one `max_connections` between both.
- Prefer `db::query!` for static SQL: `{name}` placeholders become binds and
  the statement stays clear. Pass the connection explicitly
  (`db::connection(APP)` or `APP_READ`) or a `&mut` transaction, so the
  writer/reader choice stays visible at the call. A dynamic `in (…)` list
  still uses the builder, with every value bound.
- **Decide where you write.** TS ran its read-decide-write sequences
  synchronously on one connection, so they couldn't interleave; here they can.
  A read that decides a write (a quota, a hold or snooze flag, a deadline, a
  settings field, whether a row still exists) runs inside the same writer
  transaction as the write, or the write is one guarded statement whose
  `WHERE` carries the condition. Never decide on `APP_READ` and then write.
  Merge settings JSON field by field inside that transaction rather than
  writing back a whole object read earlier. Emit events, notices and
  success replies only for rows the write actually changed
  (`rows_affected`), so two racing callers can't both report the same
  transition. Reviews have found this race in routines, onboarding and
  snooze.
- Pragmas match the TypeScript server's: WAL, `synchronous = NORMAL`, foreign
  keys, a 5 s busy timeout, and the same cache, mmap and temp-store sizes.
- Tables are `STRICT`. Times are text (see below), IDs are text, JSON values
  are text.
- Startup: the runtime lock, then `server-access.json`, then
  `backup::before_migrations` (which also refuses a database with unknown
  migrations, such as one the TypeScript server migrated), then Laravel boots
  and migrates. Nothing opens `app.db` before the lock is held.
- Migrations are named `YYYY_MM_DD_NNNNNN_what_it_does.rs` and are
  forward-only. Never edit one that has shipped; add another.

### Revision guards

Two kinds, both kept from the TypeScript schema by behaviour, not shape:

- **Row revisions.** A table that clients edit concurrently (todos,
  scratchpads, references) has `revision integer not null default 0`. An
  update or delete takes the revision the caller read and runs as one
  statement, `update .. set .., revision = revision + 1 where id = ? and
  revision = ?`. No row changed means a conflict: answer 409 with "Revision
  conflict: latest revision is N; reload and preserve your draft before
  retrying". Don't read, compare and then write in separate statements.
- **Project context revision.** `projects.context_revision` counts writes to
  a project's todos, scratchpads, references, worktrees and their
  attachments; clients key cached context reads by it. Each table's own
  migration creates `after insert`, `after update` and `after delete`
  triggers that bump the owning project's counter, so every write path bumps
  it in the write's own transaction. A child table finds its project through
  its parent (`todo_dependencies` through `todos`). The TypeScript schema has
  38 such triggers on 13 tables; recreate them as each table arrives, not in
  one migration.
- **Foreign keys to later tables.** SQLite refuses every write to a table
  whose foreign key names a table that doesn't exist yet, so a column that
  points at a later milestone's table (`timeline_events.process_id`) has no
  foreign key. The later table's migration adds triggers that do what the
  key would have, such as setting the column to null on delete.

M1's tables need neither yet: `projects` holds `context_revision`, and
nothing it owns is edited concurrently.

### Sealed values

Secrets at rest are sealed by the vault (`secrets::vault`): AES-256-GCM with
the data-directory key `secrets.key`, created 0600 on first need, and stored
as a `blob` column.

- **Additional data is `<table>/<id>/<column>`** (`vault::field`), such as
  `mcp_server_credentials/mcpsrv_…/tokens` or
  `paired_hosts/host_…/credential`. A value copied into another column, row
  or table fails to open.
- **The one exception is `session_secrets.ciphertext`**, bound to the bare
  record ID, because TypeScript sealed those and they must keep opening.
- Seal before the value reaches SQL, so plaintext never lands in a page, the
  WAL or a staging copy. Every write path seals. Read paths open, and treat a
  value that won't open (the key was replaced) as absent, logging the
  record's ID; never fall back to reading it as plain text.
- Only names and IDs reach logs and errors, never an opened value.

## Errors

- Library code returns typed `thiserror` enums (`AccessError`,
  `MigrationError`, `BackupError`, `ConfigError`). `anyhow` appears only in
  `main.rs`.
- Handlers and actions return `laravel::Result`. A failure the client caused
  is `laravel::abort_with(status, message)`, and the message is shown. Map
  each library error to its status in one place (`http::session::refused` is
  the model). Anything else converts with `?`, becomes a 500, and Laravel
  logs it; the response says only "Server Error".
- Every API error body is `ApiError`, `{ "message": "..." }`: `/api` routes
  render Laravel's errors that way, and `http::error` builds the same shape
  outside them. Statuses: 401 sign-in, 403 origin, 404, 409 conflict, 413,
  415, 422 invalid input, 429 too many attempts.
- `unwrap` and `expect` only in tests, or for startup invariants whose
  `expect` message says why they hold.

## Input

- Request bodies are `ApiJson<T>`: JSON only (415 otherwise), at most 1 MiB
  (413), and a body that doesn't fit `T` is a 422 whose message names the
  problem.
- Validation happens at the boundary that owns it. A type that can only hold
  valid values (`Bounded<MIN, MAX>`, `FontFamily`) has its own `Deserialize`
  in `patterm-protocol`. Missing fields take defaults with
  `#[serde(default)]`; unknown fields are ignored. Numbers must be JSON
  numbers.
- Browser-only form input can be a local `#[derive(Deserialize, Validate)]`
  struct read by `ApiJson`, so JSON-only, the 1 MiB body limit and Serde
  shape checks still apply; `input.validate().await?` then applies Laravel's
  typed field rules (`regex`, `one_of`, `accepted`, `required`) before the
  handler turns it into the wire type. Keep `Validate` off shared protocol
  types: MCP callers validate the action's inputs, so the browser and MCP
  paths can't drift.
- A stored value that no longer reads gives the type's defaults and a
  warning in the log, never an error.

## IDs, time and serialisation

- IDs keep the TypeScript formats, so imported data and clients carry over:
  `<kind>_<uuid v4>` for records (`project_<uuid>`, `todo_<uuid>`) and
  `process_<n>` for processes. They are strings everywhere, including in
  `patterm-protocol`.
- Times are UTC text as JavaScript's `toISOString` writes them,
  `2026-12-03T21:33:19.019Z`: `time::now_iso()`. Durations and epochs that
  the TypeScript server kept in milliseconds stay milliseconds.
- API JSON field names follow the TypeScript API they replace: camelCase for
  settings and most client types (`#[serde(rename_all = "camelCase")]`),
  snake_case where the old API used it (`password_set`). Enums are
  kebab-case strings.

## Config and logging

- `ServerConfig::from_process()` reads `PATTERM_DATA_DIR` (default
  `~/.local/share/patterm-server`), `PATTERM_PORT` (8787),
  `PATTERM_PUBLIC_ORIGIN`, `PATTERM_OWNER_LOGIN`, `PATTERM_APP_ROOT` (the
  install, default `<root>`, where the binary runs from
  `<root>/target/<profile>/`) and `PATTERM_RENDERER_DIR` (default
  `<root>/dist/renderer`). `PATTERM_BROWSER_IDLE_MS` sets how long an idle
  agent browser runs (default 20 minutes; 0 keeps it). Add new settings there, validated, not as
  scattered `std::env::var` calls.
- Log with `tracing` through Laravel's logger, to stderr (journald under
  systemd). `RUST_LOG`, `LOG_LEVEL` and `LOG_FORMAT` pass through, except
  that `rmcp::transport::worker` and `rmcp::transport::streamable_http_client`
  are always off: rmcp logs a server's failed start with its reply's body,
  and failed requests with their full URL (`log_filter`). Fields, not
  formatted strings: `tracing::warn!(key = S::KEY, %error, "..")`. Never log
  passwords, cookies, secrets, headers, environment values or conversation
  text.

## Hosts

PTYs (and from M4, agents) live in `patterm-host` processes, so a server
restart leaves them running. `hosts::Supervisor` owns them.

- **Generations.** One generation per role and build: the unit
  `patterm-host-<scope>-<role>-<build>.service`, where `scope` is 8 hex
  characters of SHA-256 of the data directory and `build` 12 of the
  binary's. It's a transient user unit started with `systemd-run`, from a
  copy of the binary in `<data>/hosts/<role>/<build>/` (0700) beside its
  `control.sock`. The environment it needs goes in a 0600
  `environment.json` that `PATTERM_HOST_ENV_FILE` names; the host reads it,
  deletes it and replaces its own environment, so nothing shows in `ps` or
  the unit's properties.
- **Restart.** At start-up the server connects to every live generation of
  its scope, starting this build's when missing. New work goes only to the
  current generation; older ones drain (terminals keep running until they
  exit or Quit). Inactive generations' directories are removed.
- **Quit** stops `patterm-host-<scope>-*.service`: every role, every
  generation. Throwaway servers get their own scope from their own data
  directory, so their units never touch the live service's.
- **Wire.** Every role speaks the same framing: JSON-line requests
  `{id, method, params}`, length-prefixed frames back (`u32` LE length, type
  byte, payload), control responses as type `0x01`. The server opens with
  `host.handshake` and checks protocol 1, the role and the host ID. A role
  lists what it holds (terminal: `terminal.process.list`), streams one item
  after its subscribe, starting with a full snapshot, and numbers its frames
  (epoch, frame sequence) so a reader that misses one asks for a fresh
  snapshot instead of buffering. M4's harness role follows the same
  pattern.
- **Losing a host** ends the server with exit 75, so systemd restarts it and
  it reconnects and reconciles; quitting exits 0 (`Lifecycle::request_quit`).

## The socket

`/api/events` carries events to every client and the requests that need
ordering or control ownership. Everything else, and every large read, is
HTTP. Messages are `patterm_protocol::socket` types: requests
`{ id, channel, args }`, replies `{ id, result }` or `{ id, error }`, events
`{ event, payload }`, and binary terminal frames.

- **Events.** Add a `ServerEvent` variant. Domain events reach it through a
  listener registered in `configure()`'s `with_events`, like
  `http::send_data_changes`; `Sockets::broadcast` sends to everyone and
  `Sockets::send` to one client.
- **Operations.** Add them to the `Operations` built in `configure()`, with
  `Operations::add(channel, lane, access, handler)`. A handler is
  `async fn(Caller, Args) -> laravel::Result<impl Serialize>`; `Args` that
  don't parse are refused before it runs, and its errors follow the HTTP
  rule (a 4xx shows its message, anything else is reported and shows "Server
  Error").
- **Lanes.** `Ordered` runs one at a time in arrival order. `Interruptible`
  (an agent's Send) can be overtaken by an `Interrupt` (Stop) for the same
  process when nothing else waits behind it, and waits for that interrupt
  before the next request. `Concurrent` runs up to four at a time beside the
  ordered lane, then falls back to it. `Unordered` (presence) queues without
  holding back an interrupt.
- **Control.** `Access::Controller` is the one control gate: the request's
  `process_id` must be one the caller controls, checked when it runs. Every
  write to a terminal or agent session registers that way. The first
  subscriber of an uncontrolled process controls it
  (`Sockets::subscribe`); `take_control` moves it; leaving releases it.
  Subscribers hear `terminal-control` changes.
- **Terminals.** `patterm:terminal:<op>` operations (`terminals/socket.rs`)
  name the PTY ID. The host streams a terminal while any client subscribes
  (`Sockets::on_released` stops it when the last one leaves). Damage frames
  go to subscribers as binary messages, unchanged; mouse modes to
  subscribers, and OSC 52 copies only to the controlling client. A client
  that reconnects resubscribes and asks for a refresh before applying
  frames.
- **Closing.** `Sockets::close_all` is graceful: what was queued goes before
  the close frame. `stop()` drops connections at once.
- **Bounds.** A client may have 128 requests or 4 MiB pending, and 4 MiB or
  1,024 messages queued to it; past either, or when one message takes over
  15 s to send, it's dropped and reconnects. A
  reply over 2 MiB is refused. Requests still queued when a client leaves
  never run, because the client has already said they weren't sent.

## The workbench

`GET /api/workbench` is the snapshot clients load; `workbench-patch` events
keep it current. Dispatch `DataChanged` with `ChangeTopic::Workbench` after a
write that changes what it shows, and `workbench::Workbench` rebuilds within
16 ms (100 ms under a stream of changes), diffs against what clients have,
and broadcasts the patch. Add a milestone's lists by filling the empty ones
in `ProjectWorkbench`; the diff works on JSON, so it needs no change.

## Adding an endpoint

1. Put the request and response types in `patterm-protocol`, deriving
   `Serialize`, `Deserialize` and `TS` with `#[ts(export_to =
   "<area>.ts")]`, and add each type the client imports to the list in
   `src/bindings.rs`. A field whose Rust type has its own serde form, such as
   `Bounded`, needs `#[ts(type = "number")]`.
2. Write the action in `patterm-server`, returning `laravel::Result`. Dispatch
   `DataChanged` with the topics a change makes stale.
3. Add the handler under `src/http/` and register it in `api_routes` (behind
   `require_sign_in` unless sign-in itself needs it). Writes use `PUT` for a
   whole value, `POST` for an operation.
4. Run `mbx test -p patterm-protocol`. Its `export_bindings` test writes the
   finished bindings to `resources/js/api/generated/`, rewriting a file only
   when its types changed, so an ordinary test run leaves no diff. Commit
   them.
5. Call it from the client through `resources/js/api/client.ts`
   (`apiRequest<T>`), importing the generated types.

ts-rs was chosen over specta: ts-rs 12 is stable, MIT, follows serde's
attributes, and exports from a test with no build step; specta 2 has
been a release candidate for a long time and needs an export binary.

## Adding an MCP tool

Agent-facing tools live in `patterm-server/src/mcp/`. Each area registers its
tools in a `register(registry: &mut Registry)` function under `mcp/tools/`,
called from `mcp::register`.

```rust
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListThings {
    /// Shown to agents as the field's description.
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[serde(default = "fifty")]
    #[schemars(range(min = 1, max = 100))]
    limit: u32,
}

registry
    .tool("thing_list", "things", "List things in the caller's project.")
    .usage(&["Notes shown in help, and inline for `cli.*` namespaces."])
    .reads()
    .handle(async |call: Call, args: ListThings| {
        let project = call.caller.project_for(args.project_id.as_deref()).await?;
        things::list(project, args.limit).await
    });
```

1. Keep the TypeScript name, namespace, description, usage notes and
   argument names: agents and saved permission policies use them. Names
   are snake_case; registering a name twice or one that isn't panics at
   startup.
2. The argument type is the input schema. Its JSON Schema (draft 7,
   inlined, no `$schema` or titles) is what agents see, and every call is
   checked against it before serde reads it, so `#[schemars(length(..))]`,
   `range(..)` and `regex(..)` are enforced. Doc comments on fields become
   descriptions. `Option` fields are optional and refuse `null`; mark one
   that takes `null` with `#[schemars(extend("x-nullable" = true))]`. Use
   `#[serde(deny_unknown_fields)]` unless the TypeScript schema was open.
   A `#[serde(default)]` shows as `"default"` only when the field's type
   is `Serialize`. Unsigned integers add `"minimum": 0`, so use `i64` with
   `extend("exclusiveMinimum" = 0)` for a positive count. A field the
   TypeScript schema lists as required but defaulted keeps no
   `#[serde(default)]` and takes `extend("default" = ..)`.
3. Say what the tool does: `.reads()` for no change, the default for a
   write, `.destructive()` for one that loses work or stops something. That
   sets its MCP annotations, its code-mode permission default (destructive
   tools ask) and the topics a successful call makes stale (none for reads,
   `workbench` and `context` for writes; override with `.changes(..)`).
4. `.hidden()` marks an owner tool that agents can neither list nor call.
   `.unavailable(fn)` takes a tool out of one caller's catalogue, with the
   reason a call gets.
5. Scope every project, process or record an agent names through
   `call.caller` (`project_for`, `process_for`, `worktree_for`,
   `has_workspace_scope`, `is_bot`; `session_worktrees::ContextActor::of`
   for the project context tools), never
   by trusting a passed `project_id`. Errors the caller caused use
   `mcp::refused`, which shows the message; any other error shows
   "Server Error" and is reported.
6. Add a case to the MCP goldens in `tests/contract.rs` and update the
   tool's row in COVERAGE.md. `patterm_protocol::mcp::CORE_TOOLS` lists the
   tools code-mode harnesses declare directly; add a core tool there and in
   `mcp/shim.ts` together.

## Contract tests

Only contract tests are approved (`WORKING.md`): golden JSON from the
TypeScript server and API round trips. They live in
`crates/patterm-server/tests/contract.rs`.

- Each test builds its own server on a `tempfile` data directory with
  `configure(..)`, boots it and runs the real migrations, then drives it with
  Laravel's request helpers (`app.get(..)`, `assert_exact_json`). No mocks of
  Patterm's own code.
- Send the `host` header (and `origin` for writes) as a browser would; the
  guard refuses anything else.
- Wrap a test in `app.scope(..)` when it touches `laravel::db` or
  `laravel::event::fake()` directly.
- Goldens come from the TypeScript code itself, run against synthetic data on
  a scratch directory, never from the live server. Say in the test's doc
  comment how each golden was made.
