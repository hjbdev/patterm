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

Commands arrive as HTTP routes, socket operations, or MCP tool handlers, typed in
`patterm-protocol` and validated before use. An action is one use case; models are
SQLite-backed; policies check permission; listeners do side effects.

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

The Rust server gives browsers Rune at `/`, from the web build
`ui/scripts/build-web.sh` makes (`dist/renderer` in an install). The page must work
at every old Vue address, and `public/sw.js` keeps its path and root scope: saved
links, installed apps and push subscriptions depend on them.

The Vue renderer (`resources/js`), the Electron shell, and the TypeScript backend
(`app/`) are deprecated. The Rust server no longer serves Vue, and no release uses
Electron or the TypeScript backend. Don't add features there, and don't break the
endpoints they call. They need Node >=24 <27 and pnpm v11.

## Terminal Implementation

`patterm-terminal` owns PTY/process runtime and terminal state for user shells and command processes. It runs inside a supervised host process, so a server restart doesn't end it. Keep its protocol stable: a new server reconnects to hosts an older version started. PTY recording is debug-only.

Both renderers use WebGPU first with a WebGL fallback. On resize, recompute the fallback's viewport, projection, framebuffer-dependent resources, and cell quad buffers, without visible tearing.

## UI Direction

Rune's UI is in layers under `ui/crates/patterm-ui/src/`. Look for an existing
piece before drawing a new one:

- `ds/`: colours, type, spacing, and every icon. Views take them from here.
- `components/`: shared controls. They never use `state/` or `views/`.
- `state/`: `AppState`, server calls, and rules about what the user may do.
- `views/`: screens and product-specific pieces. They draw state and report
  actions; they don't decide anything.

Records from a paired host carry a `host` field and host-qualified IDs; show the
host's name beside them in muted text. Preserve the established visual language.
Browser paths are server paths; hide native directory browsing in browser mode.

## MCP Conventions

- Tool names are snake_case, never dotted. Handlers validate their input and go
  through actions/services.
- Antigravity, Codex, and Claude get the tools in `CORE_TOOLS`
  (`crates/patterm-protocol/src/mcp.rs`) directly and reach the rest through
  `help` and `execute`; OpenCode has its own code mode and gets every tool.
- Agents show figures with `figure_render`. To take a tool away, register it as
  `retired` with what replaced it: agents started before the update still call it.
- Everything a tool returns or declares costs agents context. Keep descriptions
  to a sentence, give each tool only its own usage notes, and don't repeat them
  in launch instructions (`crates/patterm-server/src/agents/context.rs`).
- Tools enforce the caller's project scope, and a caller-supplied `project_id`
  never widens it. Only the assistant and workspace routines reach across
  projects, with one exception: an agent may read (`get_conversation_output`) and
  message (`send_message`) a thread of another user project on this host that the
  owner named in a prompt to it, and that thread may reply once messaged. Only
  text the owner sent on this host grants this
  (`crates/patterm-server/src/mentions.rs`), never an agent's, bot's, timer's or
  routine's. A bot is scoped to its own hidden project plus the user projects its
  settings name, when it names one. The assistant is the built-in bot (`bots.v1`
  entry `assistant`) with the `assistant` session role.
- Register owner-only tools (settings, MCP servers) as hidden, so agents can
  neither list nor call them.
- Agents never control another host's agents; they message them. The one write
  across hosts is saving a routine, which the other host then owns and runs.
- A child's `notify_user` and `request_close` go to its parent, not the user.
- `feed_post` puts an update or question on the user's feed. Replies reach the agent as `[feed reply]` messages.

Never edit a harness's own configuration (`~/.claude.json`,
`~/.codex/config.toml`, OpenCode settings). Deliver Patterm's MCP servers
and settings per launch through files in Patterm's directories, `-c` overrides,
or runtime APIs. Never put secrets such as MCP server env values, tokens, or
headers in harness arguments, where `ps` and the `processes` table show them;
use the `patterm-mcp --mcp-exec`, `--mcp-headers`, and `--mcp-bridge` shims.

Routines are durable schedules, separate from timers. They have no per-routine
permission or approval setting: when Patterm Auto mode is off, unattended runs
keep the harness's native prompts; when Patterm Auto mode is enabled (with
`include_routines` on by default), routine sessions participate in Auto mode.
Quit cancels timers but leaves routines, which activate only after runtime
reconciliation.

## Storage

Use SQLite in the platform app data directory. Do not use project-local `.patterm/project.db` for v1.

Todos and scratchpads coordinate work without owning agents, processes,
worktrees, or conversations. Keep historical migrations, and never restore an
older application against migrated databases. A migration that removes data needs
a verified backup of `app.db` and `history.db` first, and must retain record IDs,
project ownership, native resume IDs, worktree paths/branches, diffs, and history.

The server defaults to `~/.local/share/patterm-server`. Acquire the runtime lock
before opening databases or starting workers. Desktop and server cannot share a
live data directory.

## Git integrations

Patterm stores links to issues and pull requests; it does not fetch, synchronise,
or modify them. Worktrees belong directly to projects. Generate a branch,
`patterm/<friendly_id>`, from the worktree name and reject collisions.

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

Run affected tests and checks locally; CI runs the full builds and `check:ci`.
Run anything relevant that CI doesn't cover, and report remaining gaps.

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

For the deprecated TypeScript and Vue code: `pnpm run typecheck`, `check`,
`build`, `build:server`, and `node --test tests/serviceInstallerSmoke.mjs`.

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

The Rust server runs on Linux, macOS and Windows with the same behaviour.
Everything it needs from the system goes in `crates/patterm-platform`; other
crates call it and don't branch on the platform. Where the systems work in
different ways, such as starting hosts, use one module per platform with the same
functions, as `hosts/units.rs` does. See "macOS and Windows: the Rust server" in
`docs/development.md`.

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
