# AGENTS.md

Project instructions for AI coding agents working in this repository.

## Product Direction

Patterm is a project-based agent workbench with a Rust server, a native Rune client, and browser access. It hosts existing agent CLIs through supervised Integrated hosts/adapters (preserving their native workflows, permissions, and resume behavior) and uses PTYs for user shells and command processes.

Do not turn Patterm into an agent harness or direct LLM API client.

## Non-Negotiables

- Do not use `xterm.js`.
- Do not introduce an `Attempt` or `Lane` model for v1.
- Do not store raw PTY logs by default.
- Do not put terminal output or high-frequency cell updates through UI state: Rune's `AppState` or Vue reactive state.
- Do not put business logic in Rune views, Vue components, route or IPC handlers, or random scripts.
- Do not mediate agent commits or PR creation automatically; agents may use their native CLI workflows.
- Do not confidently make large decisions without data to back them up. If you need to use a sub-agent to investigate, do so.

## Architecture

Use a Laravel-style application flow:

```txt
UI -> command -> action -> services/models -> events/listeners
```

Mappings:

- Controller: HTTP route, socket operation, or MCP tool handler.
- Request: a `patterm-protocol` type, validated before use.
- Action: use case.
- Model: SQLite-backed entity/domain shape.
- Policy: permission or safety check.
- Event: domain event.
- Listener: side effect, timeline update, or UI notification.
- Job: background work.
- Migration: DB migration.

Prefer small, direct implementation steps that preserve this flow.

## Stack

New work goes into the Rust server and the Rune client:

- `crates/patterm-server`: the server, on Axum and SQLx. The installed Linux
  service runs it.
- `crates/patterm-protocol`: request, reply, and event types shared by the server
  and its clients. Reuse them; never copy them.
- `crates/patterm-host` and `crates/patterm-harness`: the supervised host
  processes and the adapter for each agent CLI.
- `crates/patterm-terminal`: PTYs and terminal state, on `alacritty_terminal`.
- `crates/patterm-history`, `crates/patterm-mcp-client`, and
  `crates/patterm-mcp-shim`: conversation history and search, connections to MCP
  servers, and the `patterm-mcp` command that agents start.
- `ui/`: the Rune client, in its own Cargo workspace. `ui/RUNE_GUIDE.md` covers
  its layout, motion rules, and known pitfalls.

The Vue renderer (`resources/js`), the Electron shell, and the TypeScript backend
(`app/`) are deprecated, but still in use: browsers open Vue by default, and the
macOS and Windows builds use Electron. Don't add features there, and don't break
the endpoints they call. They need Node >=24 <27 and pnpm v11.

## Terminal Implementation

`patterm-terminal` owns PTY/process runtime and terminal state for user shells and command processes. It runs inside a supervised host process, so a server restart doesn't end it. Keep its protocol stable: a new server reconnects to hosts an older version started.

Required terminal capabilities:

- spawn/input/resize/stop/close/status;
- snapshots and batched cell updates;
- primary and alternate screens;
- scrollback/search/selection;
- selection text extraction;
- process lifecycle and exit capture;
- debug-only PTY recording.

Renderer requirements:

- WebGPU first, WebGL fallback, in both Rune (`ui/crates/patterm-ui/src/terminal`) and Vue;
- glyph atlas and batched cell quads;
- cursor and selection layers;
- resize without visible tearing;
- recompute WebGL fallback viewport, projection, framebuffer-dependent resources, and cell quad buffers on resize.

## UI Direction

Rune's UI is in layers under `ui/crates/patterm-ui/src/`. Look for an existing
piece before drawing a new one:

- `ds/`: colours, type, spacing, and every icon. Views take them from here.
- `components/`: shared controls. They never use `state/` or `views/`.
- `state/`: `AppState`, server calls, and rules about what the user may do.
- `views/`: screens and product-specific pieces. They draw state and report
  actions; they don't decide anything.

The top bar holds the project switcher and a tab strip of the project's agents
and processes, with subagents in each agent's popover. A session context sidebar
shows an agent's worktrees, todos, scratchpads, and links. Projects also have
pages for worktrees, conversation history, todos, and scratchpads. Records from
a paired host carry a `host` field and host-qualified IDs; show the host's name
beside them in muted text.

The main workspace supports fast switching between Integrated agent conversations, process terminals, project worktrees, diff review, and conversation history. Preserve the established visual language. Browser paths are server paths; hide native directory browsing in browser mode.

## MCP Conventions

All agent-facing MCP tools are advertised directly, including the orchestration loop:

```txt
spawn_agent
spawn_process
list_processes
send_message
report_to_parent
notify_user
request_close
get_project_status
get_process_output
get_conversation_output
host_read
timer_fire_when_idle_any
timer_fire_when_idle_all
timer_fire_when_reported_any
timer_fire_when_reported_all
stop_process
close_process
whoami
help
session_context
```

Harnesses without native code mode (Antigravity, Codex, and Claude) declare
Patterm's core orchestration tools directly plus `help` and `execute`, running
peripheral Patterm tools and code-mode external MCP servers inside a confined
Psychoscript sandbox with per-tool permissions. OpenCode keeps its native code
mode. Both shims, `mcp/shim.ts` and the native `patterm-mcp-shim`, implement the
core tool filter and must stay in step.

Every tool name is snake_case, so it reads the same in every harness. Never
register a tool with dots in its name. Call namespaced tools directly, such as:

- `todo_list`
- `reference_attach`
- `worktree_list`
- `worktree_attach`
- `diff_current`

Child agents should call `report_to_parent` when done, blocked, failed, or when they have no findings. Agents call `notify_user` only when blocked on a human decision; a child's `notify_user` request is routed to its parent, which decides whether to escalate. Agents call `request_close` when their task is fully complete; the user allows or declines it, and a child's request is routed to its parent. When an agent is waiting on delegated work, prefer `timer_fire_when_reported_all` with watched process IDs, then wait for the timer callback. Use `timer_fire_when_idle_any/all` only for readiness checks, first-result-wins work, or quietness checks where idle detection is more reliable than elapsed polling. `max_wait_seconds` is a rescue timeout, not a polling interval; LLM-heavy work such as adversarial reviews can be quiet for 20+ minutes, so omit it for normal delegated waits or use a true rescue value such as 1200+ seconds. Do not loop `get_process_output` while waiting. Use `timer_set` only for elapsed-time reminders that are not tied to process activity.

Agents on a paired host, in a project linked with the caller's, appear in `list_processes` as `host:process`, such as `workstation:process_7`. Read tools accept those addresses and `host_read` runs other reads there. Agents never control another host's agents; they `send_message` them instead. The one write across hosts is routines: routine tools take `host` to save a routine on the other host, in the linked project, where it is owned and runs. `routine_run_now` stays local.

Agents link each git worktree they work in to their session, up to 10. `worktree_create` and `worktree_link` do this for the calling agent; `worktree_attach` links an existing project worktree.

MCP calls must validate inputs and route through actions/services, not mutate state ad hoc.

MCP tools enforce the caller's project scope. A project agent reads and changes
only its own project's records; only the assistant and workspace routines reach
across projects. A bot is scoped to its own hidden project and also reaches the
user projects its settings name, only when it names one. The assistant is the
built-in bot (`bots.v1` entry `assistant`): its sessions keep the `assistant`
role, which grants that reach, and carry `bot_id = 'assistant'`. A caller-supplied
`project_id` never widens that scope. Shared memory is the one deliberate
exception: every local agent reads and adds to the same notes, whose project
labels guide retrieval, not visibility.
Administrative and owner-only tools (settings, MCP servers, assistant) are
registered as hidden, so agents can neither list nor call them.

Never edit a harness's own configuration (`~/.claude.json`,
`~/.codex/config.toml`, OpenCode settings). Deliver Patterm's MCP servers
and settings per launch through files in Patterm's directories, `-c` overrides,
or runtime APIs. Never put secrets such as MCP server env values, tokens, or
headers in harness arguments, where `ps` and the `processes` table show them;
use the `patterm-mcp --mcp-exec`, `--mcp-headers`, and `--mcp-bridge` shims.

Routines are durable schedules, separate from `TimerService`. They have no
permission or approval setting, so unattended runs keep the harness's native
prompts. Quit cancels timers but leaves routines, which activate only after
runtime reconciliation.

## Storage

Use SQLite in the platform app data directory. Do not use project-local `.patterm/project.db` for v1.

The former execution-owning task model is removed from active UI, API, MCP, and schemas. Independent project todos and scratchpads coordinate work without owning agents, processes, worktrees, or conversations. Historical migrations
remain. Before task-removal migrations, archive task-only documents and verify
consistent backups of both `app.db` and `history.db`. Retain record IDs, project
ownership, native resume IDs, worktree paths/branches, diffs, and history.
Never restore an older application against migrated databases.

The server defaults to `~/.local/share/patterm-server`. Acquire the runtime lock
before opening databases or starting workers. Desktop and server cannot share a
live data directory.

## Git integrations

Agents can use `gh`, `tea`, and provider MCP tools natively. They can attach verified external references to todos, scratchpads, and sessions. Patterm stores links and metadata; it does not fetch, synchronise, or modify external issues or pull requests.
Worktrees belong directly to projects. Generate a branch from the worktree name
and reject collisions. Branches created by Patterm should use:

```txt
patterm/<friendly_id>
```

Patterm should not commit automatically. Agents abandon a worktree once it's
finished with: `worktree_abandon` deletes its directory through an unforced
`git worktree remove`, and refuses while a process works there or work would be
lost. Unlinking a worktree only changes Patterm's records. Never delete a
branch.

## Validation

- New test files are opt-in. Do not create unit, integration, end-to-end, or spec
  files, or new test-only helpers/fixtures, unless the user explicitly requests
  their creation or approves it first. A request to implement, fix, test, or verify
  something does not by itself authorize new test files. Assume no by default;
  ask only when creating them has a concrete benefit, not as a routine step.
- Prefer running existing tests and direct browser/runtime checks without adding
  test files. Where test changes are in scope, exercise observable behavior rather
  than asserting source-code strings, implementation shapes, or that tests exist.

Run affected tests and checks locally for fast feedback. CI runs the full builds and `check:ci`; inspect its coverage and run any relevant checks locally that CI does not cover. If CI is unavailable, run the checks needed to validate the change locally and report any remaining gaps. Use the commands below as needed rather than running the entire list for every change:

```sh
pnpm install
```

Available pnpm commands:

```sh
pnpm run typecheck
pnpm run check
pnpm run build
pnpm run build:server
node --test tests/serviceInstallerSmoke.mjs
```

For Rust changes, run the checks CI runs. The server crates and the Rune client
(`ui/`) are separate workspaces:

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo fmt --all --manifest-path ui/Cargo.toml -- --check
cargo clippy --locked --all-targets --manifest-path ui/Cargo.toml -- -D warnings
cargo test --locked --manifest-path ui/Cargo.toml
```

A test fails when the TypeScript bindings in `resources/js/api/generated/` are out
of date. Rewrite them with
`UPDATE_BINDINGS=1 cargo test -p patterm-protocol -p patterm-history export_bindings`.

## Licences

Patterm is MIT licensed. After adding, removing, or upgrading a dependency, run
`pnpm run notices` and commit `THIRD_PARTY_NOTICES.md`. Do not add GPL, LGPL, or
AGPL dependencies without approval. Code copied from another project, such as
shadcn-vue components, needs a manual entry in `scripts/third-party-notices.mjs`.
The licence and notices ship inside the app (Settings › About) and must work
offline. If you vendor or modify an Apache-2.0 dependency such as
`alacritty_terminal`, keep its NOTICE text and mark the local changes.

## Changelog

Update `CHANGELOG.md` for notable changes. Follow Keep a Changelog 1.1.0 section names: `Added`, `Changed`, `Deprecated`, `Removed`, `Fixed`, and `Security`.

## Server lifecycle

Closing a client or losing its connection must not stop agents, processes,
timers, or imports. Installed Linux services keep supervised Integrated agent
hosts and PTYs in independent, versioned host units. App restart reconnects to
live hosts; native processes and sleeps continue. Persist timer deadlines and
deliver overdue callbacks after reconnection. Closing the Rune app leaves
everything running; only an explicit Quit stops all managed hosts, including
older generations. Reboot still requires explicit native resume, except for
bots: Patterm resumes each bot's conversation when it starts.

Bind the server to loopback and validate Host/Origin. Tailscale access must be
restricted to the owner. Browser requests use the owner identity; do not accept
a client-selected agent identity. Keep CLI MCP sockets local. Never enable Funnel.

A paired host's UI can use only the routes and socket operations listed in
`crates/patterm-server/src/relay/allowlist.rs`; anything missing is refused on
both hosts. Add entries there deliberately, and never push or credential
channels. Gate every operation that writes to a terminal or Integrated session
on the client controlling that process, through the socket's `check_control`. In
the TypeScript server the same rules live in `app/Http/BrowserTools.ts`.
Disconnect and resynchronise slow WebSocket consumers instead of buffering
without a bound. When the connection drops, reject pending requests and never
retry or replay terminal input or mutating commands; on reconnect, resubscribe
and request a full terminal refresh before applying incremental frames.

Use `scripts/install-service.mjs --output-dir` for installer tests. Do not change
live services, lingering, or Tailscale routes as a side effect of builds or tests.
The live service runs `~/.local/share/patterm/current/target/release/patterm-server`,
so `pkill`/`pgrep` patterns such as `patterm-server` match it.
Stop throwaway servers by their own recorded PID, never by command-line pattern.
The generated user service uses control-group cleanup and a bounded stop timeout.
