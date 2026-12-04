# Coverage: TypeScript sources to the Rust rewrite

Every source file in `app/`, `server/`, `desktop/`, `mcp/`, `routes/`, `database/`, `scripts/` and
`native/terminal-core/src` mapped to the milestone that ports it, per `PLAN.md`'s coverage rule.
Files were classified by reading them. A file with concerns in several milestones has one row per
concern; its line count is on the first row only.

- **Milestone:** M1–M8 as in `PLAN.md`; `after cutover` for Windows-only code (PLAN "Platforms");
  `dropped` with the reason; `decision needed` where the plan doesn't settle it.
- **Rust home:** a crate from the PLAN workspace layout, or `resources/js` for client-side code.
- **Status:** `todo`, then `done`, `partial` (with what's left) or `dropped` as each milestone closes
  its rows (`WORKING.md`).
- Migration files are grouped (a fresh Rust set replaces them); every table they create is in
  "Database tables" below.

## Rows per milestone

| Milestone | Rows |
|---|---:|
| M1 | 70 |
| M2 | 44 |
| M3 | 34 |
| M4 | 79 |
| M5 | 41 |
| M6 | 45 |
| M7 | 97 |
| M8 | 10 |
| after cutover | 2 |
| decision needed | 5 |
| dropped | 43 |
| **Total** | **470** rows for 462 files, 86,484 lines |

## Decisions needed

- `scripts/benchmarks/historyRedaction.mjs`: Measures the TS implementation deleted at cutover; PLAN silent on porting benchmarks (port as a Rust bench in M6 or retire)
- `scripts/benchmarks/terminalTransport.mjs`: Measures TS code deleted at cutover; PLAN silent on porting benchmarks
- `scripts/benchmarks/workbenchHistory.mjs`: Measures TS code deleted at cutover; PLAN silent on porting benchmarks
- `scripts/cargo.mjs`: Only builds native/terminal-core for pnpm scripts (cmd.exe-safe); PLAN's Cargo workspace builds with mbx/cargo directly. Retire or keep for resources/js scripts
- `scripts/check-ci.mjs`: Runs TS smoke tests deleted with app/; PLAN names contract tests but not the post-cutover CI runner

## Where the code and the plan differ

The milestone column follows the code. These are reported to Harry, not edited into PLAN milestone scope.

- `session_context` is an M3 core tool, but it also returns todos, scratchpads and references (M5). M3 shipped the worktree part; M5 completed it.
- Restart-all is in the M2 command palette core, but it relaunches Integrated agents (`RestartAgentSessionAction`, `integrated_restart_all`), so it lands in M4.
- `spawn_agent` with `conversation_id` resumes from imported history, which arrives in M6; M4 resumes live and native sessions only.
- M3's core tool list omits tools whose services exist by then: `help`, `execute`, `stop_process`, `restart_process`, `rename_process`, `send_input`, `get_process_status`, `get_process_ports`, `search_output`, `wait_for_pattern`, the other `timer_*` tools, and `worktree_*` and `diff_*` beyond `worktree_create`. All are classified M3.
- The importer manifest omits the data directory's `archives/` (task-removal archives written by migration 000017, which DISPOSITION says to preserve).
- DISPOSITION.md cites the wrong or incomplete migrations for `processes` (070–071 don't touch it; 13 column migrations are missing), `sessions` (070), `routines` (038 missing) and `assistant_memory` (059 missing).
- No document lists the triggers the Rust schema must recreate: 38 `context_revision_*` triggers on 13 tables (the `decisions` pair has no delete trigger) and 3 `history_embedding_message_*` triggers that fill the embedding queue.
- PLAN makes installers `patterm-server` subcommands but doesn't say what fetches the binary on a first install (today `install.sh` via curl).

## Client calls still on `/api/rpc`

The Vue client reaches the server three ways: `rpc()` channels and UI tool calls (`window.patterm.call`) over `/api/rpc`, and requests over `/api/events`. M1 moved the boot path (session, settings, the workbench snapshot) and local projects, logos and the folder picker to the typed API. M2 moved the workbench reads, the command palette, and starting, renaming, stopping and closing shells; terminal requests go over `/api/events`. M7 moved a local agent's secrets: `GET /api/processes/{id}/secrets`, and saving and removing over `/api/events` (`patterm:secrets:save`, `patterm:secrets:remove`); a paired host's agents keep `secret_session_list`, `secret_save` and `secret_remove` until pairing. M7 also moved a local agent's browser: `GET /api/browser/{process_id}/state` and `/frame`, and acting in it over `/api/events` (`patterm:browser:input`, `:navigate`, `:select-tab`, `:help-done`, `:help-decline`); a paired host's agents have no browser here. M4 moved harness presets, the model catalogue and transcript images (`harnessApi`), and the conversation pane: reads over `agentsApi`, subscriptions and writes over `patterm:agent:*`, through `lib/agentConversation.ts`, which keeps the desktop app's IPC until cutover; /restart and the resume dialog's own-conversation restart use `patterm:agent:restart`, and /new uses `patterm:agent:new`. Idle compaction settings use `settingsApi.idleCompaction`. Until imported history (M6), an ended agent's pane is empty but shows it ended, and older pages carry no archived rows from a resumed conversation's import. Each row below moves to the typed API in its milestone; a paired host's `project_create` and `fs_directories` keep using that host's tools until pairing (M7). Tool names come from a search for literal names at call sites.

| Call | Milestone |
|---|---|
| `patterm:mcp:help` | M3 |
| `patterm:notifications:{state,list,read,resolve}`, `patterm:integrated:call`; tools `harness_list`, `harness_models`, `harness_models_refresh`, `harness_presets`, `settings_harness_presets_get`, `settings_harness_presets_update`, `integrated_get` (an ended agent's transcript, and the resume dialog; M6), `close_request_answer` | M4 |
| `patterm:notifications:test`, `patterm:settings:notifications:{get,update}`, `patterm:push:{key,subscribe,unsubscribe,list}`, `patterm:presence:update`; tools `notifications_test`, `settings_notifications_get`, `settings_notifications_update`, `media_get` (a page the Rust server renders carries `patterm-typed-api`, so paired-host notification settings and test use the typed routes; TS and Electron have no marker and keep the tools) | M5 |
| tools `history_search`, `history_resume`, `history_import`, `history_import_status`, `history_reset_imports`, `settings_semantic_search_get` | M6 |
| `patterm:settings:summaries:{get,update,test}`, `patterm:debug:log`; tools `project_list`, `settings_status_label{s_get,_save,_delete}`, `figure_get`, `figure_template_page`, `settings_figures_{get,update}`, `settings_figure_templates` and the context operations (paired hosts), `bot_*`, `settings_bots_get`, `settings_bots_update`, `routine_run`, `mcp_callback_paste`, `secret_session_list` (paired hosts), `browser_frame`, `browser_state`, `usage_summary`, `settings_usage_plans_get`, `settings_usage_plans_update`, `settings_summaries_get`, `settings_summaries_update`, `settings_summaries_test`, `settings_telemetry_get`, `settings_telemetry_update`, `telemetry_record`, `telemetry_feedback`, `settings_updates_get`, `settings_updates_update`, `settings_updates_check`, `settings_updates_apply` | M7 |
| `patterm:bootstrap`: declared in `env.d.ts`, never called | dropped |

## `app/` (root)

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `App.ts` | 1386 | Options, application interface, bootstrap payload | M1 | patterm-server | todo |  |
| `App.ts` |  | Startup core: debug log, database, Personal project, settings, event-loop monitor | M1 | patterm-server | partial | Database and settings done (`main.rs` startup, `settings.rs`). Left: Personal project (M1 second half), debug log, event-loop monitor. |
| `App.ts` |  | Change notification, workbench sync/patches, data-changed events | M2 | patterm-server | done | `workbench/`: versioned snapshot and patches on `DataChanged` (workbench or context topics); data-changed omits the workbench topic. Paired-host merging is M7. |
| `App.ts` |  | Terminal service, startup frame buffering, reconciler, terminal client requests, quit | M2 | patterm-server | done | `terminals/`, `hosts/`, `processes::reconcile`, `quit.rs`. Frames are consumed from the host connection as it opens, so start-up needs no separate buffer. |
| `App.ts` |  | Timers, worktrees, diffs, MCP registry, code mode, MCP socket start | M3 | patterm-server | partial | MCP: `mcp::Tools::build` in `configure`; `serve` starts `McpSocket` on `<data>/mcp.sock` and stops it first on shutdown. `Timers`, `Diffs` and `Uploads` are container instances; `start_terminals` restores and starts timers once processes are reconciled. |
| `App.ts` |  | Integrated agents: supervisor, launcher, adapters, parent requests, idle compaction, Codex/OpenCode servers, harness discovery, model catalogue | M4 | patterm-server | done | Composition root is `lib.rs`: `harness::Harnesses` (host supervision), `agents::Agents` (sessions, prompts, controls), `agents::requests::ParentRequests`, idle compaction (`agents::compaction`), `agents::opencode` (tracked prompts, service restart), harness discovery and the model catalogue (`harnesses`). Hibernation is `agents::hibernation` (see IntegratedAgentService). |
| `App.ts` |  | Notifications: delivery, triage, activity listener, push, snooze, project snooze | M5 | patterm-server | todo | Basic notification wiring is M4. |
| `App.ts` |  | History DB, keyword search, import queue, watcher, checkpoints, semantic search | M6 | patterm-server | partial | `HistoryService` (`src/history/`) opens history.db at startup after the terminal hosts; the queue, watcher and embedding loop run on server tasks. Shutdown stops the watcher, refuses new jobs, cuts the running job short (its writes roll back), joins the queue, embedding loop and startup import, and closes history.db after requests drain, before the runtime lock is released. Turn-end checkpoints (`IntegratedHistoryCheckpoints`) flush a settled turn's provider through the watcher. `HistoryService::start` hands the opened history to `MemoryReview::set_history`. Tighten after M4 (ResumeIdCapture plus title sync): until sessions record resume IDs, TypeScript's goldens show imported conversations under the titles of the sessions that resumed them, so `tests/contract.rs` compares `history_list`/`history_get` by native title, `search_conversation_history` as a set without titles or scores, and app `search` by its app rows plus its history rows as a set without titles (the "search history" case matches transcript text, not session titles) |
| `App.ts` |  | MCP hub, OAuth, permission gate, HTTP proxy, routines, bots, Discord, Focus inbox | M7 | patterm-server | partial | External MCP: `mcp::external::service::External` (one `Tokens`, `OAuth`, `Hub` and `McpHttpProxy`), started in `serve` after the MCP socket and stopped with it. The permission gate is `mcp::code_mode` (ask seam until M4 part 2). Routines: `routines::Routines` is an instance; its loop is spawned after agents are reconciled, and runs may start once a harness discovery has recorded the installed CLIs (a failed first scan retries every 30 s). Quit and shutdown close it before hosts stop. Bots and Discord remain; the Focus inbox storage and claim layer is `bots::inbox`, with controls and native digest delivery next. |
| `App.ts` |  | Secrets vault/runner/proxy and session reaping, browser service | M7 | patterm-server | done | Secrets done: `main.rs` starts the proxy and the 60 s expiry sweep (`secrets::sweep`) and stops runs and the proxy on shutdown; `secrets::reap_on_change` ends ended sessions' runs within a second of a workbench change. The redactor's known values are `Secrets::known_values`, for whatever builds history `ImportInputs::secrets` (the server doesn't import history yet). Browser service done: `Browsers` is a container instance; `main.rs` reaps ended sessions' browsers and preview profiles at start, runs its idle loop, and stops every browser and the virtual display on shutdown; `browser::reap_on_change` stops ended sessions' browsers within a second of a workbench change. |
| `App.ts` |  | Usage, prices, alerts, Antigravity quotas, auto summaries, telemetry, updates | M7 | patterm-server | partial | Usage, model prices, runaway alerts and telemetry are done (`usage/`, `usage::alerts`, `telemetry.rs`, all started in `main.rs`). Antigravity quota polling needs harness discovery and its sessions, and auto summaries need harness discovery, the OpenCode server and Integrated titles. Update settings and release checks are ported; apply waits for the signed M8 installer. |
| `App.ts` |  | Paired hosts, peer links, remote client, project links, remote timer watches | M7 | patterm-server | todo |  |
| `App.ts` |  | Background startup and ordered dispose/shutdown | M1 | patterm-server | partial | Ordered start and reverse stop in `main.rs` (lock, `app.db`, listeners, exit 75). Later services join that list as they are ported. |
| `README.md` | 28 | Developer notes on the TS app/ layout | dropped | — | todo | TS layout doc; PLAN: app/ deleted at cutover. |

## `app/Actions/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `AbandonWorktreeAction.ts` | 12 | Thin action: unregister a worktree (worktree_abandon) | M3 | patterm-core | done | `worktrees::abandon`; also nulls `sessions.worktree_id`. HTTP `DELETE /api/worktrees/{id}` and `worktree_abandon`. |
| `AutoSummaryActions.ts` | 34 | Auto-summary settings and control actions; hidden settings tools | M7 | patterm-core | partial | Registers hidden (UI-only) MCP tools. Settings get/update are done: hidden `settings_summaries_get`/`_update` (`mcp/tools/harness.rs`) and `GET`/`PUT /api/settings/auto-summaries`. `settings_summaries_test` and `auto_summary_control` wait for service wiring. |
| `BrowserActions.ts` | 153 | Agent browser open/help, UI view and control of agent Chrome | M7 | patterm-server | done | `mcp/tools/browser.rs`: `browser_open` and `browser_request_help`, matching the goldens except `browser_open`'s patchright note (PLAN: CDP URL only; the contract test drops that note from the golden). UI reads are `GET /api/browser/{process_id}/state` and `/frame` (`http/browser.rs`); input, navigation, tab choice and help answers are `patterm:browser:*` `Access::Controller` socket operations (`browser/socket.rs`), replacing the hidden tools. The "Needs you in its browser" notification and `[browser]` agent messages come from the `BrowserHelpRequested`, `BrowserHelpSettled` and `BrowserAgentMessage` events, through `notifications::listeners` (the agent message leaves its other requests open, as TS's `preserve_attention`). Refusing paired hosts' callers ("Browsers belong to agents on their own host") arrives with peer v3. |
| `CloseProcessAction.ts` | 108 | Close a process/agent and cascade to descendants | M2 | patterm-server | done | `processes::close` and `close_process` close commands and Integrated agents, stop descendants, dismiss notifications and release todo leases. The TS cascade takes one snapshot. Rust rechecks for new descendants in the writer transaction before closing the family, and keeps stopping them until that check is clear. Child registration and restart reparenting check the parent in the same writer transaction as the change. A CLI that finishes starting after close is stopped before its first prompt. Agent starts and wakes, terminal starts and relaunches, and edits that replace a terminal finish registration or cleanup even if the caller disconnects. |
| `CloseRequestActions.ts` | 118 | request_close: record, announce and answer close requests | M4 | patterm-core | done | `notifications::close_requests`: request (a child's routes to its parent through `AgentMessages`), pending, announce at turn end (`notifications::activity`), clear on a user message (`patterm:agent:send`) and on `notifications::user_input`, answer. Closing an agent goes through `processes::close`, which stops it. The answer is `POST /api/processes/{id}/close-request` rather than the hidden `close_request_answer` tool, which no client calls. |
| `CreateProjectAction.ts` | 102 | Create a project from a directory | M1 | patterm-core | done | `projects::create`, `POST /api/projects`. In patterm-server (see CONVENTIONS). |
| `CreateWorktreeAction.ts` | 26 | Create worktree and link it to calling agent | M3 | patterm-core | done | `worktree_create` links an agent's new worktree to its session (`session_worktrees::link_agent_worktree`). |
| `DiscoverHarnessesAction.ts` | 66 | Discover installed harness CLIs and persist installations | M4 | patterm-core | done | `harnesses::discover`: upserts one row per harness (`harness_installations`, unique by harness) and records `harness.discovered` only when something changed; `harness_discover`, `POST /api/harnesses/discover`. Runs in the background at start-up. |
| `FinishedSubagentsAction.ts` | 46 | Find reported, idle child agents for command palette close | M4 | patterm-server | done | `agents::finished::finished_subagents`: running, idle child agents with an `agent.reported` event and nothing running below them, oldest first. Used by the palette's `process:close-finished`. |
| `GetCurrentDiffAction.ts` | 24 | diff_current with default worktree resolution | M3 | patterm-core | done | `diff_current`; agents default to `session_worktrees::default_worktree_id`. |
| `GetDiffFileAction.ts` | 17 | diff_file for one path | M3 | patterm-core | done | `diff_file`. |
| `HostActions.ts` | 169 | Paired host overview, rename, pair, unpair, peer pair request | M7 | patterm-core | done | Peer protocol v3 (`PEER-V3.md`). `pairing::actions` behind typed `/api/hosts` routes; `POST /api/peer/pair` checks the version before the code (v2 gets 409 `{error}` and keeps its code), and consumes only the exact code it checked. |
| `LinkWorktreeAction.ts` | 21 | Register existing worktree and link to agent | M3 | patterm-core | done | `worktree_link`, linking to the agent's session as create does. |
| `ListDirectoriesAction.ts` | 104 | Server-side directory listing for project picker | M1 | patterm-core | done | Windows drive listing waits for post-cutover Windows. `directories::list`, `GET /api/directories`; a relative path is taken from home (TS used the server's working directory). |
| `ListWorktreesAction.ts` | 12 | List a project's worktrees | M3 | patterm-core | done | `worktree_list` and `GET /api/projects/{id}/worktrees`. |
| `McpServerActions.ts` | 294 | External MCP server CRUD, sign-in, tool permissions, test | M7 | patterm-mcp | done | `mcp::external::settings` behind the typed API (`http/mcp_servers.rs`): list with sign-in state, save (cancels a sign-in and invalidates the hub), delete, import, Test (`patterm_mcp_client::probe`, 20 s), sign-in start/cancel/complete/paste, sign-out, tool permissions list/set. Live-checked against stdio and HTTP mocks. |
| `NewAgentSessionAction.ts` | 97 | Launch a fresh agent session, optionally replacing one | M4 | patterm-core | done | `agents::new_session`, socket op `patterm:agent:new` (`AgentNew` → `AgentNewStarted`): a fresh orchestrator with the agent's harness, model, effort, speed, live worktree and directory through `agents::start`; an ended agent, or an idle or failed one without running children, is closed and named in `replaced_process_id`. |
| `NotificationActions.ts` | 149 | notify_user, notification list/read/resolve, update notice | M4 | patterm-core | partial | `notify_user` tool, `GET /api/notifications/state`, `GET /api/notifications`, `POST /api/notifications/{read,resolve}`, `notifications::user_input` (resolves handled requests and clears a close request) and `reported`. The update notice is `notifications::listeners::update_available`. Left: host-refused and delivery-failed notices (with updates and paired hosts, M7), quiet (bots, M7). |
| `NotificationActions.ts` |  | Presence updates, test notification, Web Push key/subscribe | M5 | patterm-core | done | Typed notification settings, test and push routes; presence updates on the socket. Paired settings and the test notice also use the hidden tools. |
| `OnboardingActions.ts` | 132 | Onboarding status (harness sign-in, steps) and dismissal | M5 | patterm-server | done | `onboarding.rs` (`status`, `update`), `onboarding.v1`; `GET`/`PUT /api/settings/onboarding`. A refresh reads the shell environment again (`shell_environment::fresh`) and runs discovery; sign-in uses `SignInChecks` with that environment. |
| `PreviewHtmlFigureAction.ts` | 54 | html_preview: render agent page off screen for screenshot | M7 | patterm-server | done | `mcp/tools/figures.rs` `html_preview`: stores local images and videos as `html_render` does (`figures::store_local`), builds the page with `figures/page.rs` and draws it with `browser/preview.rs`. Offered by the server now, so the server's goldens lack it; the contract test checks its catalogue entry. |
| `ProjectContextAction.ts` | 137 | Todos, scratchpads, references, decisions, session_context operations | M5 | patterm-core | done | `context::operations`: one declaration per operation registers its MCP tool and serves the owner's `POST /api/projects/{id}/context/{operation}`, with TS's argument schemas. Writes run in a transaction. The owner's calls need an existing project and announce each tool's change topics. |
| `ProjectLinkActions.ts` | 104 | Link projects across paired hosts | M7 | patterm-core | done | `pairing::actions` (`host_projects`, `link`, `unlink`) and the `projects.list/link/unlink` peer methods; link writes commit under the fence only while their link generation is current. |
| `ProjectLogoAction.ts` | 153 | Project logo candidates and set/clear logo | M1 | patterm-core | done | `projects::logo`, `GET /api/projects/{id}/logo-candidates`, `PUT /api/projects/{id}/logo`. |
| `ProjectSnoozeActions.ts` | 116 | Snooze and wake whole projects with reminders | M5 | patterm-server | done | `snooze::ProjectSnoozes` (`snooze`, `wake`, `run` after reconciliation, at most a minute late); `PUT`/`DELETE /api/projects/{id}/snooze`; `projects.snoozed_until` (migration 000650), `Project.snoozedUntil`. |
| `QuitApplicationAction.ts` | 41 | Quit: stop timers, terminals, agents and all hosts | M2 | patterm-core | partial | `quit::quit`: stops every host generation (`systemctl --user stop`), marks processes stopped, tells clients, exits 0. Timers (M3) and agents (M4) join it. |
| `ReconcileRuntimeAction.ts` | 63 | Reconcile DB process/session rows with live host inventory | M2 | patterm-core | partial | `processes::reconcile` against the host inventory at start-up. Sessions are M4. |
| `RegisterProcessAction.ts` | 96 | Register process row; process ID high-water allocation | M2 | patterm-core | done | `processes::create` with `next_id` and `record_id_high_water` sharing one SQL expression; `process.started` on the timeline. |
| `RegisterSessionAction.ts` | 104 | Register an Integrated agent session row | M4 | patterm-server | done | `agents::launch::register`: the session row (identity, role, bot, cwd, worktree, names, model, effort, tier, resume ID and status), inheriting a resumed conversation's context (`launch::inherit`), and the `session.started` timeline event. `runtime_state` is JSON (`{hostKind, epoch, saved}`), not TS's argv encoding. |
| `RegistryActions.ts` | 85 | Factory wiring the core actions together | M1 | patterm-server | todo | Wiring only; each wired action carries its own milestone. |
| `RemoveProjectAction.ts` | 120 | Remove project: fence launches, stop agents, unlink, drop history | M1 | patterm-core | partial | Touches timers, links and history queue from later milestones. `projects::remove`, `DELETE /api/projects/{id}`: fence, high water, cascade, timeline. Each milestone adds its step: stopping processes and cancelling timers (M2), unlinked rows, links (M7), history (M6). |
| `RenameProcessAction.ts` | 28 | Rename a process (user or agent source) | M2 | patterm-core | partial | Also backs rename_process/session_rename tools. `processes::rename`, `PUT /api/processes/{id}/name`. The agent source is done (M5): `rename_process` and `session_rename` set `sessions.auto_title` unless the user named the session (`display_name`), matching TS's `title_set_by_user`. The user's rename of an agent's session display name arrives with sessions (M4). |
| `RenameProjectAction.ts` | 41 | Rename a project | M1 | patterm-core | done | `projects::rename`, `PUT /api/projects/{id}/name`. |
| `RenderHtmlFigureAction.ts` | 134 | html_render: validate page, store images/videos, save figure | M5 | patterm-server | done | `figures::Figures::render`. Local images are copied into the transcript image store, `<data>/transcript-images` (`<sha>.<ext>`, 0600, 7-day / 256 MiB prune every 50 stores), by `figures/images.rs`, the same layout the Integrated hosts write. The browser reads them like transcript images, through `GET /api/transcript-images/{sha256}` (`transcript_images::read`: a regular file under 10 MiB, sniffed and rehashed on read); `/api/figure-images` is gone. Desktop and paired hosts keep the old `integrated_image` read. TS's per-file read cache is left out. Argument checks run in the handler with zod's messages and order, except a wrong type or missing field, which gets the schema validator's message. |
| `RestartAgentSessionAction.ts` | 240 | Restart one agent session, and restart-all | M4 | patterm-server | done | `agents::restart` (`Agents::restart`, `restart_all`; socket op `patterm:agent:restart`, palette `app:restart-agents`): stop or recover, resume in a new process with the live model, effort and tier, inherit context, move subagents and timers, `force` for a running turn. Live-checked with Claude, Codex, agy and OpenCode: prompt, interrupt, restart with resume, spawn_agent with report_to_parent. An OpenCode session moved with session_move restarts in its new directory, with the worktree there, when that is inside the project; a directory that is gone or outside the project refuses the restart before the agent stops. The directory comes from `agents::opencode::session_directory`, over the host's `harness.opencode_session_directory`, so ended agents are read too. |
| `RestartOpenCodeServiceAction.ts` | 24 | Restart the shared OpenCode server | M4 | patterm-server | done | `agents::opencode::restart_service`: the available CLI from `harness_installations` (else "OpenCode is not installed"), the host's `harness.opencode_restart` (`Harnesses::opencode_restart`, with the daemon spec launches send, so it works with no OpenCode session running), then an `opencode.service_restarted` timeline event (actor user, `{version}`). Running turns are interrupted by the restart itself and Patterm's sessions reconnect, as in TS. Exposed as the hidden tool `opencode_service_restart` and `POST /api/harnesses/opencode/restart` (`OpenCodeServiceRestarted`), which the client's `harnessApi.restartOpenCode` calls from IntegratedConversation's version-mismatch recovery and `lib/launchErrors`. |
| `ResumeConversationAgentAction.ts` | 154 | Resume a history conversation as a live agent | M4 | patterm-server | done | `agents::resume`: the conversation's native provider and thread, its recorded cwd or the live worktree's, the registered worktree containing it, and a running empty tab replaced once the new agent starts. Replacement is rechecked under the prompt admission chain, including prompt reservations made while the new CLI boots, so a tab that gained work stays open; a hibernated or restored-placeholder tab is always kept, and the final check and close run as a service-owned task so a browser disconnect cannot strand a half-stopped tab. The conversation must belong to the caller's project. Backs `spawn_agent` with `conversation_id` (a child of the caller) and `POST /api/history/resume` (the owner's top-level resume); the palette's `history:resume:<id>` uses it too. The client picks the typed route only when the Rust page advertises `window.patterm.typedApi`; a TypeScript-served or Electron page keeps the `history_resume` tool call. Refuses an unknown conversation, one outside the project, a provider Patterm cannot resume, a conversation with no native ID, and a missing working directory before any agent starts. |
| `SearchArtifactsAction.ts` | 12 | Keyword search over app records (artifact FTS) | M5 | patterm-core | done | `search::search`, behind the `search` tool and `GET /api/search`. |
| `SecretActions.ts` | 275 | Secret request/list/run/write/fill and UI save/remove | M7 | patterm-server | done | `mcp/tools/secrets.rs` (`secret_request`, `secret_list`, `secret_run`, `secret_write`, matching the goldens, with TS-sealed values in the cases) and `secrets/socket.rs` (`GET /api/processes/{id}/secrets`, `patterm:secrets:save` and `:remove` as `Access::Controller` socket operations, replacing the hidden tools). `browser_fill_secret` is in `mcp/tools/browser.rs`, through `secrets::browser_fill` (`BrowserFill::allowed(host)`, `value`, `filled`), matching the goldens. Refusing paired hosts' callers ("Secrets belong to agents on their own host") arrives with peer v3. The "Needs a secret" notification and `[secrets]` agent messages come from the `SecretRequested`, `SecretSettled` and `SecretAgentMessage` events, through `notifications::listeners`. |
| `SemanticSearchActions.ts` | 40 | Semantic search settings/status hidden tools | M6 | patterm-history | todo | Registers hidden (UI-only) MCP tools. |
| `SendMessageAction.ts` | 201 | send_message delivery to agents, processes, assistant, bots | M3 | patterm-core | partial | `mcp::tools::coordination::send_message`: parent and scoped targets, report-timer instructions, `[message from …]` delivery through `agent_messages::type_into` (Integrated prompt or terminal input), queued and uncertain results, the parent's reply clearing its child's notices, `message.sent` records (goldens in `tests/goldens/mcp`). Assistant messages now go through `bots::relay`: 8 KB and six-per-sender per minute, a non-user heading, report-timer callbacks taken and restored on refusal/uncertainty, the record written in the same detached task, and an explicit temporary refusal while persisted Focus is on. Local process IDs written with this host's own prefix are normalised before alias and bot lookup; paired-host addresses still route remotely. Other bots, Focus controls and native digest delivery, notification digests and routine report handoff remain for later A2 work; the durable inbox storage and claim/recovery layer is in place. `host:process` targets go through `cross_host::send` (status, `peer_message_id`, detail; the assistant is refused), with goldens for the refusals. |
| `SnoozeActions.ts` | 112 | Snooze agents, reminders, wake on activity | M5 | patterm-server | done | `snooze::{snooze_agent, unsnooze_agent, dismiss_reminder, activity, user_input}`; `POST`/`DELETE /api/processes/{id}/snooze`, `DELETE .../snooze/reminder`; `processes.snoozed_at`, `snooze_reminder` (000650); the workbench's typed `AgentSnooze`. Wakes from `notifications::activity` (not while compacting) and `user_input`/`user_moved_on`; the announced wake replaces the turn-finished notice. |
| `StatusLabelActions.ts` | 117 | Status labels: settings, status_set, create | M5 | patterm-core | done | `status_labels.rs`: settings, save, delete, set, create, user_input. Pins are `processes.status_label_{id,set_at,set_by}` (`2026_12_06_000030`). `user_input` clears an agent's own label. The browser's Integrated send, goal set/resume and queue steer (`agents/socket.rs`) call it, best effort, as TS's `integrated_send`/`integrated_goal`/`integrated_queue_update` did. |
| `StopProcessAction.ts` | 59 | Stop a process or agent | M2 | patterm-core | partial | `processes::stop`, `POST /api/processes/{id}/stop`, `patterm:terminal:stop`. Agents are M4. |
| `TabLayoutActions.ts` | 49 | Tab layout get/save | M5 | patterm-core | done | `tab_layouts::{get, save}` behind `GET`/`PUT /api/settings/tab-layouts/{scope}`, replacing the hidden tools. A stale save is a 409 with TS's "changed elsewhere" message, which `useTabLayouts` retries on. Paired hosts never had them: TS refused remote callers. |
| `UpdateSessionTitleAction.ts` | 16 | Update a session's title from its harness | M4 | patterm-server | done | `Agents::refresh_title` in `agents::prompts` asks the harness for a title after a prompt (`Command::Title`) and updates `sessions.last_title` for the live session; restarts carry it over in `agents::restart`. |
| `UsageActions.ts` | 20 | Usage summary with Antigravity quotas | M7 | patterm-core | partial | `usage_summary` (MCP, workspace scope only) and `GET /api/usage`. The Antigravity quota refresh on each read waits on M4, with `AntigravityQuotaService`. |

## `app/Agents/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `AgentAdapterRegistry.ts` | 63 | Registry of harness adapters by ID and capability | M4 | patterm-host | done | Replaced: the host dispatches on `harness_host::Launch` (one adapter per harness in `patterm-host/src/harness/`), and `AgentCapabilities::of` gives each harness's capabilities. |
| `AgentCapabilitiesDto.ts` | 48 | Client DTO of adapter capabilities; harness tier/reasoning defaults | M4 | patterm-protocol | done | `patterm_protocol::harnesses::AgentCapabilities` with each adapter's values (`AgentCapabilities::of`), shown on `harness_list` and the workbench. `features.service_tier` replaces `harnessSupportsServiceTier` (presets, `agents::start`), and Claude's default reasoning levels are in `harnesses::models`. The adapter-only fields (hibernation, archive fallback) belong to AgentProtocol; which harnesses hibernate is `agents::hibernation::supported`. |
| `AgentProtocol.ts` | 344 | Adapter interface: capabilities, launch, controls, runtime state | M4 | patterm-protocol + patterm-host | partial | Replaced by the host protocol (`patterm_protocol::harness_host`: `Launch`, `Command`, `SessionInfo`, snapshots and events) and `AgentCapabilities`. Hibernation's `supported` and Claude's `canResume` are `agents::hibernation` (`supported`, `claude_conversation_saved`), not adapter fields. Left: the archive fallback (`archiveFallback`), which waits for imported history (M6). |
| `HistoryTaskProjection.ts` | 118 | Project history messages into Claude/Antigravity task output | M4 | patterm-harness | done | `patterm-harness::task_output::history_messages`, reusing `patterm-history` parsers (built without default features). |
| `OpenCodeProjection.ts` | 260 | Project OpenCode rows into conversation messages | M4 | patterm-harness | done | `patterm-harness::opencode::projection`, checked against TS goldens. |
| `SessionRuntimeState.ts` | 110 | Parse/serialise argv-encoded session runtime state | M4 | patterm-server | done | `sessions.runtime_state` is now JSON (`{hostKind, epoch, saved}`, written by `agents::launch`), so nothing parses argv at runtime. The M8 importer decodes TS's stored state and argv-packed bookkeeping (`import::legacy`, after `resolveSessionRuntimeState`), drops the dead host fields and fills Codex's `saved` (IMPORT.md, "Transforms"). |

## `app/Bots/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `BotAvatar.ts` | 31 | Bot avatar kinds and picture validation | M7 | patterm-core | done | `patterm_protocol::bots::{BotAvatar, BotAvatarKind}`; one emoji (by grapheme) and the picture data URL are checked in `bots::settings`. |
| `BotIdentity.ts` | 10 | Assistant bot ID and voice names | M7 | patterm-core | done | `patterm_protocol::bots::{ASSISTANT_BOT_ID, BotVoiceName}`. |
| `BotSettings.ts` | 217 | Bot settings schema: profile, purview, voice, Discord | M7 | patterm-core | done | `bots::settings`: the one `bots.v1` reader (`read`/`bot`) at `readBotSettings` parity, with the legacy assistant settings, profile-copy migration written back under `WRITING`, and bots that don't read dropped; `update` checks the owner's save as zod did (paths such as `bots[0].avatar`), merging `bots` and `userName` over what's stored in one writer transaction, checking the list as stored with the kept assistant, and writing only on change; the overview hashes the same stored JSON it decoded, and a stale whole-list save returns 409. The routines, memory, request and purview readers use it. |

## `app/Commands/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `CommandPalette.ts` | 742 | Palette core: list/run, process, navigation, app commands incl Quit | M2 | patterm-core | partial | `palette.rs`, `GET /api/commands`, `POST /api/commands/run`: process rows and actions, New terminal/process, projects, settings, search, Quit. Agent, worktree, timer, preset and assistant rows, and restart-all, arrive with M3/M4. |
| `CommandPalette.ts` |  | Agent commands: new/restart/resume, close finished subagents | M4 | resources/js + patterm-server | done | The client builds the agent commands (`lib/commandPalette.ts`). New conversation goes to `patterm:agent:new`, restart to `patterm:agent:restart`, spawn and preset launches to `POST /api/agents`; `history:resume:<id>`, `process:rename`, `process:close`, `process:close-finished`, `timer:set` and `app:restart-agents` run in `palette.rs`; the server lists Close finished subagents for the open live agent when it has any, with TS's hint and confirmation, and refuses a paired host's agent. |
| `CommandPalette.ts` |  | Worktree and project commands | M3 | patterm-core | done | `worktree:create`, `worktree:link`, `worktree:shell:<id>`, `worktree:abandon:<id>`, `timer:cancel:<id>`, `timer:pause:<id>` and `timer:resume:<id>` in `palette.rs`. Quit's confirmation counts timers. |

## `app/Database/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `Migration.ts` | 21 | Migration interface types | M1 | patterm-db | done | Laravel migration files in `crates/patterm-server/database/migrations/`; forward-only. Lives in patterm-server, not patterm-db (see CONVENTIONS). |
| `Migrator.ts` | 166 | Run migrations; refuse databases newer than app | M1 | patterm-db | done | Laravel's migrator, plus `database::migration_state`, which refuses a database with unknown migrations (including a TypeScript-migrated one). |
| `SqliteConnection.ts` | 138 | node:sqlite wrapper with Windows path-key function | M1 | patterm-db | done | SQLx through Laravel's named connections (`database.rs`). The Windows path key waits for post-cutover Windows. |

## `app/Harness/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `HarnessPresets.ts` | 233 | Preset schema, seeding, lookup, launch selection | M4 | patterm-core | done | Types and checks in `patterm_protocol::harnesses` (trimmed, bounded, unique IDs and names, reasoning needs a model, tiers only for Codex, defaults exist); lookup and `resolve_launch`/`launch_selection` in `harnesses::presets` for the launcher. |
| `HarnessProvider.ts` | 56 | Harness provider interface, sign-in check types | M4 | patterm-harness | done | `harnesses::providers::Provider` and `SignInCheck`; `first_semver`. |
| `McpDelivery.ts` | 239 | Per-launch MCP config for Claude, Codex, OpenCode | M4 | patterm-server | done | `agents::delivery`: Patterm's own MCP server in each harness's form (Claude config file, Codex `-c` overrides, agy servers, OpenCode through the daemon's shim), with the identity in a 0600 file, never in argv. The user's own servers come from the hub's `mcp::external::delivery::launch_entries`, which `agents::launch` calls before `assemble`: Claude's join the config beside `patterm` (Patterm's entry wins), agy's are appended to its servers, Codex's join the `-c` overrides and app-server's environment (with Codex's native config read), and OpenCode's become `OpenCodeLaunch.mcp_servers`. Codex's MCP start-up failures reach the server as `Change::McpFailed`, and `delivery::codex_failed` raises `codex_startup_notice` for the user's delivered servers (as `name`, `patterm_<name>` or `patterm_<name>_<n>`), keyed `mcp-startup:<name>`, as TS did. Failures that arrive before `thread/start` returns are held and replayed, and the snapshot's `mcpFailures` carries them to a subscriber that missed the events, as TS's seed replay did. |
| `ModelCatalog.ts` | 201 | Model catalogue schema and per-harness parsers | M4 | patterm-harness | done | Types in `patterm_protocol::harnesses`; parsers and built-in Claude aliases in `harnesses::models`. The cached catalogue isn't length-checked on write (the server writes it), so an over-long CLI label is kept rather than failing the refresh. |
| `ProfileLook.ts` | 30 | Face/avatar look enums for presets and bots | M4 | patterm-core | done | `patterm_protocol::harnesses::ProfileLook` and the `Face*` enums. |
| `providers.ts` | 93 | Claude/Codex/OpenCode/agy discovery and sign-in probes | M4 | patterm-harness | done | `harnesses::providers::PROVIDERS`, with each CLI's version and sign-in probe. |

## `app/Http/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `BrowserTerminalSessions.ts` | 230 | Per-socket terminal subscriptions, control ownership, ordered writes | M2 | patterm-server | partial | M1: subscriptions, control ownership and the gate in `socket/mod.rs`. M2: `terminals/socket.rs` subscribes the host while any client watches, sizes before the first snapshot, keeps resize sequences, and releases on leave. M7: paired hosts' terminals subscribe and take control through the relay, with control checked on both hosts. Integrated sessions (M4) remain. |
| `BrowserTools.ts` | 52 | Allow-lists of UI-callable tools and control-gated operations | M1 | patterm-server | partial | PLAN replaces /api/rpc tool calls with a typed client API; control gating centralised. Tool names catalogued separately. Control gating: `socket::Access::Controller`; each milestone registers its control operations there. `BROWSER_TOOLS` goes as each caller moves to the typed API. |
| `ClientConversationSubscriptions.ts` | 98 | Per-client conversation subscriptions with snapshots | M4 | patterm-server | done | `agents::socket` (`patterm:agent:subscribe`) over the socket registry (`socket::Sockets::subscribe`/`unsubscribe`, dropped with the client): subscribe first, then the snapshot, so racing events carry later revisions; four concurrent reads per client. The server follows each session from its host once and fans events out, rather than a native listener per client. |
| `RemoteAccessPlan.ts` | 90 | Plan listen addresses for local/Tailscale/network modes | M7 | patterm-server | done | `remote::plan` and `remote::apply_route`, planned in `main.rs` once the runtime lock is held and applied after listening. The local origin stays `http://127.0.0.1:<port>` (M1's default) where TS used localhost; both are allowed origins. Tested in `remote_access_plans_routes_and_owner_checks` with a fake CLI. |
| `ResponseCompression.ts` | 61 | Brotli/gzip for static files and replies | M1 | patterm-server | done | tower-http `CompressionLayer` (Brotli, gzip) on the whole router; no compressed-file cache. |
| `ServerAccess.ts` | 275 | Password scrypt, HMAC cookie, server-access.json, loopback uid | M1 | patterm-server | done | `access.rs` and `peer.rs`; contract test against a Node-minted hash and cookie. The Remote access setting is typed (`RemoteAccess`) and refused at load when invalid, as TS refused it; `set_remote_access` keeps TS's checks. |
| `UploadService.ts` | 107 | Upload store and MIME sniffing | M3 | patterm-server | partial | Done: the store (`uploads.rs`): retention, size and count limits, safe names, one save at a time. Left for M4 part 2: `describe` and MIME sniffing, whose only caller is Integrated prompt delivery. |
| `WebServer.ts` | 762 | HTTP server: Host/Origin, sign-in routes, /health, static with session meta, /figure-frame, /api/rpc | M1 | patterm-server | partial | Done: Host/Origin/fetch-metadata/Tailscale checks, sign-in routes, password change, `/health`, static files with session meta, `/figure-frame`, security headers. The 32/128 request bounds (503), as `http::limit`. Left: OAuth callback, peer pairing, and `/api/rpc` until each caller moves to the typed API. |
| `WebServer.ts` |  | WebSocket /api/events: events, bounded buffers, ordered lane, presence | M1 | patterm-server | done | `socket/`: data-change events, bounded outboxes and sends, the five lanes, heartbeat, 4001 on password change, drained on stop. No permessage-deflate (axum has none); terminal snapshots go uncompressed until M2 decides. Presence registers with notifications (M4). No operations are registered until M2 (terminals) and M4 (Integrated calls, presence), so until then every socket request is answered "Unknown operation". |
| `WebServer.ts` |  | Terminal frames and control-gated terminal operations on socket | M2 | patterm-server | done | Damage frames to subscribers, mouse modes to subscribers, OSC 52 to the controller only; `patterm:terminal:*` operations, writes gated by `Access::Controller`. Snapshots stay uncompressed (no permessage-deflate in axum). |
| `WebServer.ts` |  | /api/upload | M3 | patterm-server | done | `POST /api/upload`, body limited to 10 MiB. A paired host's agent is refused with 409 until M7. |
| `WebServer.ts` |  | Conversation subscriptions and integrated writes on socket | M4 | patterm-server | done | `agents::socket` registers the subscription and every agent write (send, interrupt, permission, question, form, configure, command, goal, compact, queue, restart, task-stop) as `/api/events` operations, the writes as `Access::Controller`; `/new` is `agents::new_session`. |
| `WebServer.ts` |  | /api/figure-video streaming | M5 | patterm-server | done | `http/figures.rs`: `GET /api/figure-video/{sha256}` streams the handle `locate` opened, with TS's headers. A missing video is 404 `{"message": ...}` (TS: `{"error": ...}`); the client checks only the status. |
| `WebServer.ts` |  | /oauth/mcp/callback, /api/access/remote, peer pair and link | M7 | patterm-server | partial | `GET`/`POST /api/access/remote` done (`http/remote.rs`): checks the bind address against this machine and the owner against the CLI login, and restarts itself under a supervisor. Removing the password is refused while a network listener runs. The OAuth callback and peer pair/link are not ported yet. |

## `app/Listeners/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `IntegratedActivityNotifications.ts` | 94 | Turn/attention notifications from agent activity changes, with triage | M4 | patterm-core | partial | `notifications::activity`: `activity_changed` on `ActivityChanged` (turn tracking in `processes.turn_started_at`, failure episodes, waiting notices, routing a child's requests through `ParentRequests::handles`, `preserve_attention`, resolving handled requests, clearing stale close requests, error notices, turn-finished notices or the close request's announcement). Compaction reads `cache_compaction_notice`. Snooze wakes come first and replace the turn-finished notice (M5). A turn is triaged through `notifications::triage`, which quiets routine ones. Left: a bot's reply as the notice text and `botSilent` (M7). |
| `IntegratedHistoryCheckpoints.ts` | 21 | Queue history import when an agent turn ends | M6 | patterm-server | done | `history::checkpoints::activity_changed` listens to `ActivityChanged`: leaving `working`/`thinking` for a settled or user-blocked state reads the session's harness and calls `Running::flush`, which asks the existing `HistoryWatcher` for that provider's sources (coalescing with pending work, no blocking import). A missing history service or session does nothing. Synthetic contract test dispatches the event and sees the turn import without the watcher debounce. |

## `app/MCP/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `McpHelperAccess.ts` | 61 | Checks MCP header/exec helper callers against their harness identity | M7 | patterm-mcp | done | PLAN redesign in `mcp::external::service::delivered`: a helper reaches only servers delivered to its caller (enabled; `direct` only for code-mode harnesses). The cutover key and launching-identities map are dropped (sessions register before start). OpenCode bridge callers wait on `mcp::opencode::is_bridge` (M4 part 2). |
| `McpSocketServer.ts` | 204 | Local socket JSON-RPC serving tool calls and catalogue to the shim | M3 | patterm-mcp | partial | Socket server, caller identity, OpenCode bridge identity. `mcp::socket`: version 2 lines, catalogue (with and without identity), catalogue-subscribe and `catalog_changed`, calls as the identity's agent, cancel, 0600 socket, 4 MiB line and 64-call bounds. Left: OpenCode bridge identity (`opencodeBridge`/`opencodeSessionId` reply "OpenCode bridge is unavailable") with the harness drivers (M4). |
| `McpSocketServer.ts` |  | MCP server helper ops: mcp-headers, proxy-headers, endpoint, exec | M7 | patterm-mcp | done | `mcp-headers`, `mcp-proxy-headers` (agents only), `mcp-endpoint` and `mcp-exec` in `socket.rs`, checked by `service::delivered`. OpenCode bridge callers are refused until M4 part 2 merges. |
| `ToolRegistry.ts` | 247 | Tool registry: descriptors, annotations, call routing, observers | M3 | patterm-mcp | done | `mcp::registry`: typed `tool(..).handle(..)` builder, schemars input schemas checked on every call (`mcp::schema`), snake_case and duplicate checks, hidden, unavailable, describe, per-tool `Effect` for annotations and change topics (replacing the name sets). Call observers (usage telemetry) arrive with usage (M7). | `call_public` records tool usage through telemetry.
| `createMcpRegistry.ts` | 3508 | Registry wiring, caller resolution, project/process scoping helpers | M3 | patterm-mcp | partial | Caller identity, project scope, bot purview and assistant workspace-scope helpers (bot/assistant branches exercised from M7). `mcp::callers`: `Caller::resolve` ("Unknown or inactive agent identity"), `project_for`, workspace scope, bot purview from `bots.v1` (user projects only). `Caller::process_for` and `worktree_for` scope processes and worktrees; `process_for` reads this host's own `<name>:` prefix as local. Paired hosts' agents read as a `remote` caller scoped to the linked project (`cross_host::remote_caller`). |
| `createMcpRegistry.ts` |  | Core tools: whoami, help, execute, process status/output/input/stop/restart/rename/ports, list_processes, spawn_process, send_message, report_to_parent, close_process, get_project_status, wait_for_pattern, search_output | M3 | patterm-mcp | partial | Registers agent-facing MCP tools. report_to_parent also routes to routines and Focus-mode bots (M7 branches). whoami, help, execute and get_project_status are done (goldens in `tests/goldens/mcp`). get_project_status lists processes from M2's table; `waiting_for` and `turn_started_at` are filled (M4); `status_label` joins with status labels, and the assistant overview's `open_notifications` with notifications. The process tools (`mcp::tools::processes`) are done, matching the TS catalogue and goldens; Integrated agents' output, search and send_input tails read their conversation text (mode `conversation`, with activity and hint), and output watches search it. send_input types into agents through `agent_messages::type_into` and clears the target's notices for the user or its parent. send_message and report_to_parent are in `mcp::tools::coordination`: report_to_parent records `agent.reported`, takes report timers' callbacks along and restores them when delivery fails or is uncertain; routine reports and Focus-mode parents are M7. |
| `createMcpRegistry.ts` |  | Timer tools: timer_set, idle/reported any/all, cancel, pause, resume, list | M3 | patterm-mcp | done | `mcp::tools::timers`, matching the TS catalogue and goldens. Unlike TS, timer_list, timer_cancel, timer_pause and timer_resume reach only timers that call back the caller's projects' processes (all for the assistant). Report timers watch a paired host's agent as `host_<uuid>:process_id`, satisfied by its `message.received`; idle timers refuse it. |
| `createMcpRegistry.ts` |  | Worktree and diff tools: worktree_create/link/list/abandon, diff_current, diff_file | M3 | patterm-mcp | done | `mcp::tools::worktrees`, matching the TS catalogue and goldens. Agents are recorded as themselves, even when they pass actor_type. |
| `createMcpRegistry.ts` |  | Owner terminal tools: terminal_process_* and process_create/restart/update | M2 | patterm-server | done | Hidden UI tools; become typed client API in the redesign. Typed API instead: `/api/processes*` and `patterm:terminal:*` on the socket. |
| `createMcpRegistry.ts` |  | Owner project tools: project_list/create/get, fs_directories, logo candidates/set | M1 | patterm-server | todo | Hidden UI tools; become typed client API. |
| `createMcpRegistry.ts` |  | Integrated agent tools: spawn_agent, integrated_* (send, interrupt, goal, replies, task output…), get_conversation_output | M4 | patterm-mcp | partial | spawn_agent (`mcp::tools::agents`, through `agents::start`) and get_conversation_output (`mcp::tools::conversation`) are done; the integrated_* UI tools are `/api/events` operations in `agents::socket`, control-gated there. Live-checked with Claude, Codex, agy and OpenCode: prompt, interrupt, restart with resume, spawn_agent with report_to_parent. spawn_agent's `conversation_id` resumes an imported conversation through `agents::resume`, with its provider, cwd and worktree inferred, and only in the caller's project. |
| `createMcpRegistry.ts` |  | Agent lifecycle tools: integrated_new, integrated_restart, integrated_restart_all | M4 | patterm-server | done | Hidden UI tools. PLAN MISMATCH: M2 lists restart-all in the command palette core, but integrated_restart_all restarts Integrated agents, which need M4. integrated_new is the socket op `patterm:agent:new` (`agents::new_session`), integrated_restart is `patterm:agent:restart` and restart-all is the palette's `app:restart-agents` (`agents::restart`). |
| `createMcpRegistry.ts` |  | Harness tools: harness_list/discover/launch/presets/models, preset CRUD, opencode_service_restart | M4 | patterm-server | done | harness_list, harness_presets, harness_models (goldens), and hidden harness_discover, settings_harness_presets_get/update, harness_preset_create/update/delete, harness_models_refresh in `mcp/tools/harness.rs`. harness_launch is the typed route `POST /api/agents` (`LaunchAgent` → `LaunchedAgent`), called by the client's `harnessApi.launch`. Hidden opencode_service_restart restarts OpenCode's server (`agents::opencode::restart_service`), also `POST /api/harnesses/opencode/restart`. |
| `createMcpRegistry.ts` |  | Subagent oversight and basic attention: parent_request_reply, agent_request_reply, notify_user, request_close, close_request_answer, notification_list | M4 | patterm-mcp | done | `notify_user`, `request_close`, `notification_list` (`mcp/tools/attention.rs`, goldens), `parent_request_reply` and `agent_request_reply` (`mcp/tools/requests.rs` over `agents::requests::ParentRequests`). A child's requests reach its parent through live `AgentMessages`. `close_request_answer` is `POST /api/processes/{id}/close-request`. |
| `createMcpRegistry.ts` |  | Status labels, session_rename, settings status labels, process_status_set | M5 | patterm-mcp | done | `mcp::tools::session`: status_set, status_label_list, status_label_create and session_rename match the TS catalogue and goldens. The hidden settings_status_label{s_get,_save,_delete} and process_status_set tools are typed routes: `GET`/`POST /api/settings/status-labels`, `DELETE /api/settings/status-labels/{id}`, `PUT /api/processes/{id}/status-label`. `GET` omits TS's `colors`; clients take them from the generated `StatusLabelColor`. |
| `createMcpRegistry.ts` |  | Shared memory wiring and memory_review_activity/checkpoint | M5 | patterm-mcp | partial | `mcp/tools/memory.rs`: memory tools for every local agent session, review tools for the assistant and workspace routines, matching TS goldens (catalogue, help, replies). The OpenCode catalogue bug (PLAN "OpenCode and memory tools") is fixed in M4 part 2: both shims send the bridge token with `catalog`, and the server lists it as a local OpenCode agent of unknown role (`Caller::opencode_bridge`), so the memory tools show. Paired-host callers have no memory, as in TS; they arrive with M7. |
| `createMcpRegistry.ts` |  | Attention: agent/project snooze, settings_notifications_*, notifications_test, app-record search | M5 | patterm-server | done | Search is agent-facing and has MCP goldens; the client uses `GET /api/search`. The other tools are hidden. The client uses `processesApi`/`projectsApi` for snooze and `notificationsApi` for local settings and tests. |
| `createMcpRegistry.ts` |  | HTML figures: html_render, template_*, figure_get, figure settings | M5 | patterm-mcp | done | `mcp::tools::figures`: html_render, template_list, template_get and template_publish match the TS catalogue and goldens (success, refusals, versioning, replace-by-id, switch off). The figures switch is a static read at start-up, on change and before each figure call, because the registry's `unavailable` check is synchronous. Code-mode `execute` lifts each html_render hash into `figures` (latest per id), as TS. Template argument errors name the field ("invalid arguments for template_get: version ...") instead of zod's issue list. The hidden figure_get, figure_template_page, settings_figures_get/update and settings_figure_templates are typed routes: `GET /api/figures/{sha256}`, `GET /api/figure-templates/page`, `GET`/`PUT /api/settings/figures`, `GET /api/settings/figure-templates`; a paired host's figures still go through its tools (M7). |
| `createMcpRegistry.ts` |  | html_preview registration (desktop page previewer only) | M7 | patterm-server | done | `mcp/tools/figures.rs`, on the server, through headless Chrome over CDP. |
| `createMcpRegistry.ts` |  | History tools: search_conversation_history, history_*, media_list/get, history_resume | M6 | patterm-history + patterm-server | partial | `search_conversation_history`, `history_list` and `history_get` (`src/mcp/tools/history.rs`) match the TS catalogue and call goldens over synthetic Claude and Codex transcripts, with semantic matches marked. Deliberate change: `history_get` refuses project agents a conversation linked to no project, which TS let any agent read by ID; the assistant, workspace routines and bots (within their purview) keep their reach, and the check reads the same snapshot as the messages. The browser's reads (`history_families`, `history_search`, `history_list/get`, `media_list/get`) became `/api` routes (`src/http/history.rs`), and its resume is `POST /api/history/resume`; their hidden tools are not registered. A TypeScript-served page keeps the tool calls, chosen once by the page's `typedApi` marker. Paired hosts: the picker's list, search and resume relay through typed `client.api` routes. A remote tab uses the host in its active process ID to name the matching linked project; a local tab stays local and a directly qualified project is preserved. `replace_process_id` and `replaced_process_id` are qualified, responses return qualified process/session/replacement IDs, and a process on another host is never offered as a replacement. The peer still runs the normal owner route, so a foreign conversation or replacement fails the project check, and IDs naming another host are refused as onward. The history page's read-only `history_families`, `history_get`, `media_list` and `media_get` relay too: a qualified record or an explicit `?host=` on a linked project selects the peer, family and media replies qualify conversation/session IDs and media hashes, and a message anchor stays scoped to its conversation. The command palette reads and resumes a paired host's history through the same `history_list` and `POST /api/history/resume` routes: an explicit page `?host=`, a directly qualified project, or the routed tab's session or process ID selects the host; a local context stays local, the links alone never choose a peer, and a tab on another host is never replaced. Rows carry the read context they were loaded for, so a host or project switch hides them and closes their saved-conversation pages without disturbing unrelated forms, and a late reply cannot relabel or resume an old row. Imports, resets, deletes and history settings stay local, and a generic `/api/rpc` bridge remains unavailable. Left: `history_import`, `history_import_status`, `history_reset_imports`, `history_delete`, `history_configure`, `history_sources`, and the semantic settings tools. |
| `createMcpRegistry.ts` |  | Assistant and bots: assistant_overview, focus, stay_quiet, assistant_project_*; routine, Discord and usage registration | M7 | patterm-mcp | partial | `mcp::tools::assistant`: `assistant_overview` (assistant and workspace routines, with open notifications, as get_project_status's workspace view) and `assistant_project_list/create/rename` (assistant only, matching the TS catalogue). `stay_quiet` is registered in `cli.coordination`: local agents only, trimmed UTF-16 reason, a `bot.stayed_quiet` timeline mark, and only the current turn's finished notice resolved (all open ones when no turn is tracked). Focus tools remain the later A2 cohort. |
| `createMcpRegistry.ts` |  | Cross-host: host_read and host:process address routing for reads, messages, timers | M7 | patterm-mcp | partial | `mcp::tools::hosts`: host_read, host:process routing for read tools including get_conversation_output (others refused), send_message to host:process, paired rows and `unavailable_hosts` in list_processes and get_project_status, remote report watches; goldens in `tests/goldens/mcp`. Routine tools' `host` goes through `cross_host::routine`. |
| `registerAssistantMemoryTools.ts` | 39 | Registers assistant_memory_read/search/write | M5 | patterm-mcp | done | `mcp/tools/memory.rs`. Schema checks run before the memory switch is read, so a call that is both invalid and disabled reports the invalid field, where TS said disabled. |
| `registerBotTools.ts` | 95 | Owner bot settings, start/restart, voice calls, Focus mode | M7 | patterm-server | partial | Typed client API, not tools: `GET`/`PUT /api/settings/bots` (`remote` is empty until pairing), `GET /api/bots/state`, `GET /api/bots/{bot}/state`, `POST /api/bots/{bot}/start`, and the Controller-gated socket operation `patterm:bot:restart`. Focus mode is A2; Discord status and token B; voice C. |
| `registerDiscordTools.ts` | 76 | discord_reply and owner Discord status/token tools | M7 | patterm-mcp | todo | Registers agent-facing MCP tool (discord_reply). |
| `registerHostTools.ts` | 26 | Owner pairing tools: pair, unpair, codes, project links | M7 | patterm-server | done | Replaced by typed routes under `/api/hosts` (`http::hosts`); `resources/js/lib/hosts.ts` uses them in the browser. |
| `registerIdleCompactionTools.ts` | 32 | Owner idle compaction settings get/update | M4 | patterm-server | done | Hidden `settings_idle_compaction_get`/`_update` in `mcp/tools/harness.rs` (the update still requires all three harnesses), and `GET`/`PUT /api/settings/idle-compaction` for the client. `afterMinutes` comes from the fixed delays; Rust capabilities carry no cache lifetimes. |
| `registerMcpServerTools.ts` | 29 | Owner external MCP server CRUD, import, test, sign-in | M7 | patterm-server | done | Typed API instead (`/api/mcp-servers*`, `/api/mcp-sign-in/*`); `resources/js/lib/mcpServers.ts` uses it locally. A paired host's Settings keeps the tool names until pairing lands (M7 pairing), which registers them or moves the peer to the typed API. |
| `registerMcpServerTools.ts` |  | Owner code-mode tool permission rules list/set | M3 | patterm-server | done | `GET`/`PUT /api/mcp-servers/{key}/tools`, `patterm` for Patterm's own. |
| `registerOnboardingTools.ts` | 31 | Owner Get started checklist status/update | M5 | patterm-server | done | Hidden owner tools in `mcp::tools::harness`; the client uses `onboardingApi`. |
| `registerProjectContextTools.ts` | 76 | Todo, scratchpad, reference and decision tools from ProjectContextAction | M5 | patterm-mcp | done | The 28 tools match the TS catalogue, including its quirks: reference_list is a write that changes nothing, scratchpad_detach isn't destructive, and todo_lease_revoke is hidden. 55 golden call cases cover the tools; replies compare with generated UUIDs, the current time and lease expiries normalised. |
| `registerProjectContextTools.ts` |  | session_context, worktree_attach, worktree_detach | M3 | patterm-mcp | done | `worktree_attach`, `worktree_detach` and `session_context` with todos assigned to the session, its scratchpads and references, paged as TS did). Shared notes in `context::operations::NOTES`. |
| `registerProjectTools.ts` | 31 | Owner project_rename and project_remove | M1 | patterm-server | todo | Hidden owner tools. |
| `registerRoutineTools.ts` | 253 | Routine tools with forwarding to a paired host | M7 | patterm-mcp | partial | `mcp::tools::routines`: all ten tools, matching the TS catalogue and goldens (scope, validation, bot refusal, listing, runs, log, update and delete cases). `routine_run_now` refuses `host` before schema checks through `ToolBuilder::precheck`. Any other `host` is forwarded by the registry's router (`tools::hosts::route`) through `cross_host::routine`, with TS's texts for an empty or unknown host, an unlinked project and a workspace or remote caller (goldens). The receiving host runs them with `routines::serve_remote` as a remote caller in the linked project, recording the paired agent as the creator (`created_by_remote_name`, `created_by_remote_process_id`). |
| `registerTelemetryTools.ts` | 25 | Owner telemetry settings, record and feedback | M7 | patterm-server | done | Browser routes, not hidden tools: `GET`/`PUT /api/settings/telemetry`, `POST /api/telemetry/{record,feedback}`. |
| `registerUpdateTools.ts` | 30 | Owner update settings, check and apply | M7 | patterm-server | done | HTTP routes, not hidden tools: `GET`/`PUT /api/settings/updates`, `POST /api/updates/check` and `/api/updates/apply` (`http/updates.rs`); the client's `updatesApi`. A paired host's updates still go through its tools until pairing is ported. |
| `registerUsageTools.ts` | 37 | usage_summary and owner usage plan settings | M7 | patterm-mcp | done | `mcp::tools::usage`, matching the catalogue goldens and four call cases (dates read `<since>`/`<day>`; captures run with a dead proxy so neither side fetches prices). The owner plan settings are `GET`/`PUT /api/settings/usage-plans`. |

## `app/Platform/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `Environment.ts` | 52 | Case-insensitive env helpers (Windows) | M1 | patterm-core | todo | Mostly Windows; trivial in Rust std::env. |
| `Executable.ts` | 104 | Find executables; Windows .cmd shim resolution and escaping | M2 | patterm-host | partial | Linux needs no shim resolution: hosts start through `systemd-run` with `std::process::Command`. PATH lookup is `harnesses::run::find_executable`; Windows parts after cutover. |
| `Ipc.ts` | 70 | Socket path to Windows named pipe; stale socket cleanup, 0600 | M3 | patterm-mcp | partial | Windows pipe naming waits for post-cutover Windows. Unix: stale-socket removal (only a socket), 0600, in `mcp::socket`. |
| `LinkedEntries.ts` | 20 | Hard-link or copy a file (auth files for auto summaries) | M7 | patterm-harness | dropped | The Linux runner symlinks Codex `auth.json` into a private home. The TypeScript Windows hard-link and copy/write-back paths stay with the Windows release. |
| `PathIdentity.ts` | 64 | Stored/native path normalisation and SQL path keys | M1 | patterm-core | todo |  |
| `Paths.ts` | 25 | Path normalise/compare/containment | M1 | patterm-core | todo |  |
| `ProcessTree.ts` | 18 | Kill a process tree | M2 | patterm-host | done | The terminal host ends a PTY's descendants (`process_cleanup.rs`); Windows after cutover. |
| `ServiceProcess.ts` | 92 | Spawn/exec resolved commands, stop children, user home | M2 | patterm-host | partial | M2 spawns only `systemctl`/`systemd-run`, with `std::process::Command`. Later services port what they use. |
| `Shell.ts` | 36 | Default shell and shell argv | M2 | patterm-terminal | done | `processes::shell_argv` and `command_of`: `$SHELL -lc <command>`, or the shell alone. |

## `app/Repositories/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `WorkbenchRepository.ts` | 541 | Workbench snapshot DTOs and query | M2 | patterm-db | partial | DTOs move to patterm-protocol. `workbench::build`, DTOs in `patterm_protocol::workbench`: projects with context revisions, processes from the last 24 hours, and discovered harnesses with capabilities. `projectSessions` (`workbench::sessions`, typed `SessionDto` with close requests; `summary` is the typed `AutoSummaryDto` from the joined process's `auto_summary*` and `auto_status` columns (`mapAutoSummary`: null unless text, time, provider and model are all set); snooze is `AgentSnooze` (`mapSnooze`: `snoozedAt` only while running, a reminder until dismissed); `statusLabel` is the typed `SessionStatusLabel` (`{id, name, color, setBy, setAt}`) for a running process whose label still exists, from `processes.status_label_*` and `status_labels::settings`) and `record`'s session are M4's. Worktrees and timers (M3) and remote records (M7) stay empty lists. |

## `app/Runtime/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `AcpIntegratedHost.ts` | 1267 | Antigravity ACP host process: drives agy acp over JSON-RPC | M4 | patterm-host + patterm-harness | done | Driver in `patterm-harness::acp`; projection in `acp::projection` (rows, paging, diff previews, images), checked against TS goldens. The harness host role (`patterm-host harness`, `crates/patterm-host/src/harness/`) runs it with the others: one process per build generation, a session per driver and projection, a panic failing only its session. Windows stop ends only the CLI, not its tree (after cutover). |
| `AntigravityPromptReceipt.ts` | 185 | Watches agy transcript/inbox to confirm a prompt was received | M4 | patterm-harness | done | `patterm-harness::acp::receipt`, with the PNG-as-JPEG rule and inbox steers. |
| `AntigravitySubagents.ts` | 1030 | Tracks Antigravity subagents and workflow logs | M4 | patterm-harness | done | Tracker in `patterm-harness::acp::subagents`; `acp::projection` nests its steps as transcript rows. |
| `ApplicationLock.ts` | 17 | Runtime lock via exclusive SQLite transaction on runtime.lock.db | M1 | patterm-server | done | `runtime_lock.rs`, same `runtime.lock.db` protocol. |
| `ClaudeIntegratedHost.ts` | 1727 | Claude host process: drives claude -p stream-json, control requests | M4 | patterm-host + patterm-harness | done | Driver in `patterm-harness::claude`; projection and live workflow state in `claude::projection`, checked against TS goldens. The harness host role (`patterm-host harness`, `crates/patterm-host/src/harness/`) runs it with the others: one process per build generation, a session per driver and projection, a panic failing only its session. Quiet replies are M7. Windows stop ends only the CLI, not its tree (after cutover). The context always goes through a 0600 file; TS passes it in argv unless it holds a handoff. |
| `CodexIntegratedHost.ts` | 290 | Codex host process: runs codex app-server, bridges its socket | M4 | patterm-host + patterm-harness | done | `patterm-harness::codex` owns app-server and what the host replayed. The harness host role (`patterm-host harness`, `crates/patterm-host/src/harness/`) runs it with the others: one process per build generation, a session per driver and projection, a panic failing only its session. The identity file sits in the session directory. Windows stop ends only app-server, not its tree (after cutover). |
| `HostEnvironment.ts` | 13 | Loads host environment from a private file, then deletes it | M4 | patterm-host | done | `patterm-host` `main.rs::load_environment`: reads `PATTERM_HOST_ENV_FILE`, removes the file, then replaces the environment. |
| `IntegratedHostSupervisor.ts` | 258 | Node supervisor for Integrated host sessions, generation draining | M4 | patterm-host | done | Replaced by M2 supervision of the harness role: transient units, build-ID generations, draining and reconnect; `patterm-server::harness::Harnesses` is the client. |
| `NodeHistoryWorker.ts` | 23 | Forks a Node child process for history import | dropped | — | todo | Node child-process worker; PLAN: workers become threads. |
| `SupervisedHostClient.ts` | 253 | Server-side client to host sockets: wait, subscribe, reconnect, stop | M4 | patterm-server | done | `harness::Harnesses` (`harness/mod.rs`, `harness/stream.rs`): finds or starts the current host generation through the supervisor, start, subscribe and unsubscribe, snapshot, older pages, commands, stop, drain, reconnect after a restart, and the OpenCode restart. |

## `app/Services/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `AcpProviderService.ts` | 338 | Antigravity (agy acp) adapter over supervised host socket | M4 | patterm-harness | done | Host adapter `harness/acp.rs` (prompt content, controls, forms, task output); launch assembly in `agents::launch` (`AgyLaunch` with saved settings); the session service in `agents`. Live-checked: prompt, interrupt, restart with resume, spawn_agent with report_to_parent, permission. |
| `AcpSessionSettings.ts` | 36 | Per-session saved Antigravity controls (model, reasoning, mode) | M4 | patterm-harness | done | `patterm-harness::acp::settings`; reads and writes today's files under harness/acp/settings/. |
| `Activity.ts` | 20 | Agent activity states and awaiting-user helpers | M4 | patterm-server + patterm-protocol | done | `patterm_protocol::processes::Activity`; the host's `DeliveryStatus` maps to it in `agents::activity`, with `permission` while a code-mode approval waits; awaiting-user checks in `notifications::activity` and `mcp::listing`. |
| `AgentContextService.ts` | 151 | Launch instructions for project agents (tool, figure, browser lines) | M4 | patterm-server | done | `agents::context::project` (tool, browser, figure and process-name lines, worded as TS; the figure line only while figures are on), and `launch::with_memory` appends as much of the shared-memory snapshot as fits 7900 bytes of JSON, as TS's `withMemory`. |
| `AgentContextService.ts` |  | Assistant and bot context: focus, Discord, digests, memory snapshot | M7 | patterm-core | partial | `agents::context::{assistant, bot}` with the memory snapshot within the context limit; cold launches and hibernation wakes route through `Bots::context`. Focus and Discord lines are off until A2 and B. |
| `AgentInputService.ts` | 35 | Route input to an Integrated agent prompt or a PTY | M3 | patterm-core | done | `agent_messages::type_into`: agents by kind or session take an Integrated prompt through `Agents::input` (with preserve_attention), other processes terminal input through `processes::send_input`; a stopped process is refused. `AgentMessages::live` delivers notices and close requests with it. |
| `AntigravityQuotaService.ts` | 133 | Polls agy /usage quota report into usage limits | M7 | patterm-harness | todo | Waits on M4: it reads the Antigravity executable from harness discovery and polls while an `agy` session runs. `Usage::record_limits` is ready. |
| `AntigravityTaskOutput.ts` | 513 | Reads Antigravity task, workflow log and swarm output | M4 | patterm-harness | done | `acp::projection::task_output` reads task, workflow log and swarm output into `patterm_protocol::conversation::TaskOutput`. |
| `AssistantMemoryService.ts` | 315 | Shared memory notes: snapshot, read, search, write, supersede | M5 | patterm-core | done | `memory/mod.rs` (`snapshot`, `read`, `pushed`, `search`, `write`), in patterm-server. The memory switch and budget come from `bots.v1`, else the legacy `assistant.settings.v1`; Rust reads that without migrating it into `bots.v1` as TS's `bots()` does. A fresh Rust database starts at memory revision 0; TS's migration 000061 seeds 1. Imported databases carry theirs. |
| `AssistantProject.ts` | 3 | Assistant project ID constant | M7 | patterm-core | todo | Also imported by M5 memory and notifications |
| `AssistantVoiceBrief.ts` | 70 | Builds voice-call brief from conversation and agents | M7 | patterm-core | todo | PLAN M7: Codex realtime voice |
| `AssistantVoiceProfile.ts` | 99 | Bot voice profile settings to realtime options | M7 | patterm-core | todo | PLAN M7: Codex realtime voice |
| `AutoSummaryHistory.ts` | 185 | Auto-summary state and batches read from history prose index | M7 | patterm-history | todo | Reads history.db summary_prose_sources (M6 data); state in app.db |
| `AutoSummaryRunner.ts` | 316 | Runs stateless summary calls via Claude, Codex or OpenCode | M7 | patterm-harness | done | `auto_summary::SummaryRunner` takes the discovered executable and validated settings from the caller. It preserves the CLI isolation, bounded probes, cancellation and result parsing on Linux. OpenCode uses the existing daemon transport for `POST /api/generate`. The TypeScript CLI fallback is dropped because `--data` exposes the prompt and recap input in the process list. If the route is unavailable, the runner requests a running or updated service. Slice 3 wires callers. Usage accounting, including tokens reported before failure or cancellation, stays with the later usage seam. |
| `AutoSummaryService.ts` | 351 | Schedules titles and recaps from terminal activity | M7 | patterm-server | todo | PLAN M7: auto summaries. Its PTY path is dropped, not ported: enrolment comes only from `userInput()`, whose three callers are `integrated_send`, `integrated_goal` and `integrated_queue_update`, all Integrated-agent tools, and the client's `auto_summary_control` always names a session. Writing `sessions.auto_title` is ported; copying titles into history goes through the `auto_summaries::titles_changed` seam until the history title sync (M6) lands. |
| `AutoSummarySettings.ts` | 66 | Auto-summary settings, models, prompts and result schema | M7 | patterm-protocol, patterm-harness | done | `patterm_protocol::auto_summaries::AutoSummarySettings` (`auto_summaries.v1`, same defaults and checks). Saves merge the fields given through `settings::modify_within`, in one writer transaction with the availability check and the title clear, where TS replaced the whole value. The panel sends only the fields it changed to the Rust route, and the whole value to the Electron IPC and paired hosts, which may replace it. The runner in `patterm_harness::auto_summary` carries both prompts and validates the strict result and memory shapes, using the TypeScript UTF-16 length limits. |
| `AutoSummaryUsageService.ts` | 57 | Records token usage of summary calls | M7 | patterm-db | todo | Feeds M7 usage. Seam: `auto_summaries::record_usage` records nothing until usage, which owns `auto_summary_usage`, wires it. |
| `BotInbox.ts` | 284 | Focus-mode inbox holding bot deliveries across restarts | M7 | patterm-core | partial | `bots::inbox` with migration 000600: per-bot Focus setting read/write, explicitly scoped rows, scoped dedupe, opaque claim identity, claim/confirm/release/recover, dispatch-started marker, and guarded dispatch admission. On OpenCode the internal Focus dispatch uses the distinct `Command::FocusPrompt` op (older hosts fail to decode it rather than ignoring a field); the host maps it to OpenCode’s relayed prompt path, which is neither tracked nor reconciled, so no rendered Focus body enters `opencode_pending_prompts` or resume. Ordinary prompts keep their existing tracking and reconciliation. `begin_dispatch` re-reads bot enablement, stored Focus, the exact current live target (the same current-session selection Bots uses, with `hostKind: harness` and no `hibernatedAt`) and current project purview in the writer, drops revoked rows before a single fence, and returns only the still-scoped undelivered payload bound to that session; a settled/uncertain/already-started digest, wrong process, older session, still-hibernated session or unacknowledged route is never dispatchable. `set_focus_as` is the gated owner/self-bot control seam: capability and flag share one APP writer, and turning off works after a capability change. Purview-filtered count/page SQL runs in one read transaction, filters before offset, and skips the page at limit zero. A pre-dispatch claim is released; a started claim becomes terminal uncertain; an explicit uncertain or delivered digest is never reclaimed. The internal `Agents::focus_dispatch` seam checks both the tracked and persisted current route before waking or pushing memory, keeps ordinary held prompts first, rechecks the fence immediately before rendering one bounded non-user digest fresh (never stored), sends one host prompt with the digest UUID as its native ID (`Command::FocusPrompt` on OpenCode, `Command::Prompt` elsewhere), and settles accepted/uncertain/busy/refusal without replay. The internal `bots::inbox::hold_direct` action validates the authenticated caller session/process/project, the enabled assistant’s current route and purview, and Focus/backlog in the same writer, then commits the scoped row plus a non-counted `message.held` mark (target process/session in its metadata, no body) and schedules only the post-commit state notice. It takes no report timers: ReportAny/All activation and source-scoped callback ownership remain a separate gate. No public producer calls direct hold, and public tools, report callbacks, automated flush and `relay_state.allowed` remain off. |
| `BotRelay.ts` | 696 | Bot notification digests, agent messages and focus flush | M7 | patterm-server | todo |  |
| `BotRelay.ts` |  | Bot voice calls over Codex realtime | M7 | patterm-server | todo | PLAN M7: Codex realtime voice; shell carries mic audio over the WebSocket (Decisions) |
| `BotService.ts` | 542 | Bot session lifecycle: launch, resume, handoff, restart | M7 | patterm-server | done | `bots::Bots`: working dirs `<data>/assistant` and `<data>/bots/<id>`; ensure, restart and reconcile run serially per bot in detached tasks, behind a routines-style gate (ready after agents are reconciled and a harness scan; quit and shutdown drain it). Enabled bots' timers are held in memory from `timers.restore()` through adoption, with durable pauses preserved. Boot reconciles settings and adopts predecessors' helpers, unread replies and timers even when the replacement already survived on its host. A Codex `thread/resume` that returns its exact `-32600` "no rollout found" refusal for the requested thread starts fresh; every other start failure keeps the conversation. A failed restart keeps pending output watches held for the retry that adopts them; an explicit stop or close durably discards that owner's output watches, including user-paused ones, and a bot turned off discards its predecessors' output watches even after the native process exited by itself, while releasing its other holds. A stopped bot's restored timers stay held when Start is refused before admission, such as while harness discovery still runs. A hibernated zero-turn Codex bot retries its wake without resume when the host reports the typed unmaterialised refusal. The digest of the base instructions used is recorded on the session, with the older `bot.launch.v1:<bot>` read for legacy sessions. The restart handoff (`bots::handoff`) reads the conversation's tail from history once `Bots::set_history` is wired (M6 on integration). State changes reach clients as `assistant-event`. |
| `ChangeTopics.ts` | 14 | Data-change topic names for client event subscriptions | M1 | patterm-protocol | done | `patterm_protocol::changes::ChangeTopic`; dispatched as the `DataChanged` event. Delivery to clients comes with the WebSocket. |
| `ClaudeGoal.ts` | 116 | Reads Claude /goal status from the session transcript | M4 | patterm-harness | done | `patterm-harness::claude::projection::goal` reads `/goal` status from the session transcript; markers through `goals::GoalLog`. |
| `ClaudeQuietReplies.ts` | 33 | Claude NO_REPLY quiet replies to digests, recorded per message | M7 | patterm-harness | todo | Serves bot/routine digests; also read by M6 history visibility; harness/claude/quiet-replies/ in importer manifest |
| `ClaudeStreamService.ts` | 627 | Claude stream-json adapter over supervised host | M4 | patterm-harness | done | Host adapter `harness/claude.rs` (prompt content, controls, forms, memory, task output); launch assembly in `agents::launch` (MCP config file, identity file, memory hook for the assistant and bots); the session service in `agents`. Live-checked: prompt, interrupt, restart with resume, spawn_agent with report_to_parent, permission, question. |
| `ClaudeStreamService.ts` |  | memoryHookSettings: UserPromptSubmit memory push hook | M5 | patterm-harness | done | The host builds the hook: when `ClaudeLaunch.memory_hook` is set it writes `<session dir>/settings.json` (`patterm_harness::claude::{memory_hook_settings, write_memory_settings}`), merged into `launch.settings`, and passes it as `--settings`. The server sets `memory_hook` for assistant and bot launches. |
| `ClaudeTaskOutput.ts` | 502 | Reads Claude background task, workflow and subagent output | M4 | patterm-harness | done | `claude::projection::task_output`: task files, transcripts through `patterm-history` parsers, and live workflow state. |
| `CodexAppServerService.ts` | 2368 | Codex app-server adapter: launch, threads, prompts, controls | M4 | patterm-harness | done | Driver (identity in a 0600 `identity_file`, refused inline secrets, thread lifecycle, prompts, busy turns, delivery, requests, goals, slash commands, memory and staleness, paging, subagents, background terminals); projection in `codex::projection`, checked against TS goldens; host adapter `harness/codex.rs` (prompt text, settings, slash commands, plan approval, replies). Launch in `agents::launch` (`-c` overrides, identity, saved model, effort, tier, plan mode and answered plan through `SessionInfo.saved`). Live-checked: prompt, interrupt, restart with resume, spawn_agent with report_to_parent, question. Codex bot and assistant resumes refresh changed instructions with a hidden developer item before accepting prompts. The host reports the digest only after the update succeeds. The user's own MCP servers wait for the hub (M7; see McpDelivery). |
| `CodexAppServerService.ts` |  | CodexRpcClient: JSON-RPC client to app-server (unix socket or stdio) | M4 | patterm-harness | done | `codex/{rpc,threads}.rs`: per-thread turns and statuses, effective status with subagents, requests dropped at turn boundaries, usage and quota windows, goals. |
| `CodexAppServerService.ts` |  | Codex realtime voice start/stop/appendText and events | M7 | patterm-harness | todo | PLAN M7: Codex realtime voice. Add the calls to `codex::CodexDriver`, which owns the connection; `thread/realtime/*` notifications already pass through. |
| `CodexTranscript.ts` | 501 | Projects Codex items and deltas into conversation messages | M4 | patterm-harness | done | `patterm-harness::codex::projection`, checked against TS goldens. |
| `ConversationOutputService.ts` | 313 | get_conversation_output paging over live, native, archive and history | M4 | patterm-server | partial | `conversations::output`, the `get_conversation_output` tool: live snapshot then older native pages, cursors (`next_before`, expired and invalid), limit and byte budgets with 200-byte titles and 4000-byte reports, include filters, `latest_answer`, turn state, `pending_requests`, `last_report` (goldens for errors and an exited agent). Non-live agents read their linked imported history through `HistoryService` and one bounded `Reader::TailView` for the whole request, so identity, every page batch and the latest-answer scan share one version. It is scoped to the process project and an exact native ID (with a nonempty provider) or a positively proven canonical resume/session link (a cwd-derived session mapping is rejected), with 200-message history pages and importedAt/stale semantics. Left: `archived_messages` and `history_unavailable` need host fields that carry them (the archive fallback). |
| `ConversationText.ts` | 125 | Render conversation snapshots and history messages as text rows | M4 | patterm-core | done | `conversations::text`: snapshot rows (subagent rows left out), imported history rows (tool/reasoning/notice classification, tool names and summaries), bodies, `[user]`/`[assistant]`/`[tool]`/`[notice]` rendering, `snapshot_text`, UTF-8 heads. |
| `CrossHostService.ts` | 337 | Cross-host reads, remote process lists, peer messages, remote routines | M7 | patterm-server | partial | `cross_host`: addresses, agents.read, remote process lists, durable messages (one worker per peer, bounds, retry floor and 5xx give-up, guarded and generation-bound attempts, unpair settling in the revoking transaction, owned receive claims). Delivery uses M4's `type_into` (`cross_host::local_deliver`). `PeerRefused` and `PeerMessageBounced` raise the TS `hostRefused` and `deliveryFailed` notices (`notifications::peer_refused`, `peer_message_bounced`). `agents.routine` runs the routine tools through `Peers::provide_routine` (`mcp::tools::routines::serve_remote`). |
| `DatabaseBackupService.ts` | 294 | Pre-migration VACUUM INTO backups of app.db and history.db | M1 | patterm-db | partial | `backup.rs` for `app.db`, same manifest v2, marker and retry rules. `history.db`'s copy (`completeHistoryBackup`) arrives with history.db. |
| `DatabaseService.ts` | 79 | Open app.db with pragmas and run migrations | M1 | patterm-db | done | `database.rs`: same pragmas; one writer and read-only readers. |
| `DebugLogService.ts` | 70 | Size-capped JSON-lines debug.log writer | M1 | patterm-server | todo | PLAN silent on logging; debug.log is recreated not imported; probably tracing in Rust |
| `DiffService.ts` | 627 | Branch/uncommitted diff summaries and per-file contents via git | M3 | patterm-server | done | `diffs.rs`, checked against the TS service bundled with esbuild: both scopes, an unborn repository, CRLF, a rename, a symlink, binary files and refused paths. |
| `FigureTemplateService.ts` | 223 | Versioned html_render templates with JSON Schema validation | M5 | patterm-server | done | `figures/templates.rs` on `jsonschema` 0.64 (formats unchecked, drafts 7, 2019-09 and 2020-12 chosen by `$schema` as Ajv did). Messages are reworded into Ajv's for the common keywords and capped at 8 plus "and N more"; unknown fields move ahead of errors inside the same object, as Ajv orders them. Left as differences: the order of messages across sibling keywords can differ from Ajv's, `dependencies`/`if`/`then` and meta-schema refusals are worded by `jsonschema`, and integers above 2^53 compare exactly where Ajv rounded. |
| `FigureVideoStore.ts` | 192 | Content-addressed figure video store with MIME sniffing | M5 | patterm-server | done | `figures/videos.rs`: TS's `<data>/figure-videos` layout, sniffing and limits; served over `/api/figure-video/{sha256}`. Copies that expired while the server was stopped are pruned at start, as in TS. |
| `FontFamilies.ts` | 47 | UI and terminal font presets and family resolution | M1 | resources/js + patterm-core | todo | Shared with client appearance settings; server uses it for figure fonts (M5) |
| `FuzzyPathMatch.ts` | 125 | Fuzzy path scoring for worktree file @ references | M3 | patterm-core | done | `agents::files::fuzzy`, in patterm-server beside its only caller. Compares a character at a time; the client gets UTF-16 indices. Search results matched TS on 17 queries over two real trees. |
| `GitService.ts` | 88 | git command runner with typed errors | M3 | patterm-server | done | `git.rs`. |
| `HarnessDiscoveryService.ts` | 87 | Discover installed harness CLIs and versions | M4 | patterm-harness | done | `harnesses::scan`: PATH lookup and a 4 s version probe per harness, in parallel, with the shell environment. Lives in patterm-server, not patterm-harness: it needs nothing from the drivers. |
| `HarnessLauncher.ts` | 467 | Launch, resume and wake Integrated agent sessions | M4 | patterm-server | partial | `agents::start` (preset selection, executable, directory, launch, tracking, first prompt with uploads, ending a failed start) backs spawn_agent, restarts, `/new` and `POST /api/agents`. The project launch fence is `projects::fence` (`processes::enter`), and `launch::refuse_attached` refuses a conversation another live agent holds. It runs inside registration's write transaction on the single writer connection, so two simultaneous resumes of one conversation can't both pass; TS used an in-memory set while OpenCode attached. Live-checked with Claude, Codex, agy and OpenCode: prompt, interrupt, restart with resume, spawn_agent with report_to_parent. Waking a hibernated agent is `launch::wake`: the same session, MCP identity and resume ID, with the session's saved settings. Launch and wake share the role-aware context builder. Left: remote-host launches (M7). |
| `HarnessModelCatalogService.ts` | 297 | Cached per-harness model catalogue refresh | M4 | patterm-harness | done | `harnesses::models::ModelCatalog`: coalesced refreshes, stale-only refresh at start-up after discovery, hourly refresh, failures keep the previous list. Claude `initialize`, `codex debug models`, `agy models`, `opencode api GET /api/model`. Live lists from running sessions and OpenCode's daemon come through `ModelSource`, which the session service sets. Debug-log events are `tracing` debug events. |
| `HarnessPresetService.ts` | 156 | CRUD for harness model presets | M4 | patterm-server | done | `harnesses::presets`: read (seeded when unset, none when unreadable, unknown harnesses dropped), replace, describe, create/update/remove serialised behind one lock; `GET`/`PUT /api/settings/harness-presets`. |
| `HarnessSignInService.ts` | 80 | Run harness sign-in checks, cache signed-in state | M4 | patterm-harness | done | `harnesses::sign_in::SignInChecks`, an application instance; signed-in answers reused for 5 minutes per executable, concurrent checks share one run. Onboarding (M5) calls it. |
| `HistoryDatabaseService.ts` | 113 | Open history.db read/write with pragmas and history migrations | M6 | patterm-history | done | `History::open`: WAL, NORMAL sync, 5 s busy timeout, writer pool of one, read-only readers. Also read by usage and quota attribution (M7) |
| `HostService.ts` | 236 | Host identity, peer list, pairing codes, peer protocol v2 | M7 | patterm-server | done | `pairing::hosts`: identity, codes, grants, `paired_hosts.credential` sealed with AAD `paired_hosts/<host_id>/credential`. |
| `HtmlFigure.ts` | 502 | html_render inputs, theme guides, figure fonts, stored figure parsing | M5 | patterm-server | done | `figures/mod.rs`: inputs, local path rules, stored figures, JSON.stringify-compatible hashing (`js_json`), so a page hashes as in TS. Types in `patterm_protocol::figures`. The client still imports the module's page helpers. `figures/page.rs` builds a page as the reply column draws it, with the theme, the bootstrap (`figures/bootstrap.js`) and the user's typefaces, for html_preview; `mcp/tools/figures.rs` checks html_preview's input. Launches add the figure instruction only while figures are on (`agents::launch`, through `figures::enabled`). A page's `patterm.answer` reaches the agent as an ordinary prompt: the conversation's figure channel sends through `patterm:agent:send`, the composer's path and control check. |
| `HtmlFigure.ts` |  | figure-frame HTML, sandbox and CSP | M1 | patterm-server | done | Served at `/figure-frame` by `http/frontend.rs`; HTML byte-identical. |
| `IdleCompactionService.ts` | 376 | Compact idle Integrated conversations after per-harness delays | M4 | patterm-server | done | `agents/compaction.rs`: same delays, `LATE_MS` and restart slop, state on the process row. Signals come from `agents/prompts.rs` (prompt admitted, turn commands, compaction), `agents/socket.rs` (model configure) and `Change::Reconnecting`; TypeScript's `connection_error` error event has no Rust id and isn't a signal. A restored deadline's "last activity" is the latest `createdAt`/`completedAt` in the agent's live snapshot. The adapter-capability TTLs (`compaction.defaultCacheTtlMs`) aren't in Rust's capabilities, so the fixed per-harness delays apply. Bots compact whenever idle: there's no voice relay to defer to until M7. |
| `IntegratedAgentService.ts` | 2033 | Integrated session orchestration: prompt ledger, hibernation, permissions, questions, reconcile | M4 | patterm-server | partial | `agents` (`mod.rs`: following sessions, activity, asking, tasks and goal, commands; `prompts.rs`: the prompt ledger, held prompts, delivery checks, titles, memory push, and same-native-thread held-prompt adoption after the host acknowledges the live session; `requests.rs`; `restart.rs`; `new_session.rs`; `compaction.rs`). Live-checked with Claude, Codex, agy and OpenCode: prompt, interrupt, restart with resume, spawn_agent with report_to_parent. Also live: permission (Claude, agy), question (Claude, Codex; OpenCode as a form), idle compaction firing, and recovery after a server SIGKILL mid-turn. Hibernation is `agents::hibernation`, at TS parity: the sweep (`PATTERM_IDLE_HIBERNATE_MS`, 90 minutes by default, 0 off; TS's SQL filter, open conversations, held or in-flight prompts, idle compaction, pending timers owned, `Agents::keep_awake` holds for bots' voice, and Claude's saved transcript), the persisted `hibernatedAt`, `reconcile` keeping hibernated agents, Quit clearing them, and `Agents::stop` waiting for a hibernate or wake in flight. Prompts, turn commands and commands wake it, except Interrupt and the Title, Delivery and TaskOutput reads, and the pane opening its conversation (the socket subscribe with `snapshot`) does too, as TS's controls read did; a failed wake leaves it hibernated and the caller gets why. Reads (`get_conversation_output`, the HTTP conversation read that prefetch uses, peeks, compaction) don't wake it: they see the snapshot kept in memory when it hibernated, empty after a restart. Seam: that cached snapshot stands in for TS's archive fallback (`savedConversation`, `archived_messages`), which replaces it once imported history lands (M6). Live-checked with Claude and Codex: hibernate, cached output without waking, wake by prompt and by opening the conversation under the same session and identity, restart keeping it hibernated, a failed wake back to the caller, stop, restart, project removal and Quit. Left: the archive fallback, and the routine notification digest (M7). |
| `IntegratedAsking.ts` | 37 | Summarise pending question or permission as asking text | M4 | patterm-server | done | `agents::asking` sets the process's `asking` text. The Vue client still imports the TS module (`permissionAsk`). |
| `IntegratedConversation.ts` | 156 | Integrated conversation, usage, task output and event types | M4 | patterm-protocol | done | `patterm_protocol::conversation` (`Snapshot`, `OlderPage`, `Event`, `TaskOutput`), generated into `resources/js/api/generated/conversation.ts`. |
| `IntegratedDelivery.ts` | 29 | Uncertain-delivery and turn-busy error types | M4 | patterm-protocol + patterm-server | done | `harness_host::PromptOutcome` (`Accepted`, `Uncertain`, `Busy`) and `agents::prompts::Failed`; uncertain sends are recorded in the ledger as `uncertain`. |
| `IntegratedGoal.ts` | 196 | Goal normalisation, transitions and goal marker log | M4 | patterm-harness | done | `patterm_protocol::conversation::{Goal, GoalStatus}`; transitions and markers in `patterm-harness::goals::GoalLog`, placed among rows by each projection; Codex's `/goal` parsing in the host adapter. |
| `IntegratedHostLauncher.ts` | 633 | Launch/stop Integrated hosts via Node supervisor or systemd units | M4 | patterm-server | done | Redesign: one Rust patterm-host harness role versioned by build ID, launched through M2 supervision by `harness::Harnesses`, which also drains and retires older generations. Each harness's launch spec is assembled in `agents::launch::assemble`. |
| `IntegratedInput.ts` | 80 | Prompt input, references, attachments and resolver types | M4 | patterm-protocol | done | `harness_host::Prompt` and `PromptReference` (resolved), `patterm_protocol::agents::AgentAttachment` and the send request's references; resolving is `agents::files::resolve`. |
| `McpCodeModeService.ts` | 593 | help and execute code mode over Patterm and external namespaces | M3 | patterm-mcp | done | `mcp::code_mode`: help (direct and code-mode shapes) and execute on psychoscript 0.2.0, with a lazy `patterm` namespace and one per code-mode server (`namespace_identifier`, TS's reserved names), suggestions, 128,000-byte budget, raw JSON values, pausable `Deadline`, `mcp_images`, and `execute`'s namespace list refreshed on change. Help searches servers in parallel with a 10 s bound. Diagnostics carry psychoscript 0.2.0's `Error: ` prefix and `at <program>:L:C` frame (M0.1); kinds and suggestions match. Figures from `html_render` arrive with M5's figures. |
| `McpElicitation.ts` | 218 | Converts MCP elicitation requests into conversation forms and answers | M4 | patterm-harness | done | `patterm-harness::elicitation`, used by the Claude, agy and Codex adapters. |
| `McpHttpProxyService.ts` | 123 | Local HTTP proxy serving external MCP server headers to harnesses | M7 | patterm-server | done | `mcp::external::proxy`: same `mcp-proxy.json` shape (0600, written atomically), Host pin, Origin refusal, HMAC route, POST/GET/DELETE relay; `Upstream` is `service::Helpers` over the shared `Tokens`. Live-checked: signed requests reach the server with its headers and without the signing header; unsigned get 401. Untested: a client disconnect before upstream headers. |
| `McpHubService.ts` | 376 | Pooled clients for external MCP servers: list and call tools | M7 | patterm-mcp | done | `patterm_mcp_client::Hub` on rmcp 3.12.1: one connection per server, shared initialise and listing, 1,000-tool cap, idle stdio reaping, `tools/list_changed` invalidation, 401 refresh and one retry, no re-initialise or POST replay, 16 MiB cap. Mock tests in `crates/patterm-mcp-client/tests/hub.rs`. Not exercised by tests: idle reaping, list_changed, cancellation, the page cap and the 20 s deadline. |
| `McpOAuthService.ts` | 559 | External MCP OAuth sign-in (PKCE, DCR, CIMD, loopback callback) | M7 | patterm-mcp | done | `patterm_mcp_client::{OAuth, Tokens}` over reqwest, porting TS SDK 2.0.0 discovery, DCR, CIMD, PKCE (S256), exchange and refresh rather than rmcp's `AuthorizationManager` (see PLAN M7 notes). `SqliteCredentials` reads and writes today's rows unchanged; one refresh coordinator with the stale-bearer check; `/oauth/mcp/callback` served outside `/api`. Vault sealing stays with the vault (M7 secrets). Real-provider checks with disposable accounts are pending. |
| `McpPermissionGate.ts` | 226 | Code-mode tool policy: saved/default allow, ask, deny | M3 | patterm-mcp | partial | `mcp::permissions` (Patterm) and `code_mode::run_external` (external): saved policy, else the default (Patterm: destructive asks; external: allow only read-only and not destructive). Deny and ask refuse with the TypeScript messages. Left: approval prompts for ask (M4 part 2). |
| `McpPermissionGate.ts` |  | Interactive ask prompts as conversation permission cards | M4 | patterm-server | done | `mcp::permissions::Approvals`: code-mode calls waiting for approval show as permissions in the caller's conversation (activity `permission`) and are answered through `patterm:agent:permission`. |
| `McpServerImportService.ts` | 203 | Imports MCP server configs found in harness settings | M7 | patterm-mcp | done | `mcp::external::import`: Claude, Codex (toml 0.8), OpenCode (JSONC) and agy configs; reads only. |
| `McpServerRegistry.ts` | 238 | External MCP server records CRUD and per-harness launch lists | M7 | patterm-mcp + patterm-db | done | `mcp::external::servers` on strict tables in TS's final shape (migration `2026_12_07_000001`): CRUD with TS's validation, `for_launch`, `for_code_mode`, policies. Every enabled server reaches every harness; `harnesses` is kept for the importer. Vault sealing stays with the vault. |
| `McpServerRegistry.ts` |  | mcp_tool_permissions rules storage | M3 | patterm-db | done | `servers::{tool_policies, set_tool_policy, policy_counts}`. |
| `MemoryPushService.ts` | 80 | Pushes shared-memory changes into assistant/bot contexts before prompts | M5 | patterm-core | done | `memory::push::MemoryPush::deliver(process_id, send)`, a container instance, and `push::supported(harness)`. Wired in M4: `Agents::native_send` delivers to the assistant and bots before each prompt as `Command::Memory {changes, snapshot, full}` (Claude's hook file, Codex's injected item, OpenCode's memory entry; agy ignores it), and Claude launches set `memory_hook` for those roles. Differences from TS: the snapshot is rendered with every update rather than lazily, since the host keeps it to leave again after a compaction (Claude) or inject when stale (Codex); what was delivered is forgotten whenever a session starts in the process (launch, resume, restart, reconnect) or ends, so the next update is whole (`full`), where TS keyed it by conversation. |
| `MemoryReviewService.ts` | 138 | Tracks agent activity and checkpoints for memory review prompts | M5 | patterm-core | done | `memory::review::MemoryReview` over `patterm_history::Reader::new_prose`. Reports history as unavailable until the server opens `history.db` and calls `set_history`. Earlier runs of the same routine are excluded once `routine_runs` exists (M7). |
| `Minisign.ts` | 35 | Verifies minisign signatures of update downloads | M7 | patterm-server | done | `minisign-verify` in `updates::parse_manifest`, prehashed and legacy signatures; checked against the TS fixtures in `updates_check_signed_releases_and_plan_the_installer`. |
| `ModelPriceService.ts` | 96 | Fetches and caches LiteLLM model price catalogue | M7 | patterm-server | todo |  |
| `ModelPrices.ts` | 117 | Model price table lookup and API cost calculation | M7 | patterm-core | todo |  |
| `NotificationDelivery.ts` | 52 | Presence-aware delayed desktop and Web Push delivery | M5 | patterm-server | todo |  |
| `NotificationService.ts` | 557 | Notification records: raise, dedupe, list, read, resolve, unread | M4 | patterm-core + patterm-db | partial | `notifications/`: `notifications` table (push subscriptions come with Web Push, M5), raise with dedupe, rate limit, parent routing, orphaned children, settings levels and Markdown-to-text (pulldown-cmark for markdown-it), get, list with cursors, unread, read, resolve, resolve_handled, reported, waiting, prune at start-up; `notifications-changed` events. Left with M5: held (project snooze), `snoozed` counts, releaseHeld, markSubagentsRead; with bots (M7): transferUnreadReplies, quiet; turnActivity, noteTurnBoundary, resumeTurns and the prompt-dispatch failure resolve are in `notifications::activity`. |
| `NotificationService.ts` |  | Snooze holds, turn-activity quieting, pruning | M5 | patterm-server | done | Snooze holds: `raise` holds a snoozed project's non-system notices (in-app, `held = 1`), `release_held`, and `unread`'s `snoozed`. Triage quieting: a quiet `turn_finished` takes low urgency and in-app delivery. Pruning runs at start-up (`notifications::prune`). |
| `NotificationSettings.ts` | 43 | Notification delivery levels and urgency settings schema | M5 | patterm-core | done | `patterm_protocol::notifications::NotificationSettings` and the typed settings route validate and save `notifications.v1`. Muting subagents marks their outstanding notices read in the same transaction. |
| `NotificationTriage.ts` | 213 | Turn digests and quiet-probability triage of turn notices | M5 | patterm-server | done | `notifications::triage`: the per-process turn digest (starting row, last assistant message, last three tool names, subagent rows excluded, lost streams announced as before) fed from typed `Change::Replace`/`Reconnecting`/`Error`; the trained logistic model over word and word-pair TF-IDF, tool TF-IDF and turn signals; and `decide` gated by `quietRoutineTurns`. A host resync marks the turn lost until a new user row starts the next one; every insertion obeys the 200-turn bound; an ended session drops its state. `notifications::activity` raises a quiet `turn_finished` when the probability reaches 0.75, and reads pending non-delay timers owned by the agent as `patterm_wait`. Bot reply and silent-turn shaping stay with M7. |
| `NotificationTriageWeights.ts` | 28 | Trained word weights for notification triage model | M5 | patterm-server | done | `notifications/triage_weights.json`, copied from the reference table (3,000 words, 44 tools, the nine metadata weights and the intercept) and parsed once into a static model. |
| `OpenCodeServerService.ts` | 3100 | OpenCode adapter: server, sessions, prompts, permissions, transcript, models | M4 | patterm-harness | partial | Driver and shared daemon client in `patterm-harness::opencode`; projection in `opencode::projection`, checked against TS goldens. The host adapter (`harness/opencode/`) runs every session on one daemon client per generation and ports prompts, controls, commands, replies and tracked prompts. A Focus digest arrives as the distinct `Command::FocusPrompt`, mapped to the driver’s relayed prompt: accepted and ambiguous sends are never tracked or reconciled, so no scoped body is mirrored into `SessionInfo.saved.tracked`; ordinary prompts keep the existing tracking path. Older hosts fail the whole command on the unknown op. Server half: `agents::opencode` saves the tracked prompts the host reports in `SessionInfo.saved.tracked` (through `launch::save_settings`, which keeps them out of `runtime_state.saved`) into `opencode_pending_prompts` by native session (the list replaces the saved one, newest 50 kept), and `agents::launch` passes them back as `OpenCodeLaunch::tracked` on resume; `restart_service` restarts the shared server. Live-checked: prompt, interrupt, restart with resume, spawn_agent with report_to_parent, a question as a form, and a service restart on a private daemon. Left: view strings, Windows paths. |
| `OpenCodeServiceErrors.ts` | 8 | OpenCode version-mismatch error constant and matcher | M4 | patterm-harness + resources/js | done | Wording is `OpenCodeError::VersionMismatch`; the Vue client imports the TS matcher. Live-checked: a service restart on a private daemon. |
| `ParentRequestService.ts` | 470 | Routes subagent permission/question requests to parent agents | M4 | patterm-server | done | `agents::requests::ParentRequests`: offers each native request to the nearest running parent as a review prompt (90 s, then up the chain, then the user), one-time read approvals only, `parent_request_reply`, `pending_summary` for get_conversation_output. |
| `PeerLinkService.ts` | 444 | Paired-host peer WebSocket link: requests, events, binary frames | M7 | patterm-server | partial | `pairing::Peers`: hello binding, revocation fence, generation-fenced writes and events, dial backoff, 4000–4003, ingress bounds charged at receipt, egress bounds, deadlines. Part B: binary `PT 0x01` terminal frames, charged at receipt and counted against egress; per-process ordered lanes for `client.socket`; a peer socket client that falls behind closes the link so it resyncs. |
| `PersonalProject.ts` | 23 | Ensures the Personal project and its data-directory path | M1 | patterm-core | partial | `projects::ensure_personal_project` at startup; listed when turned on or alone. Left (M2): also listed while a process runs there. |
| `PresenceService.ts` | 51 | Tracks client visibility/focus for presence-based delivery | M5 | patterm-server | done | `push::presence` uses each socket's connected, focused and visible state and expires stale reports at 90 seconds. Route is accepted for client compatibility. |
| `ProcessIdentity.ts` | 58 | Resolves process/session IDs to PTY process IDs | M2 | patterm-core | partial | Terminal requests name the PTY ID; process actions accept a process or PTY ID (`processes::find`). Session IDs resolve in M4. |
| `ProcessLauncher.ts` | 296 | Creates, updates and relaunches command/terminal processes | M2 | patterm-core | done | Used by spawn_process (M3) and runtime reconciliation. `processes::{create, update, restart}`: launches hold the project's `LaunchFence`, replace terminals on restart and append `process.updated`, `process.updated_restarted` and `process.relaunched`. Worktree shells come with worktrees (M3). |
| `ProjectContextService.ts` | 393 | Todos, scratchpads, references, decisions with scoping and leases | M5 | patterm-core + patterm-db | done | `context::{todos, scratchpads, references, decisions}`, migrations `2026_12_06_000001`–`000004` and the `revision_triggers!` macro. Two differences: URL validation uses the `url` crate's WHATWG parser, and the evidence check scans ASCII words for a commit hash instead of using JS lookahead. |
| `ProjectContextService.ts` |  | Session worktree links and session_context aggregate | M3 | patterm-core | done | `session_worktrees.rs`: links, the 10-link limit, the own worktree, `ContextActor::of` and the diff default. |
| `ProjectDirectories.ts` | 77 | Finds the registered project worktree containing a directory | M4 | patterm-server | partial | `worktree_for_directory`, `project_worktree_at` and `within_project` are private to `agents::restart` (symlinks resolved, deepest root wins; `within_project` resolves the project and every worktree, so a link can't lead outside). Left: the non-live variant the history linker uses (M6). |
| `ProjectLaunchFence.ts` | 37 | Blocks launches while a project is being removed | M1 | patterm-core | done | `projects::LaunchFence`; project removal waits before enumerating hosts. Command create, update with restart and relaunch hold an `Entry` through registration or cleanup. Integrated starts and wakes hold it through tracking. |
| `ProjectLinkService.ts` | 85 | Links local projects to paired hosts' projects by git remote | M7 | patterm-core + patterm-db | done | `pairing::projects`. |
| `PromptReferences.ts` | 41 | Matches and replaces @path file reference tokens in prompts | M4 | patterm-harness + resources/js | done | Rust side in `patterm-host` `harness/common.rs` for the Claude, agy and Codex adapters, and OpenCode's adapter sends references as files. The Vue composer imports the TS module. |
| `PushService.ts` | 170 | Web Push subscriptions and VAPID delivery | M5 | patterm-server | partial | `push` keeps `push-vapid.json`, seals each subscription's auth, and encrypts the payload. Live delivery to a subscribed device and the import transform still need verification. |
| `QuotaAttribution.ts` | 455 | Attributes quota-window usage to conversations from history | M7 | patterm-history | done | `usage/attribution.rs`, reading history through `patterm-history::usage`. The routine name is used only once a `routine_runs` table exists (M7 routines). |
| `RemoteClientService.ts` | 1464 | Paired-host client: relays workbench, terminals, conversations, notifications across peers | M7 | patterm-server | partial | `relay/`: default-deny allowlist naming each TS origin (`allowlist.rs`); ID qualification by TS ID_KEYS/RECORD_ID rules with no onward routing (`ids.rs`); `client.api`/`client.socket`/`client.tool`/`client.upload` both ways with PEER-V3 status mapping; control on both hosts, fenced on the answering generation; merged workbench (`workbench.read` current/patches/snapshot, `workbench.changed`, `bots.read`); terminal resync (snapshot on subscribe, reconnect, gap, drop or epoch change, one refresh at a time, `resize_seq` watermark). Left (503 seams): `client.conversation`/`conversation.event`, remote Integrated control, `notifications.list/read/resolve` (paired notification settings and their test notice are typed routes); transcript and figure images relay by qualified hash (`/api/transcript-images/{sha256}`, TS `integrated_image`); figure videos stay local-only, as TS's figureVideo fetched only from its own host. |
| `RenderedFigureStore.ts` | 43 | Content-addressed store of rendered html_render figure data | M5 | patterm-server | done | `figures::Figures::{save,stored}` over `rendered_figures`. |
| `RoutineSchedule.ts` | 121 | Routine schedule maths: next run, time zones, prompt templating | M7 | patterm-server | done | `routines::schedule`, a line-for-line port (gap/overlap resolution, `Intl`-style zones and offsets, zod's `datetime({offset:true})` check). Deviation from PLAN: time zones use jiff's bundled tzdb (`laravel::time`), not chrono-tz, so no new dependency. Checked against TS on 8,624 next-run cases across DST changes in 14 zones, 2,800 local formats, 280 prompts and 19 `run_at` strings, with no differences. |
| `RoutineService.ts` | 774 | Routines: schedule, launch runs, reports, delivery, catch-up | M7 | patterm-server | partial | `routines::Routines`: CRUD and validation, the schedule loop with TS's catch-up and skip rules, prior-run handoff, reports (`report_to_parent` asks it first), delivery and the sweep of finished runs. Runs launch through M4's `agents::start` with no actor or parent; presets resolve through `harness::presets`; idle reported agents stop through `Agents::stop`. Unlike TS's synchronous calls, admission is one writer transaction that re-reads the routine (a due run only as the schedule read it; Run now only within the caller's scope); the agent starts in a task that holds the routine's firing place, so a caller that disconnects can't strand a run; edits and deletes apply only to the routine as read and checked for scope; the sweep settles runs whose agent never started and acts only on runs as they still are. Admitting and starting a run hold a gate open. It is open only while discovery is ready and neither Quit nor shutdown has closed it; each sets its own flag synchronously before waiting for launches under way, and a failed Quit clears only its own, so no run is used up by a launch that can't succeed. Run now refuses while it is closed and runs entirely in a service task. An edit returns the routine as it wrote it; a report whose run was deleted or ended is refused rather than acknowledged. The owner's typed API is `/api/routines` and `/api/routine-runs` (`http::routines`). Seam: `routines::launch::hand_to_bot` until bots are ported; a report a bot can't take becomes a notification, as TS did when a bot was down. |
| `RuntimeReconciler.ts` | 207 | Reacts to PTY exits: auto-restart or mark exited, announce changes | M2 | patterm-server | done | `processes::ExitHandler`: auto-restart within 5 exits in 10 s, then `process.relaunch_giveup`; activity changes patch the workbench. |
| `SearchService.ts` | 582 | App-record keyword FTS index and search, merged with history results | M5 | patterm-db + patterm-server | partial | `search.rs`: `app_artifacts_fts` and `app_artifacts_fts_rows` (`2026_12_06_000031`), same tokenizer, bm25 order, snippets and targets as TS. Timeline appends index their event; startup rebuilds when `search.app_artifacts_fts.version` is unset; `index_session` is there for session writes (M4). Sessions index harness, role, cwd and last_title; `resume_id`, `resume_status` and `last_summary` join with M4 part 2's migration (`2026_12_05_900001`). `history_results` merges history.db's keyword matches (conversation, conversation_message) through `Reader::search_artifacts`, falling back to app rows when history is closed or fails. The legacy app.db conversation indexing is dropped, as history.db holds conversations. |
| `SearchService.ts` |  | Indexing legacy app.db conversation/conversation_message rows | dropped | — | todo | PLAN importer manifest: empty legacy conversation* tables in app.db are dropped |
| `SessionContextService.ts` | 75 | Session inheritance on resume; todo lease release/reconcile | M5 | patterm-core | done | `context::todos::{reconcile_leases, release_process_leases}`. The reconcile runs at start-up after processes; close releases its family's leases. Stopping an agent (`processes::stop`, both the agent and PTY paths) releases its leases too. `inherit()` runs inside launch registration (`agents::launch::inherit`) for every resumed session: references, scratchpads, worktree links (the predecessor's own worktree first, within the limit), the generated title, and open todo assignments with `todo.assignment_transferred`, and the conversation's secrets (`session_secrets`; a name the new session already holds keeps its own). The process's last recap (`auto_summary*`, `auto_status`) carries over in `agents::launch::predecessor`, beside the title, when the new process has none. |
| `SettingsService.ts` | 502 | Settings store facade: appearance, sidebar, workspace layout, changed-settings list | M1 | patterm-core + patterm-db | partial | Appearance, workspace layout and sidebar done (`settings.rs`). Other settings move with their milestones. |
| `SettingsService.ts` |  | Harness presets, model catalogue, idle compaction settings | M4 | patterm-server | done | Harness presets (`harnesses::presets`, `GET`/`PUT /api/settings/harness-presets`), model catalogue (`harnesses::models`), idle compaction settings (`settings_idle_compaction_get`/`update`). |
| `SettingsService.ts` |  | Notification, onboarding, figures-enabled, status label, tab layout settings | M5 | patterm-core | partial | Status labels done (`status_labels.rs`, `status_labels.v1`). Figures switch done (`figures::{enabled,set_enabled}`, `agents.figures.v1`). Onboarding done (`onboarding.rs`, `onboarding.v1`). |
| `SettingsService.ts` |  | Semantic search settings | M6 | patterm-core | todo |  |
| `SettingsService.ts` |  | Auto summary, usage plan, model prices, update, telemetry, bots settings | M7 | patterm-core | partial | Auto summary settings: `auto_summaries::{status, update}`. Usage plans, model prices and telemetry are `Setting`s; update settings and checks are ported; bot settings are separate. |
| `ShellEnvironmentService.ts` | 74 | Resolves user's login-shell environment (PATH) at startup | M1 | patterm-server | done | `shell_environment`: `$SHELL -ic 'env -0'` once (`resolved`), or again (`fresh`), over the server's environment. |
| `StatusLabelCommon.ts` | 16 | Status label colours and id generation, shared with client | M5 | patterm-core | done | Imported by resources/js; expose via patterm-protocol types. `StatusLabelColor` is generated into `statusLabels.ts`; the client's colour list is checked against it at compile time. ID generation is `status_labels::label_id`, server-only. |
| `StatusLabels.ts` | 75 | Status label schemas, defaults, lookup | M5 | patterm-core | done | Types in `patterm_protocol::status_labels`; rules, defaults and lookup in `status_labels.rs`. A stored list that breaks the rules reads as none, as in TS. |
| `TabLayouts.ts` | 51 | Tab layout/folder schemas and stored layouts | M5 | patterm-core | done | `patterm_protocol::tab_layouts` and `tab_layouts.rs`: same `ui.tab_layouts.v1` key, limits (UTF-16 lengths), strict fields and normalisation. Checked against `normalizeTabLayout` on the same input. An unreadable stored list reads as none, as in TS. |
| `TailscaleService.ts` | 81 | Queries/configures Tailscale serve for remote access | M7 | patterm-server | done | `remote::Tailscale`: status, ensure and remove Patterm's root route only, refusing while Funnel is on or when another handler owns the root. Tests use `Tailscale::with_runner`, so they never run the real CLI. |
| `TaskIdentityService.ts` | 21 | Project key generator kept for historical identifier migration | dropped | — | todo | Only used by old TS migration; PLAN: fresh Rust migration set, importer reads old DBs |
| `TaskRemovalArchiveService.ts` | 104 | Archives DBs and drops task columns for task-removal migration | dropped | — | todo | Only used by old TS migrations; PLAN: fresh Rust migration set, importer reads old DBs |
| `TerminalClientRequestService.ts` | 18 | Routes OSC 52 clipboard requests to the controlling client | M2 | patterm-server | done | `frames.rs` sends OSC 52 text as `terminal-client-request` to the controlling client only. |
| `TerminalHostService.ts` | 347 | Terminal host generations via systemd units, handshake, inventory | M2 | patterm-server | done | PLAN: one patterm-host binary, build-ID versioning. `hosts/mod.rs`: `patterm-host` generations as transient systemd user units named by data-directory scope and build ID; older generations drain until Quit; reconnects on restart. |
| `TerminalHostService.ts` |  | Windows detached host supervisor (named pipes, job objects) | after cutover | patterm-server | todo | PLAN Platforms defers Windows to after cutover; no milestone assigned |
| `TerminalService.ts` | 561 | Client to terminal host: spawn/input/resize, frame decoding/routing | M2 | patterm-server | done | Frame v3 format kept per PLAN. `terminals/`: spawn/request/stop/close over the host socket; damage v3 frames routed by the process ID in their header. |
| `TerminalSubscriptions.ts` | 42 | Tracks which clients subscribe to which terminals | M2 | patterm-server | done | `Sockets::{subscribed, subscribers, on_released}`. |
| `TimelineService.ts` | 45 | Appends timeline events (project/session/process activity) | M1 | patterm-core + patterm-db | done | First used by project create/rename; feeds app search (M5) `timeline::TimelineEvent::append`. Each append indexes its event for search in the same transaction. |
| `TimerService.ts` | 834 | Persisted timers: delay, idle, report, output watches, callbacks | M3 | patterm-server | partial | `timers.rs`: delay, idle, report and output timers, saved in `runtime_timers` in the TS shape, restored after reconciliation (overdue ones fire then), consumed before their callback is sent, cancelled by Quit and project removal; callback texts as TS. `take_report_callbacks` and `note_instruction` are ready for send_message and report_to_parent. Left: callbacks to Integrated agents, and `holdOwner`/`transferOwner` for replaced agents (M4); watching paired hosts' agents (M7). |
| `TranscriptImageStore.ts` | 134 | Content-addressed transcript image store with retention pruning | M4 | patterm-server | done | The store is `patterm_harness::projection::ImageStore` (hosts write). The server reads by hash (`transcript_images::read`, sniffed again): `GET /api/transcript-images/{sha256}` and the hidden `integrated_image` tool, from `<data>/transcript-images`. |
| `TranscriptProjection.ts` | 1986 | Conversation projection types and normalisers (messages, tools, permissions, forms) | M4 | patterm-protocol + patterm-harness | done | `patterm_protocol::conversation` types (generated for the client) and each harness's projection in `patterm-harness`; `conversations::text` renders the tool summary line agents read. The Vue client still imports the TS module's types and normalisers. |
| `UpdateInstaller.ts` | 199 | Plans and runs release installer scripts to apply updates | M7 | patterm-server | partial | Server mode is done: `updates::installer_plan` runs `install-release.sh` in a transient systemd unit and follows it with `systemctl show`, as TS did. Apply stays unavailable until M8: `install-release.sh` fetches the manifest again and, without the legacy Node verifier or minisign, trusts that unsigned copy and its digest, and gets only the version. The M8 installer must verify fail-closed under the shipped key and enforce the approved version and package digest; `updates::verify_local_release` takes an independently approved SHA-256, checks the canonical `patterm-<version>-<platform>-<arch>` basename, and returns the verified archive bytes for the installer to consume without reopening the source path. The local `patterm-server verify-release` opens one nofollow/nonblocking descriptor per small input, fstats that descriptor, reads at most the limit plus one, then validates the signed/approved inputs before opening the bounded regular-file archive and hashing it in chunks; the future installer must stream the same descriptor into a private 0600 stage while hashing. Wiring that into apply, the fetch path and the installer remains; admission is one locked transition, checks leave an install alone, and only the owning install clears its pending record. Desktop installers (detached helper, macOS and Windows) wait for the Rust desktop package (cutover); the PLAN's installer subcommands replace the scripts then. |
| `UpdateService.ts` | 366 | Release checks, minisign manifest verify, update status | M7 | patterm-server | done | `updates::Updates`: checks 30 s after start and every 6 h, stable and prerelease channels, signed manifests, one announcement per release, pending updates confirmed at start. The install is detected from `BUILD` and `scripts/minisign.pub` under `PATTERM_APP_ROOT`. A new release dispatches `UpdateAvailable`, and `notifications::listeners::update_available` raises the TS notice ("Patterm <version> is available", key `update:<version>`). |
| `UsageAlertService.ts` | 101 | Alerts on runaway quota usage by threads | M7 | patterm-server | done | `usage::alerts`: checks every ten minutes while `usage_plans.v1.runawayAlerts` is on. Weekly windows only: a thread using 5% in the last hour, or 5% over a run of six hours or more still active within 30 minutes, raises one system/attention notification per thread and window. The dedupe key includes the window start, any existing record (even resolved) suppresses, the project is used only while it exists, and the title/body match TS. |
| `UsagePlanSettings.ts` | 20 | Usage plan price settings schema | M7 | patterm-core | done | `patterm_protocol::usage::UsagePlanSettings`, validated as it deserialises (`usage_plans.v1`). |
| `UsagePlanValue.ts` | 54 | Computes plan value from quota windows and prices | M7 | patterm-core | todo |  |
| `UsageService.ts` | 484 | Token usage and quota window summaries from history and live sessions | M7 | patterm-server | done | `usage/mod.rs` and `usage/plans.rs`, with tables `2026_12_06_000301` (schemas as in TS, so the importer carries them). Live Integrated snapshots feed their quota windows to `record_limits` under the session's harness, on follow/resync and on full conversation reads; one bounded writer commits each window with its history point after it, and summaries warm 30 s after start. |
| `WorkbenchPatch.ts` | 157 | Diffs workbench snapshots into keyed patches | M2 | patterm-core | done | `workbench/patch.rs`: the same keyed patch shape, compared as JSON. |
| `WorkbenchSyncService.ts` | 127 | Versioned workbench snapshots and patches since a version | M2 | patterm-server | done | `workbench/mod.rs`: 16 ms debounce, 100 ms ceiling, 64 patches kept, `GET /api/workbench?epoch=&version=`. |
| `WorktreeFileService.ts` | 345 | Worktree file listing with ignore rules; resolves @ references | M4 | patterm-server | done | `agents::files`: `WorktreeFiles` (cached listings, an app instance) for `GET /api/agents/{process}/files`, and `resolve` for a prompt's references and uploads, called by `send_input`. Ignore rules use the `ignore` crate's gitignore matcher, judged by tier and parent as the npm package did; `localeCompare` is ICU's root order for ASCII. The walk matched TS entry for entry, in order, on two real trees (2,309 and 1,733 entries). The root falls back to the session's cwd or worktree when the process has none. |
| `WorktreeService.ts` | 263 | Create, link, list, abandon project worktrees | M3 | patterm-core + patterm-db | done | `worktrees.rs`: branch `patterm/<slug>`, collisions refused, symlinked links resolve to the registration, abandon keeps the directory and branch. |

## `app/Services/AgentHistory/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `AgentHistoryDb.ts` | 5 | connection-holder interface for app/history DB handles | M6 | patterm-history | done | `crates/patterm-history`: a SQLx pool per History. trivial type; becomes a SQLx pool handle |
| `AgentHistoryDeleteService.ts` | 74 | delete conversation/project history with tombstones; reset imported history | M6 | patterm-history | done | `Writer::delete_conversation`, `delete_project_history` and `reset_imports` (which also clears provider_rate_limits and readings) |
| `AgentHistoryImportQueueService.ts` | 733 | history job queue: import/reset/delete/migrate/sync_titles, coalescing, stale batches, status | M6 | patterm-server | partial | `ImportQueue` (`src/history/queue.rs`): one task runs import, reset, delete-conversation and delete-project jobs off the request path; watcher imports of a path coalesce with one follow-up; the startup import waits 10 s; each job emits a history change. Batches live in history.db, where `History::open` marks those left `running` as `interrupted`. Left: `sync_titles` (needs M4's `resume_id` on sessions), `migrate` (dropped: `History::open` migrates), and the status tool |
| `AgentHistoryImportQueueService.ts` |  | warm worker process pool and Electron utilityProcess launcher | dropped | — | todo | Node/Electron child-process worker; PLAN: workers become threads, Electron deleted |
| `AgentHistoryImportService.ts` | 1046 | import engine: scan sources, fingerprints, parse, redact, link, upsert, chunked writes, FTS | M6 | patterm-history | done | `History::ingest`, matching TS goldens table by table over manual, startup and watcher imports. Each conversation saves in one transaction, which replaces chunked staging and the delete-on-failure cleanup; comparisons compare built rows rather than digests. app.db inputs (sources, projects, sessions, worktrees, known secrets) come from the server; the outcome carries the resume-ID marks and the totals for the server's timeline event |
| `AgentHistoryImportWorker.ts` | 293 | worker job dispatch: import/reset/delete/sync titles/migrate on writer | M6 | patterm-server | partial | `ImportQueue` calls the crate for each job; sync titles waits for M4. `LinkContext` gets projects and sessions from app.db, without resume IDs or worktrees until M4 |
| `AgentHistoryImportWorker.ts` |  | child-process entry, warm loop, result ack, below-normal priority | dropped | — | todo | Node child-process worker; PLAN: workers become threads |
| `AgentHistoryImportWorker.ts` |  | one-time copy of legacy app.db conversation tables into history.db | dropped | — | todo | PLAN importer manifest: empty legacy conversation* tables in app.db dropped; M8 importer reads history.db directly |
| `AgentHistoryReadService.ts` | 639 | history list/families/get, resume picker, keyword search (conversation, message, artifact) | M6 | patterm-history | done | `Reader`: list/get, resumable listing, the three keyword searches, families, family_roots, tail, new_prose, import_status, message_texts, conversations_by_ids and conversation_for_session, matching TS goldens. Parent links are inputs from app.db |
| `AgentHistoryReadService.ts` |  | archive(): imported turns before runtime start for Integrated sessions | M6 | patterm-history | done | `Reader::archive`, matching TS goldens; M4 calls it once wired |
| `AgentHistorySourceService.ts` | 91 | configure/list history import sources, default sources, path canonicalisation | M6 | patterm-history + patterm-server | partial | `src/history/sources.rs` saves each CLI's default location to app.db's `conversation_import_sources` at startup and reads them for imports and watching. Left: the `history_configure` and `history_sources` tools. POSIX paths only |
| `AgentHistoryTypes.ts` | 169 | parsed conversation/message/usage/media types, adapter trait, caps | M6 | patterm-history | done | `sources/mod.rs`: `Adapter` enum over the four parsers, `ParsedStream` |
| `AgentHistoryWatcherService.ts` | 318 | fs watchers on history sources, debounced and turn-end imports | M6 | patterm-history | done | `HistoryWatcher`: recursive inotify through `notify`, access events ignored, 5 s rescan, 30 s debounce with a 120 s cap, `flush` for turn ends; sends `ImportRequest`s for the server to queue. Status drops `scanning` and `lastScan*`, which only appeared opaquely in MCP status |
| `AgentHistoryWatermarkService.ts` | 93 | incremental import watermarks and forced-path planning | M6 | patterm-history | done | in `ingest.rs` |
| `AntigravityHistoryAdapter.ts` | 76 | Antigravity transcript.jsonl history parser | M6 | patterm-history | done | `sources/agy.rs`, matching TS goldens and live transcripts |
| `ClaudeHistoryAdapter.ts` | 439 | Claude Code JSONL history parser incl. subagent usage, skills, media | M6 | patterm-history | done | `sources/claude.rs`, matching TS goldens and live transcripts; reads Claude quiet-reply state from a directory the server passes |
| `CodexHistoryAdapter.ts` | 427 | Codex rollout JSONL parser incl. usage deltas and rate limits | M6 | patterm-history | done | `sources/codex.rs`, matching TS goldens and live transcripts. A non-integer `token_count` is truncated |
| `ConversationLinker.ts` | 114 | link imported conversations to project/session/worktree | M6 | patterm-history | done | `link.rs`; app.db projects, sessions and worktrees arrive as `LinkContext` |
| `ConversationMediaService.ts` | 150 | list and read back transcript images by locator and hash | M6 | patterm-history | done | `Reader::media` and `media_data`, matching TS goldens |
| `ConversationTitleSync.ts` | 60 | copy Patterm session titles onto resumed native conversations | M6 | patterm-history | partial | `History::sync_session_titles` retitles and reindexes in one transaction, with raw learned-cap provenance carried through spinner/trim normalisation. No production Rust caller currently supplies app.db session titles; only library tests and fixtures exercise it. Left: the server-side title-sync caller. |
| `HistoryAdapterUtils.ts` | 334 | JSONL reader, file walks, fingerprints, skill-use and image helpers | M6 | patterm-history | done | `sources/mod.rs` and `js.rs`. JSONL offsets count real bytes, not UTF-16 units; invalid huge dates read as none; `(?m)^` matches only after `\n` |
| `HistoryFtsMatches.ts` | 53 | ranked FTS5 matches and snippets over conversation_history_fts | M6 | patterm-history | done | `crates/patterm-history` search.rs: same bm25 weights and snippet; ties now break by doc ID. PLAN M6: keep bm25 weights; FTS reads through decompress view |
| `HistoryKeywordSearch.ts` | 45 | keyword search interface and in-process dispatch | M6 | patterm-history | done | Search API on `Reader`, called in-process by the MCP tools and `/api` routes. worker request/event types dropped with the worker |
| `HistoryMessageVisibility.ts` | 33 | SQL predicate hiding Claude quiet replies in search and reads | M6 | patterm-history | done | `history_quiet_reply` SQL function on every connection; `NO_REPLY` is always stored as text with a partial index. PLAN M6: port quiet visibility overlay; needs a registered SQL function per connection |
| `HistorySearchIndexService.ts` | 249 | build/maintain conversation_history_fts and row map, stale titles | M6 | patterm-history | done | Writer indexes in the same transaction as each row change, so the row map and stale-title state are dropped. PLAN M6: external-content FTS5, one transaction per index change |
| `HistorySearchWorker.ts` | 46 | child-process entry answering keyword searches on read-only connection | dropped | — | todo | Node child-process worker; PLAN: workers become threads, search uses separate read-only WAL connections |
| `HistorySearchWorkerService.ts` | 182 | search worker lifecycle, idle stop, worker replacement | dropped | — | todo | Node child-process worker; PLAN: read-only WAL connections replace it |
| `HistorySearchWorkerService.ts` |  | serialised searches with 60 s abandon timeout | M6 | patterm-history | done | `Options.search_timeout` (60 s): a SQLite progress handler interrupts searches past the deadline with `Error::SearchTimeout` |
| `OpenCodeHistoryAdapter.ts` | 482 | OpenCode SQLite (v1/v2) session parser, usage, media, change detection | M6 | patterm-history | done | `sources/opencode.rs`: read-only SQLx connection, streamed, matching TS goldens and a live v2 database. Title ordering approximates ICU collation for ASCII |
| `ProviderHistoryDiscoveryService.ts` | 35 | registry of history adapters and default source discovery | M6 | patterm-history | done | `Adapter::new` and `default_sources` |
| `ResumeIdCaptureService.ts` | 31 | mark sessions' resume IDs imported/missing from import results | M6 | patterm-core | todo | Waits for M4: sessions have no `resume_id` yet. With title sync, it lets the loosened history comparisons in the MCP contract test tighten (see `App.ts`). writes app.db sessions; reindexes M5 session search |
| `SecretRedactor.ts` | 72 | redact secret patterns and known vault values in imported text | M6 | patterm-history | done | `redact.rs`; known values arrive in `ImportInputs.secrets` |
| `SummaryProseIndex.ts` | 76 | summary_prose projection of user/assistant prose hashes per conversation | M6 | patterm-history | done | `prose.rs`, written during ingest |

## `app/Services/Browser/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `BrowserService.ts` | 684 | Per-session Chrome on shared Xvfb, screencast frames, input | M7 | patterm-server | done | `browser/mod.rs` `Browsers`; profiles and Chrome under `<data>/browser`, `PATTERM_BROWSER_IDLE_MS` as before. Probed with real Chrome on Xvfb: open, screencast frames, navigation, secret fill and refusal, help, stop. |
| `BrowserService.ts` |  | patchrightPath: patchright-core module path for agents | dropped | — | dropped | PLAN: browser_open drops patchright; agents get the CDP URL |
| `CdpConnection.ts` | 80 | Minimal CDP WebSocket client | M7 | patterm-server | done | `browser/cdp.rs`, on `tokio-tungstenite`. |
| `ChromeInstaller.ts` | 227 | Chrome for Testing download and safe zip extraction | M7 | patterm-server | done | `browser/chrome.rs`; the contract test checks that an entry escaping its folder is refused. |

## `app/Services/Discord/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `DiscordGateway.ts` | 328 | Discord gateway WebSocket and REST client | M7 | patterm-server | todo |  |
| `DiscordService.ts` | 358 | Discord bot lifecycle, message routing to bots, replies | M7 | patterm-server | todo | Backs discord_reply (registerDiscordTools) |
| `DiscordTokenStore.ts` | 59 | Plain-JSON Discord bot token store | M7 | patterm-server | todo | Redesign: tokens sealed by the vault; importer moves discord-tokens.json into vault |

## `app/Services/Secrets/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `SecretProxyService.ts` | 156 | Loopback HTTP proxy injecting secrets into agent requests | M7 | patterm-server | done | `secrets/proxy.rs`: axum on 127.0.0.1, reqwest (Laravel's, rustls with ring) upstream without redirects. Same port/key file, URL signing, Host/Origin checks, hop headers, header or query injection and expiry abort. A `secret-proxy.json` that doesn't read is replaced with a warning rather than stopping the server. Stricter than TS: an upload's upstream request waits for its first body chunk and a fresh grant check, so a stalled upload never sends the credential; both directions also drop the headers `Connection` names, and replies drop `Proxy-Authenticate`. |
| `SecretRunner.ts` | 287 | Runs commands/writes dotenv with secrets, masks output | M7 | patterm-server | done | `secrets/runner.rs`. POSIX only, as the server is. Commands run with the owner's login-shell environment (`shell_environment::resolved`, TS's `resolvedEnv`) minus `PATTERM_*`, then the secrets. File errors name the errno and path rather than Node's text. A cancelled or disconnected call still kills the command's process group and frees its slot (drop guards). `secret_write` adds the git exclusion before writing, then writes in place, as TS did, keeping the inode, through one handle opened with O_NOFOLLOW. It differs from TS only in making an existing file 0600 (and checking it) before the secret goes in, and in refusing a file another user owns ("… belongs to another user") or one with other hard links (TS wrote through to every name). A reader that already had the file open keeps its handle, as in TS. |
| `SecretService.ts` | 414 | Secret records: request, save, expiry, uses, injection | M7 | patterm-server | done | `secrets/mod.rs`, `session_secrets` in `2026_12_06_000060`. Same messages, host rules and header check. Writes after a read apply only to the row as read (TS's synchronous SQLite had no gap): a reminder never changes a secret the owner has answered meanwhile, and the sweep tells an agent only about values it deleted. A save racing another answer is refused with "That secret changed meanwhile; try again". |
| `SecretVault.ts` | 96 | AES-GCM vault sealing secrets with data key and key wrapper | M7 | patterm-server | partial | `secrets/vault.rs` reads and writes today's `secrets.key` and layout; checked both ways against the TS vault. A wrapped key is refused, as on the TS server. Left: PLAN's sealing of MCP OAuth, `mcp_servers` secrets, Discord tokens and peer credentials, with those features. |

## `app/Services/SemanticSearch/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `EmbeddingModel.ts` | 77 | pinned EmbeddingGemma 2 manifest, prompts, model key, vector prep | M6 | patterm-history | done | `semantic::model`: key bee42637390f8f4c, prompts, 512-dimension truncation with a Float64 L2 norm, native-endian float32 blobs, `model_path` under the data directory's `models/`, and the pinned manifest (id, URL, size, source revision) the installer uses |
| `EmbeddingModelInstaller.ts` | 164 | download and verify the embedding model on request | M6 | patterm-server | partial | `history::model_installer`: a task-owned install streams the pinned GGUF to an owned 0600 partial in a 0700 directory with progress, refuses a declared or actual size mismatch and a wrong SHA-256, cancels during headers, adoption or streaming to `Absent` and removes the partial, and publishes the model beside a canonical marker only after verification. A valid existing file is adopted after a bounded, counted read through one `O_NOFOLLOW`/`O_NONBLOCK` descriptor, so a TypeScript install survives and a symlink or FIFO leaf is refused. Duplicate callers share one download and one success, failure or cancellation, with no implicit retry; a later request starts fresh. Watch values are stored, so a cancel before the worker polls and a caller subscribing after completion both observe it. An operation guard owns each spawned worker from publication: one dropped before completion, even before its first poll or any partial file, releases only its own slot and stores `Aborted` for current and late followers, so a later explicit request starts fresh. The bounded installed probe runs first, then the terminal state and the release happen in one slot-identity-guarded step, so a concurrent retry cannot be overwritten by a stale abort. A failed marker publish removes its temp and leaves the verified model for an adoption retry. `Semantic` owns one installer for the history service; signed-in owner-local `GET /api/settings/semantic-search`, `POST .../install` and `POST .../cancel` sit outside the relay group, and boot and status reads never start one. `Running::close_install` closes admission under the install slot at the global shutdown transition, before the first awaited drain, and `Running::stop` closes again, cancels and waits, so a delayed request through an already resolved service is refused; status checks the disk rather than trusting a cached Installed, while live progress and errors pass through. Left: the settings update, allowed remote policy, index rebuild/remove sequencing and worker activation |
| `EmbeddingWorker.ts` | 452 | embedding runtime: backfill loop, query embedding, Int8 search matrix | M6 | patterm-history + patterm-server | done | `Embedder` (document and query contexts, inference on blocking threads), `PassageIndex` (the Int8 matrix, cached per scope, evicted after 5 idle minutes), `History::embed_next`. The server's `Semantic` (`src/history/semantic.rs`) runs the loop: it reconciles, embeds one conversation at a time, wakes after imports and unloads the model after 10 idle minutes. Status events arrive with the settings tools |
| `EmbeddingWorker.ts` |  | child-process entry and parentPort messaging | dropped | — | todo | Node child-process worker; PLAN: workers become threads |
| `EmbeddingWorkerProtocol.ts` | 46 | request/event messages between embedding worker and parent | dropped | — | done | Direct calls replace the messages: `Embedder::query_vector`, `PassageIndex::nearest`, and the indexer and counts methods. `PassageHit` keeps the hit shape |
| `HistoryEmbeddingIndexer.ts` | 242 | dirty-queue embedding indexer: reconcile, rebuild, publish, GC | M6 | patterm-history | done | `History::embed_next`, `Writer::{reconcile,rebuild,clear}_embeddings`, `collect_embedding_garbage`, `Reader::embedding_counts`. Reads go through the reader pool and inference holds no connection; vectors and publishes are writer transactions checked against the queue generation. Matches the TS passages and state in `tests/semantic.rs` |
| `HistoryPassages.ts` | 46 | passage chunking and content hashing for embeddings | M6 | patterm-history | done | `semantic::passages`: JS `\s+`, UTF-16 limits, split surrogates as U+FFFD; matches TS on edge cases and on 400 sampled live passages' stored hashes |
| `HybridHistorySearchService.ts` | 257 | hybrid FTS + semantic search with reciprocal rank fusion | M6 | patterm-history | done | `Reader::hybrid_search_conversations` and `hybrid_search_messages`, exact against TS for 100 cases searched with the TS vectors. Scoring uses the worker's Int8 matrix; the in-process Float32 fallback is dropped |
| `LlamaEmbedder.ts` | 75 | node-llama-cpp CPU embedder for documents and queries | M6 | patterm-llama | done | Vendored llama.cpp v0.7.0 (757cad02), built static by `crates/patterm-llama`. Bits depend on the compiler: GCC 11.4 reproduces node-llama-cpp's vectors exactly, GCC 16 differs in `ggml-cpu/ops.cpp`. The shipped x86-64-v3 build: cosine ≥ 0.99986 on 400 live passages, top-10 overlap 200/200 over 20 queries |
| `SemanticSearchService.ts` | 375 | semantic search settings, model install, worker lifecycle, query embedding | M6 | patterm-server | partial | Stand-alone `patterm-history` opts in with `--features semantic`; `patterm-server` enables it. `Semantic` follows the owner's `semantic_search.v1` setting, loads the installed model when there is work and embeds queries for search. One four-second deadline (`SEMANTIC_TIMEOUT`) covers `Embedder::query_vector` and the passage search, after which hybrid search returns keyword results; a matrix build outlives a search that gave up on it. `Semantic` owns one installer; the owner-local status, install and cancel routes report and control it. The global shutdown transition closes admission atomically before the first awaited drain, and stop still cancels and waits, so a delayed install is refused. Boot and status reads never install, and status follows the disk rather than a stale cached Installed. Left: the settings update, the hidden `SemanticSearchActions` update/rebuild/remove tools, the allowed remote policy, index rebuild/remove sequencing and worker activation |

## `app/Services/Telemetry/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `TelemetryService.ts` | 212 | PostHog telemetry queue, tallies and feedback sending | M7 | patterm-server | done | `telemetry.rs`: same events, batching, caps and opt-in epoch; sent each minute by the task `main.rs` starts and flushed at shutdown. The inventory lists the settings sections Rust has so far. |
| `TelemetrySettings.ts` | 47 | Telemetry settings and record/feedback input schemas | M7 | patterm-core | done | `patterm_protocol::telemetry`, validated as it deserialises (`telemetry.v1`). |

## `server/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `main.ts` | 99 | Headless server entry: env config, runtime lock, start/stop, exit 75 restart | M1 | patterm-server | done | `patterm-server` binary: env config, lock, ordered start and stop, exit 75. Stopping when the terminal sidecar exits is M2. |
| `main.ts` |  | Boot-time remote access plan and Tailscale route; peer route wiring | M7 | patterm-server | partial | The Remote access plan and Tailscale route are done (`main.rs`, `start(true)`). Peer routes are pairing (M7, not ported). |

## `desktop/main/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `figureFrame.ts` | 126 | Electron figure-frame custom scheme and frame navigation guard | dropped | — | dropped | Electron-only; PLAN: Electron deleted at cutover; the shell loads the server URL, which serves /figure-frame (M1). The shell refuses every navigation off the server origin, figure frames included; the page CSP (`frame-src`) already stops them. |
| `figureFrame.ts` |  | ElectronPagePreviewer: offscreen html_preview capture | M7 | patterm-server | done | `browser/preview.rs`: its own headless Chrome and throwaway profile per preview, the figure frame served through CDP `Fetch` under its own policy, 2 at once, a 20 s deadline, a 4000 px cap and 20 console messages. |
| `launchIdentity.ts` | 33 | Electron app name and data dir (prod/dev, PATTERM_APP_DATA_PATH) | M8 | patterm-server | todo | Electron resolution dropped, but PLAN: pc-cachy keeps ~/.config/patterm-desktop as the Rust server's data dir, so cutover config must carry that path |
| `main.ts` | 374 | Electron app hosting runtime in-process; IPC; quit stops all; GPU switches | dropped | — | dropped | Electron-only; PLAN: Electron deleted at cutover; shell is a client and closing it stops nothing (PLAN M1). Quit lives in the command palette (M2) Closing the shell window exits only the shell. |
| `main.ts` |  | Native bridge: external links, desktop notifications click-to-navigate, unread badge, single instance, icon | M1 | patterm-shell | done | PLAN M1 patterm-shell bridge; M0.6 settles tao+wry, notify-rust, Unix-socket single instance; Windows overlay badge post-cutover. tao + wry on WebKitGTK. Single instance and notifications use the GApplication tao already registers (`com.patterm.Patterm`), not a Unix socket and notify-rust: no extra crates and no thread per notification. Badge through Unity LauncherEntry; high urgency requests attention; icon embedded. The client sends notifications through the bridge, since WebKitGTK has no Web Push, and reads the clipboard natively through it. Unlike the server, it ignores focus in other clients when deciding to notify. No permission handler (PLAN M1 build notes): WebKit's default denies all, notifications and clipboard go through the bridge, and microphone access for assistant voice is left to M7. |
| `main.ts` |  | safeStorage wrapper for secrets.key | M8 | patterm-db | todo | PLAN M8 pre-flight: export Electron-wrapped secrets.key while Electron exists; M0.7 keeps a 0600 key file |
| `sidecar.ts` | 53 | Locate sidecar and MCP shim binaries for Electron/installed layouts | dropped | — | todo | Electron-only; PLAN: Electron deleted at cutover and the JS shim; patterm-server finds patterm-host and patterm-mcp-shim itself (M2/M3) |

## `desktop/preload/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `index.ts` | 117 | Electron preload exposing window.patterm desktop IPC API | dropped | — | dropped | Electron-only; PLAN: Electron deleted at cutover; the shell loads the browser-mode client over the typed API and exposes window.pattermShell (M1). It offers notify, setBadge, readClipboard, writeClipboard and onNavigate. |

## `mcp/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `shim.ts` | 576 | JS stdio MCP shim, core-tool filter, --mcp-headers/--mcp-exec helpers | dropped | — | todo | PLAN: mcp/shim.ts deleted at cutover; the same behaviour already lives in patterm_mcp.rs → patterm-mcp-shim (M3/M7). Today it is the fallback when the native shim is absent |
| `shim.ts` |  | --mcp-bridge streamable-HTTP relay (exec'd by native shim) | M7 | patterm-mcp-shim | done | `bridge.rs`: a transparent ureq relay (JSON and SSE, GET stream with `Last-Event-ID` resumption, 401 refresh, DELETE on close). The native shim no longer runs Node. |

## `routes/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `application.ts` | 351 | Route registrar, BROWSER_TOOLS gate, bootstrap, mcp call/help, debug log | M1 | patterm-server | partial | PLAN: typed client API replaces channel names and UI mcp:call; control gate in one place. Done: the gate (`socket::Access::Controller`). `bootstrap` is never called and is dropped. mcp call/help and the debug log move with the callers in "Client calls still on `/api/rpc`". |
| `application.ts` |  | observedRoutes: per-channel telemetry counts | M7 | patterm-server | done | `http::telemetry::count_route` counts API routes as `channel_called` with `METHOD /api/pattern`, the Rust counterpart of IPC channel names; telemetry's own routes and the event socket are left out. |
| `application.ts` |  | Workbench snapshot/record and terminal input/resize/subscribe/select/search/mouse routes | M2 | patterm-server | done | Includes the PTY id cache. `GET /api/workbench`, `GET /api/workbench/record` and `patterm:terminal:*` socket operations. The PTY ID cache is unnecessary: requests name the PTY. |
| `application.ts` |  | Appearance, workspace layout, sidebar state settings | M1 | patterm-server | done | `GET`/`PUT /api/settings/{appearance,layout,sidebar}`; contract-tested. |
| `application.ts` |  | timers:set route | M3 | patterm-server | done | `POST /api/timers`. |
| `application.ts` |  | Harness presets and model catalogue routes | M4 | patterm-server | done | `http::harnesses`: `GET /api/harnesses`, `POST /api/harnesses/discover`, `GET`/`PUT /api/settings/harness-presets`, `GET /api/harnesses/models`, `POST /api/harnesses/models/refresh`, `POST /api/harnesses/opencode/restart`. |
| `application.ts` |  | Notification state/list/read/resolve | M4 | patterm-server | done | `http::notifications`: `GET /api/notifications/state`, `GET /api/notifications`, `POST /api/notifications/{read,resolve}`. |
| `application.ts` |  | Notification settings, test, Web Push key/subscribe | M5 | patterm-server | done | Typed routes under `/api/settings/notifications`, `/api/notifications/test` and `/api/push`. |
| `application.ts` |  | Auto summary settings routes | M7 | patterm-server | partial | `patterm:settings:summaries:{get,update}` are `GET`/`PUT /api/settings/auto-summaries`; `:test` waits for service wiring. |
| `commands.ts` | 39 | Command palette list/run routes | M2 | patterm-server | done | Registered for both Electron IPC and WebServer. `GET /api/commands`, `POST /api/commands/run`. |
| `ipc.ts` | 119 | Electron IPC: control-taking relay, clipboard, presence, conversation subs, figure video, uploads | dropped | — | todo | Electron-only; PLAN: Electron deleted at cutover; each concern has a browser path in app/Http that is ported: uploads M3, conversation subscriptions M4, presence M5, figure video M5 (done: `/api/figure-video`), clipboard native in WebKitGTK (M0.6) |
| `ipc.ts` |  | Native directory/file pickers and showItemInFolder | dropped | — | todo | PLAN M1: native directory picker dropped (server picker), showItemInFolder dropped (copy path) |
| `remote.ts` | 76 | Relay routes to paired hosts, serve peer routes, remote Integrated reads | M7 | patterm-server | partial | Pairing, peer v3; the desktop takesControl branch drops with Electron. `http::peer` serves `/api/peer/pair` and `/api/peer/link`. Part B: `relay::client::routes` sends allowlisted typed routes naming a paired host's record, or `?host=`, as `client.api`; uploads go as `client.upload`. Left: remote Integrated reads (M4 seam). |

## `scripts/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `cargo.mjs` | 17 | Run cargo from pnpm scripts with ~/.cargo/bin on PATH | decision needed | — | todo | Only builds native/terminal-core for pnpm scripts (cmd.exe-safe); PLAN's Cargo workspace builds with mbx/cargo directly. Retire or keep for resources/js scripts |
| `check-ci.mjs` | 46 | Compose and run Node smoke test suites for CI | decision needed | — | todo | Runs TS smoke tests deleted with app/; PLAN names contract tests but not the post-cutover CI runner |
| `install-service.mjs` | 308 | Render systemd user unit and env file for the server | M8 | patterm-server | partial | `service.rs` and `deploy/patterm-server.service`: `patterm-server install-service --output-dir DIR` renders `patterm.service` and `patterm.env` at 0600. It escapes systemd `%`, leaves `$` literal in ExecStart's argv[0], escapes EnvironmentFile glob metacharacters, and fills template tokens once. It resolves path components in filesystem order (so `..` follows a substituted link target before the data-containment check), names any active version through `<home>/current` (including an explicit `--app-root`), reads `PATTERM_PORT`/`PATTERM_PUBLIC_ORIGIN` defaults, and emits the browser's portless spelling of default HTTP/S ports; the server's allowed `Host`/`Origin` set uses the same canonical origin. Hosts stay the server's independent transient `patterm-host` units. Left: live install/enable/start/restart, passwords, Remote access/Tailscale, linger and uninstall (separate M8/M7 tasks). |
| `install-service.mjs` |  | Set password in server-access.json under runtime lock | M1 | patterm-server | todo | sign-in; same scrypt hash and file |
| `install-service.mjs` |  | Remote access mode and bind address choice | M7 | patterm-server | todo | remote access |
| `patterm.sh` | 42 | Launcher: open the Electron desktop app | M1 | patterm-shell | partial | Electron launch dropped; launcher opens the shell. The shell binary exists; the launcher opens Electron until the cutover packaging (M8) installs the shell and `com.patterm.Patterm.desktop`. |
| `patterm.sh` |  | Launcher: --headless installs and starts the user service | M8 | patterm-server | todo | PLAN: installers become patterm-server subcommands |
| `patterm.sh` |  | Launcher: --headless --tailscale-serve | M7 | patterm-server | todo | Tailscale |
| `render-icons.mjs` | 31 | Regenerate app icons from public/icon.svg | M1 | resources/js | todo | Dev asset tool; .ico output only matters for Windows |
| `start-tailscale-service.mjs` | 130 | Configure Tailscale Serve and switch remote access to Tailscale | M7 | patterm-server | todo | Tailscale; Node-only today |
| `third-party-notices.mjs` | 338 | Generate THIRD_PARTY_NOTICES.md from npm, Electron, crates, copied source | M1 | patterm-server | done | Walks every workspace crate and reads REUSE `LICENSES/` directories. Resolves crates one release platform at a time and lists the system libraries the shell links dynamically. Electron, node-llama-cpp, patchright, web-push and MCP SDK entries go at M8. |

## `scripts/benchmarks/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `historyRedaction.mjs` | 48 | Benchmark TS SecretRedactor against a git ref | decision needed | patterm-history | todo | Measures the TS implementation deleted at cutover; PLAN silent on porting benchmarks (port as a Rust bench in M6 or retire) |
| `submitAcceptance.py` | 291 | Measure CLI paste/Enter acceptance through the sidecar PTY | M2 | patterm-terminal | partial | The stdio protocol it drives is unchanged in `patterm-terminal`; not re-run in M2. |
| `terminalLifecycle.mjs` | 87 | RSS stress test against real sidecar binaries | M2 | patterm-host | partial | The protocol it drives is unchanged; not re-run in M2. |
| `terminalRenderer.mjs` | 62 | Benchmark Vue terminal renderer snapshot drawing | M2 | resources/js | done | Renderer and frame format unchanged; re-run in M2. M0.6: WebGL is the shell's production path. |
| `terminalRendererBrowser.mjs` | 170 | WebGL/WebGPU renderer verification page for agent-browser | M2 | resources/js | done | M2 ran `verify('webgl')`: six workloads plus resize pixel-match the baseline, no errors. M0.6: no WebGPU in WebKitGTK, so WebGL is what counts. |
| `terminalRendererDamage.mjs` | 51 | Benchmark renderer damage-frame application | M2 | resources/js | done | Frame format v3 unchanged; re-run in M2. |
| `terminalRuntime.py` | 143 | Live sidecar request latency and scheduling benchmark | M2 | patterm-host | partial | The protocol it drives is unchanged; not re-run in M2. |
| `terminalTransport.mjs` | 70 | Benchmark TS TerminalService pipe framing | decision needed | patterm-host | todo | Measures TS code deleted at cutover; PLAN silent on porting benchmarks |
| `workbenchHistory.mjs` | 109 | Benchmark TS workbench repository, reconciler, history index vs git ref | decision needed | patterm-db | todo | Measures TS code deleted at cutover; PLAN silent on porting benchmarks |

## `scripts/db/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `databasePath.ts` | 33 | DB CLI helper: data dir, runtime lock, destructive guard | M1 | patterm-server | partial | `patterm-server migrate` takes the runtime lock; `migrate:status` reads read-only. No destructive commands exist to guard. |
| `migrate.ts` | 9 | CLI: back up then run migrations | M1 | patterm-server | done | `patterm-server migrate`: pre-migration backup, then migrations. |
| `refresh.ts` | 8 | CLI: roll back and re-run all migrations (dev dirs) | M1 | patterm-server | dropped | Migrations are forward-only; delete a dev data directory instead. |
| `rollback.ts` | 7 | CLI: roll back last migration batch (dev dirs) | M1 | patterm-server | dropped | Migrations are forward-only; add a migration that undoes the change. |
| `status.ts` | 7 | CLI: print migration status | M1 | patterm-server | done | `patterm-server migrate:status`. |

## `scripts/release/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `apply-update.ps1` | 47 | Windows detached update helper | dropped | — | todo | Windows Electron updater; PLAN Platforms: Windows stays on the last TS release, Electron deleted at M8 |
| `apply-update.sh` | 36 | Detached helper: wait for quit, run installer, relaunch | M7 | patterm-server | todo | updates; Linux path. Relaunch target changes from Electron to shell/service |
| `brand-windows.mjs` | 26 | Brand Windows Electron executable resources | dropped | — | todo | Electron Windows packaging; PLAN Platforms: Windows stays on the last TS release |
| `download-electron.mjs` | 46 | Download and verify Electron archives for packaging | dropped | — | todo | Electron-only; PLAN: Electron deleted at cutover |
| `install-macos.sh` | 152 | Per-user macOS install/update | dropped | — | todo | Electron macOS app; PLAN Platforms: macOS stays on the last TS release |
| `install.ps1` | 265 | Windows per-user install/update | dropped | — | todo | Electron Windows app; PLAN Platforms: Windows stays on the last TS release |
| `install.sh` | 304 | Linux curl installer/updater: versions, minisign, service swap, rollback | M8 | patterm-server | todo | PLAN: installers become patterm-server subcommands; its --update also serves the in-app updater (M7). PLAN does not say what bootstraps the first download |
| `manifest.mjs` | 29 | Write the signed release manifest JSON | M8 | patterm-server | todo | CI-side Node script; format read by install.sh and update checks (M7); macOS/Windows keys drop |
| `minisign.pub` | 2 | Release signing public key | M7 | patterm-server | todo | updates; verified with minisign-verify (PLAN stack) |
| `notes.md` | 100 | Release notes text for the GitHub release | M8 | patterm-server | todo | Per-release content; rewrite for the Rust release |
| `package-macos.mjs` | 175 | Package the macOS Electron app zip | dropped | — | todo | PLAN Platforms: macOS stays on the last TS release; Electron deleted |
| `package-windows.mjs` | 177 | Package the Windows Electron app zip | dropped | — | todo | PLAN Platforms: Windows stays on the last TS release; Electron deleted |
| `package.sh` | 130 | Package Linux tarball with Node, Electron, musl sidecar | M8 | patterm-server | todo | TS workflow preserved unchanged. The Rust package is the separate `package-rust.sh` row; M8 still needs first-download bootstrap, release workflow and installer/activation. |
| `package-rust.sh` | 146 | Stage a Linux Rust tarball from existing binaries and renderer assets | M8 | patterm-server | partial | `scripts/release/package-rust.sh`: local explicit `--version/--arch/--out`, optional `--root`/`--commit`; packages `target/release/{patterm-server,patterm-host,patterm-shell,patterm-mcp}`, `dist/renderer`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `scripts/minisign.pub`, `BUILD` and the tarball `.sha256`. Staging is a unique private directory; completed archives/checksums and any extracted package are never overwritten. Publication uses exact-name same-filesystem hard links and one pair-wide committed transition: a SIGTERM trap either removes both owned partial finals or preserves the completed pair, never leaving a lone tarball, and existing/concurrent winners are untouched. All four ELF machines and the GPL grammar scan are checked on the staged bytes; staged renderer members must be regular files or directories. Commit/dirty/built-at provenance is captured before writes. It never downloads, builds, signs, uploads, installs or activates. Left: first-download bootstrap, release workflow/signing, install/update activation, and the eventual removal of the TS packaging path. |
| `render-installer.sh` | 15 | Fill repo and minisign key into install.sh | M8 | patterm-server | todo |  |
| `uninstall.sh` | 93 | Remove services, launcher, versions; optionally data | M8 | patterm-server | todo | PLAN: installers become subcommands; unit names (patterm-terminal@, patterm-integrated-*) change with patterm-host |
| `verify-minisign.mjs` | 49 | Verify release manifest minisign signature with Node | M7 | patterm-server | todo | Node script goes; PLAN: Node at the edges gone, minisign-verify crate replaces it |

## `scripts/third-party-licences/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `comic-mono.FONT-LICENSE` | 22 | Licence for the comic-mono font (@fontsource) | M1 | resources/js | todo | Bundled WOFF2 font in resources/js; client survives; also embedded by html_preview |
| `fira-code.FONT-LICENSE` | 93 | Licence for the fira-code font (@fontsource) | M1 | resources/js | todo | Bundled WOFF2 font in resources/js; client survives; also embedded by html_preview |
| `fira-sans.FONT-LICENSE` | 93 | Licence for the fira-sans font (@fontsource) | M1 | resources/js | todo | Bundled WOFF2 font in resources/js; client survives; also embedded by html_preview |
| `geist-mono.FONT-LICENSE` | 93 | Licence for the geist-mono font (@fontsource) | M1 | resources/js | todo | Bundled WOFF2 font in resources/js; client survives; also embedded by html_preview |
| `geist.FONT-LICENSE` | 93 | Licence for the geist font (@fontsource) | M1 | resources/js | todo | Bundled WOFF2 font in resources/js; client survives; also embedded by html_preview |
| `ibm-plex-mono.FONT-LICENSE` | 93 | Licence for the ibm-plex-mono font (@fontsource) | M1 | resources/js | todo | Bundled WOFF2 font in resources/js; client survives; also embedded by html_preview |
| `ibm-plex-sans.FONT-LICENSE` | 93 | Licence for the ibm-plex-sans font (@fontsource) | M1 | resources/js | todo | Bundled WOFF2 font in resources/js; client survives; also embedded by html_preview |
| `inter.FONT-LICENSE` | 93 | Licence for the inter font (@fontsource) | M1 | resources/js | todo | Bundled WOFF2 font in resources/js; client survives; also embedded by html_preview |
| `iosevka.FONT-LICENSE` | 110 | Licence for the iosevka font (@fontsource) | M1 | resources/js | todo | Bundled WOFF2 font in resources/js; client survives; also embedded by html_preview |
| `jetbrains-mono.FONT-LICENSE` | 93 | Licence for the jetbrains-mono font (@fontsource) | M1 | resources/js | todo | Bundled WOFF2 font in resources/js; client survives; also embedded by html_preview |
| `source-code-pro.FONT-LICENSE` | 93 | Licence for the source-code-pro font (@fontsource) | M1 | resources/js | todo | Bundled WOFF2 font in resources/js; client survives; also embedded by html_preview |
| `http_ece.LICENSE` | 22 | Licence for http_ece, a dependency of Node web-push | dropped | — | todo | Node web-push goes with the TS server; PLAN stack uses the web-push crate, whose notices come from the M1 crate audit |
| `llama.cpp.LICENSE` | 21 | Licence for llama.cpp and ggml | M6 | patterm-history | todo | Survives: M0.2 builds pinned llama.cpp v0.7.0 behind a Patterm FFI |
| `llama.cpp.LICENSE-jsonhpp` | 21 | Licence for nlohmann/json compiled into llama.cpp | M6 | patterm-history | todo | Survives if the pinned llama.cpp build still compiles it in |
| `lobe-icons.LICENSE` | 21 | Licence for Lobe Icons agent logos | M1 | resources/js | todo |  |
| `lru_map.LICENSE` | 21 | Licence for lru_map, a dependency of @pierre/diffs | M1 | resources/js | todo |  |
| `musl.COPYRIGHT` | 193 | Licence for musl linked into the static sidecar | M1 | patterm-host | todo | Survives only if Rust release binaries keep musl targets |
| `node-llama-cpp-binaries.LICENSE` | 21 | Licence for node-llama-cpp prebuilt binaries | dropped | — | todo | node-llama-cpp goes: PLAN workers become threads; M0.2 uses llama.cpp from Rust |
| `patchright-core.LICENSE` | 210 | Licence for patchright-core | dropped | — | todo | PLAN: browser_open drops patchright; agents get the CDP URL |
| `radix-icons-vue.LICENSE` | 21 | Licence for @radix-icons/vue | M1 | resources/js | todo |  |
| `rolldown.LICENSE` | 25 | Licence for Rolldown runtime helpers in renderer bundles | M1 | resources/js | todo | Vite build of the Vue client survives |
| `rolldown.THIRD-PARTY-LICENSE` | 32 | Rolldown runtime third-party licences | M1 | resources/js | todo |  |
| `rust-std.LICENSE-APACHE` | 176 | Rust standard library licence (Apache-2.0) | M1 | patterm-server | todo | Every Rust binary; workspace notices |
| `rust-std.LICENSE-MIT` | 25 | Rust standard library licence (MIT) | M1 | patterm-server | todo | Every Rust binary; workspace notices |
| `shadcn-ui.LICENSE` | 21 | Licence for shadcn/ui designs | M1 | resources/js | todo |  |
| `shadcn-vue.LICENSE` | 21 | Licence for copied shadcn-vue components | M1 | resources/js | todo |  |
| `simple-git.LICENSE` | 20 | Licence for simple-git, a dependency of node-llama-cpp | dropped | — | todo | Goes with node-llama-cpp (M0.2: llama.cpp from Rust) |
| `vaul-vue.LICENSE` | 21 | Licence for vaul-vue | M1 | resources/js | todo |  |
| `vue-devtools-api.LICENSE` | 21 | Licence for @vue/devtools-api (vue-router, vue-query) | M1 | resources/js | todo |  |

## `native/terminal-core/src/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `bin/patterm_mcp.rs` | 1715 | Native stdio MCP shim: socket client, catalogue refresh, core-tool filter | M3 | patterm-mcp-shim | partial | Moved to `crates/patterm-mcp-shim` (binary `patterm-mcp`); `CORE_TOOLS` shared from `patterm_protocol::mcp`. Windows named-pipe IPC carried for post-cutover Windows (PLAN Platforms) |
| `bin/patterm_mcp.rs` |  | Caller identity from PATTERM_MCP_IDENTITY env | M3 | patterm-mcp-shim | done | Reads `PATTERM_MCP_IDENTITY_FILE`, refusing a file readable by group or others; the env variable stays as a fallback. PLAN: PATTERM_MCP_IDENTITY_FILE (0600) instead of argv/env token (M0.7); Codex launch sites in M4 |
| `bin/patterm_mcp.rs` |  | --mcp-headers, --mcp-proxy-headers, --mcp-exec helpers | M7 | patterm-mcp-shim | done | Served by the socket ops above; the shim already sends them. |
| `bin/patterm_mcp.rs` |  | --mcp-bridge execs Node JS shim | M7 | patterm-mcp-shim | done | Native bridge in `bridge.rs`; `PATTERM_MCP_JS_SHIM` and `PATTERM_NODE` are no longer read. |
| `lifecycle_tests.rs` | 380 | Tests: terminal output, stop/close, exit retention, output benchmark | M2 | patterm-terminal | done | Carried in `crates/patterm-terminal`. |
| `main.rs` | 137 | Sidecar entry: stdio or --socket host mode, request dispatch | M2 | patterm-host | done | `patterm-terminal`'s `lib.rs` (`run_stdio`, `run_socket_host`); `patterm-host terminal --socket .. --host-id ..` runs the socket host. `host.handshake` answers with `role`. |
| `notify_scan.rs` | 446 | Capture OSC 9/777/99 notifications from raw PTY output | M2 | patterm-terminal | done | Feeds notification records (M4/M5). Carried in `crates/patterm-terminal`; notifications reach records in M4/M5. |
| `notify_scan_tests.rs` | 157 | Tests for the OSC notification scanner | M2 | patterm-terminal | done | Carried. |
| `process_cleanup.rs` | 296 | Linux subreaper and PTY descendant cleanup | M2 | patterm-host | done | Carried; `patterm-host` adopts PTY descendants (`adopt_descendants`). |
| `process_job.rs` | 44 | Windows kill-on-close job object for PTY descendants | after cutover | patterm-host | todo | cfg(windows); carried but not exercised until post-cutover Windows (PLAN Platforms) |
| `protocol.rs` | 53 | Host request/response types and binary frame writer | M2 | patterm-host | done | Damage frame v3 kept. Carried unchanged; damage frame v3 kept. |
| `scheduling_tests.rs` | 234 | Tests: frame deadlines, input queue ordering and bounds | M2 | patterm-terminal | done | Carried. |
| `socket.rs` | 1132 | Reconnectable terminal host over Unix socket or named pipe | M2 | patterm-host | done | Carried; the socket host behind `patterm-host`. Windows named pipes after cutover (PLAN Platforms). |
| `terminal.rs` | 2090 | TerminalManager: PTYs, alacritty state, input queue, damage frames, search, selection | M2 | patterm-terminal | done | Carry vendored alacritty_terminal patch and NOTICE (M1). Carried in `crates/patterm-terminal`. |
| `terminal_tests.rs` | 702 | Tests for terminal state, frames and encoding | M2 | patterm-terminal | done | Carried. |

## `database/migrations/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `2026_06_03_000001_create_initial_schema.ts` | 26 | Initial app.db migration; applies INITIAL_SCHEMA_SQL | dropped | — | todo | Fresh Rust migration set replaces the TS migrations (PLAN: "What the redesign changes" → Schema; M8 importer reads old DBs). Importer reads source schema at head, not this file. |
| `2026_06_03_000002_add_process_runtime_columns … 2026_06_08_000010_add_process_exit_metadata [9 files: 000002_add_process_runtime_columns, 000003_add_process_worktree_id, 000004_rebuild_task_artifacts_fts_scope, 000005_add_session_mcp_identity, 000006_add_process_activity, 000007_add_session_display_name, 000008_add_performance_indexes, 000009_add_task_description, 000010_add_process_exit_metadata]` | 202 | Process/session columns, task FTS rebuild, indexes, task description | dropped | — | todo | Fresh Rust migration set replaces the TS migrations (PLAN: "What the redesign changes" → Schema; M8 importer reads old DBs). Task FTS/columns later removed by 000017. |
| `2026_07_01_000011_add_conversation_history … 2026_07_03_000013_add_history_import_watermarks [3 files: 000011_add_conversation_history, 000012_add_history_import_lookup_indexes, 000013_add_history_import_watermarks]` | 211 | Legacy app.db conversation history tables, lookup indexes, watermarks | dropped | — | todo | Fresh Rust migration set replaces the TS migrations (PLAN: "What the redesign changes" → Schema; M8 importer reads old DBs). Six legacy tables are empty; DISPOSITION: drop if empty, importer refuses nonempty. conversation_import_sources is carried. |
| `2026_07_15_000014_create_app_artifacts_search_index … 2026_09_08_000017_remove_tasks [4 files: 000014_create_app_artifacts_search_index, 000015_add_task_identifiers, 000016_add_task_priority, 000017_remove_tasks]` | 153 | App artifacts FTS, task identifiers/priority, task removal | dropped | — | todo | Fresh Rust migration set replaces the TS migrations (PLAN: "What the redesign changes" → Schema; M8 importer reads old DBs). 000017 has beforeUp archiveBeforeTaskRemoval (TaskRemovalArchiveService); importer/M8 must preserve existing task-removal archives (DISPOSITION). |
| `2026_09_08_000018_add_auto_summaries … 2026_10_03_000030_add_process_turn_start [15 files: 000018_add_auto_summaries, 000018_add_project_context, 000019_add_session_title_override, 000020_add_runtime_timers, 000021_add_session_model, 000021_add_integrated_sessions, 000022_add_integrated_submissions, 000023_add_notifications, 000024_add_feed, 000025_add_mcp_servers, 000026_add_session_worktrees, 000027_add_session_service_tier, 000028_add_project_kind, 000029_add_cache_compaction, 000030_add_process_turn_start]` | 365 | Project context, timers, submissions, notifications, feed, MCP servers, session columns | dropped | — | todo | Fresh Rust migration set replaces the TS migrations (PLAN: "What the redesign changes" → Schema; M8 importer reads old DBs). Range includes both 000018 files and both 000021 files. Feed tables created here are dropped by 000034. |
| `2026_10_05_000031_add_assistant_inbox … 2026_10_07_000045_record_mcp_helper_cutover [15 files: 000031_add_assistant_inbox, 000032_add_integrated_held_prompts, 000033_add_harness_rate_limits, 000034_remove_feed, 000035_add_routines, 000036_add_routine_run_report, 000037_backfill_routine_run_reports, 000038_add_routine_run_at, 000039_add_project_logo, 000040_add_process_close_request, 000041_add_hosts, 000042_add_project_links, 000043_add_peer_messages, 000044_add_routine_remote_creator, 000045_record_mcp_helper_cutover]` | 348 | Inbox, held prompts, rate limits, feed removal, routines, hosts, peers, logos | dropped | — | todo | Fresh Rust migration set replaces the TS migrations (PLAN: "What the redesign changes" → Schema; M8 importer reads old DBs). 000037 is a data backfill of routine_runs.report (already applied in source data). 000045 inserts settings key mcp.helper_identity_cutover.v1 (DISPOSITION: settings transformed, unknown keys retained). |
| `2026_10_09_000046_add_assistant_memory … 2026_11_01_000060_add_assistant_bot [15 files: 000046_add_assistant_memory, 000047_add_auto_titles, 000048_add_summary_memory, 000049_add_context_revisions, 000050_add_auto_summary_usage, 000051_add_harness_rate_limit_readings, 000052_add_process_background_tasks, 000053_add_process_snooze, 000054_add_project_snooze, 000055_add_process_asking, 000056_clear_partial_summary_status, 000057_add_session_bot, 000058_add_session_secrets, 000059_add_bot_memory, 000060_add_assistant_bot]` | 332 | Memory, auto titles/summaries, context-revision triggers, snooze, bots, secrets | dropped | — | todo | Fresh Rust migration set replaces the TS migrations (PLAN: "What the redesign changes" → Schema; M8 importer reads old DBs). 000049 creates 36 context_revision_* triggers and projects.context_revision; Rust schema must recreate equivalent triggers (DISPOSITION: Rust creates own triggers). 000056 is a one-off data fix. |
| `2026_11_02_000061_share_memory … 2026_11_30_000073_add_rendered_figures [13 files: 000061_share_memory, 000062_add_process_status_label, 000063_add_opencode_pending_prompts, 000064_add_session_secret_expiry, 000065_add_process_goal_status, 000066_add_figure_templates, 000067_add_decisions, 000068_add_missing_performance_indexes, 000069_add_routine_delivery_bot, 000070_retire_tui_agents, 000071_add_session_runtime_state, 000072_add_mcp_code_mode, 000073_add_rendered_figures]` | 319 | Shared memory, labels, OpenCode prompts, figures, decisions, runtime_state, code mode | dropped | — | todo | Fresh Rust migration set replaces the TS migrations (PLAN: "What the redesign changes" → Schema; M8 importer reads old DBs). 000067 adds 2 more context_revision triggers on decisions. 000070 deletes rawpty harness rows/agents.interface.v1 setting. 000071 adds sessions.runtime_state but argv fallback remains (DISPOSITION: sessions transformed). |
| `index.ts` | 154 | Ordered registry of the 75 app.db migrations | dropped | — | todo | Fresh Rust migration set replaces the TS migrations (PLAN: "What the redesign changes" → Schema; M8 importer reads old DBs). Also read by DatabaseBackupService for the version ledger check; M1 backups use the Rust ledger instead. |

## `database/historyMigrations/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `2026_07_04_000001_create_conversation_history_schema … 2026_09_09_000004_index_history_search_rows [4 files: 000001_create_conversation_history_schema, 000002_create_history_search_index_state, 000003_remove_task_scope, 000004_index_history_search_rows]` | 264 | history.db base schema, index state, task-scope FTS rebuild, row map | dropped | — | dropped | Replaced by `crates/patterm-history/migrations/0001_history.sql`. Fresh Rust migration set replaces the TS migrations (PLAN: "What the redesign changes" → Schema; M8 importer reads old DBs). 000003 reuses TaskRemovalArchiveService (archive + removeTaskColumns). FTS layout replaced by compressed external-content FTS5 (PLAN M6/M0.9). |
| `2026_10_05_000005_create_conversation_usage … 2026_11_02_000012_add_usage_claude_session [8 files: 000005_create_conversation_usage, 000006_create_conversation_skill_uses, 000007_create_conversation_media, 000008_add_summary_prose, 000009_add_provider_rate_limit_readings, 000010_create_history_embeddings, 000011_add_conversation_session_title, 000012_add_usage_claude_session]` | 265 | Usage, skill uses, media, summary prose, rate readings, embeddings, titles | dropped | — | dropped | Replaced by `crates/patterm-history/migrations/0001_history.sql`. Fresh Rust migration set replaces the TS migrations (PLAN: "What the redesign changes" → Schema; M8 importer reads old DBs). 000010 creates 3 history_embedding_message_* triggers feeding history_embedding_queue; DISPOSITION: restore enqueue triggers after copy. |
| `index.ts` | 28 | Ordered registry of the 12 history.db migrations | dropped | — | dropped | Replaced by `crates/patterm-history/migrations/0001_history.sql`. Fresh Rust migration set replaces the TS migrations (PLAN: "What the redesign changes" → Schema; M8 importer reads old DBs). Also read by HistoryDatabaseService and DatabaseBackupService ledger check. |

## `database/schema/`

| Path | Lines | What it does | Milestone | Rust home | Status | Notes |
|---|---:|---|---|---|---|---|
| `initialSchema.ts` | 153 | INITIAL_SCHEMA_SQL: v1 app.db tables incl. tasks and task FTS | dropped | — | todo | Fresh Rust migration set replaces the TS migrations (PLAN: "What the redesign changes" → Schema; M8 importer reads old DBs). Only consumer is migration 000001. |

## Database tables

Every table, FTS shadow table and trigger that a migration, the initial schema or SQLite creates, with
the milestone that owns it in Rust and its M0.5 disposition (`spikes/m0-5-importer/DISPOSITION.md`).
Tables gone before today are listed for completeness.

| Database | Table | Created by | At head | Milestone | Disposition | Notes |
|---|---|---|---|---|---|---|
| app.db | `projects` | database/schema/initialSchema.ts via 2026_06_03_000001_create_initial_schema | yes | M1 | carried: Keep IDs, names, kind, paths, metadata and context revision epoch. | Later columns: 015 (identifier_key/next_task_number, dropped by 017), 028 kind, 039 logo, 049 context_revision, 054 snoozed_until. DISPOSITION cites 001, 028, 049 only. Rust: `2026_12_03_000002_create_projects_table` (M1); `snoozed_until` comes with project snooze (M5). |
| app.db | `tasks` | database/schema/initialSchema.ts via 2026_06_03_000001_create_initial_schema | dropped by 2026_09_08_000017_remove_tasks | — | n/a (gone before head; task-removal archives preserved per DISPOSITION prose) | Pre-head; archived by TaskRemovalArchiveService before drop. Expected absence from DISPOSITION. |
| app.db | `revisions` | database/schema/initialSchema.ts via 2026_06_03_000001_create_initial_schema | yes | M8 | dropped if empty: Archive any unexpected rows first. | No current SQL owner (verified: no app/ reads/writes). Importer-only check. |
| app.db | `task_comments` | database/schema/initialSchema.ts via 2026_06_03_000001_create_initial_schema | dropped by 2026_09_08_000017_remove_tasks | — | n/a (gone before head) | Expected absence from DISPOSITION. |
| app.db | `sessions` | database/schema/initialSchema.ts via 2026_06_03_000001_create_initial_schema | yes | M4 | transformed: Import structured runtime state and legacy fallback; retain exact native resume and session IDs, harness, model, role, bot/link and directory. | Columns from 005,007,018,019,021×2,027,047,057,071. DISPOSITION cites "001, 005, 057, 070–071" but 070 does not touch sessions (it deletes harness_installations rawpty rows and a setting). M5 session context reads it. |
| app.db | `processes` | database/schema/initialSchema.ts via 2026_06_03_000001_create_initial_schema | yes | M2 | transformed: Keep IDs, kind, owner and historical exit fields; retire live PID/socket references after Quit. Split true argv from packed harness state. | Columns from 002,003,006,010,018,029,030,040,047,048,052,053,055,062,065. DISPOSITION cites "001–003, 070–071" but neither 070 nor 071 alters processes (071 alters sessions.runtime_state). Rust: `2026_12_04_000001_create_processes_table` (M2) has the columns shells and commands use; later milestones add theirs (worktree_id M3, agent state M4, status_label_{id,set_at,set_by} M5 in `2026_12_06_000030`). |
| app.db | `worktrees` | database/schema/initialSchema.ts via 2026_06_03_000001_create_initial_schema | yes | M3 | carried: Keep IDs, paths, branch/base and Git state. Worktree directories stay in place. | 049 adds context_revision triggers; 017 drops task_id. |
| app.db | `issue_links` | database/schema/initialSchema.ts via 2026_06_03_000001_create_initial_schema | dropped by 2026_09_08_000017_remove_tasks | — | n/a (gone before head) | Expected absence from DISPOSITION. |
| app.db | `diff_snapshots` | database/schema/initialSchema.ts via 2026_06_03_000001_create_initial_schema | yes | M8 | dropped if empty: Current diffs use worktrees. Archive and account for nonempty rows before dropping. | 017 adds project_id. No current reader/writer; importer drop-if-empty check only. |
| app.db | `harness_installations` | database/schema/initialSchema.ts via 2026_06_03_000001_create_initial_schema | yes | M4 | dropped (rebuilt: regenerated, not copied): Rediscover installed harnesses on the same host; keep explicit overrides from settings. | 070 deletes rawpty rows. |
| app.db | `settings` | database/schema/initialSchema.ts via 2026_06_03_000001_create_initial_schema | yes | M1 | transformed: Decode known keys and retain unknowns losslessly. Reset derived search version and vault-seal any secret values. | Keys written by many milestones (045 cutover key, 014/017 search version, 070 agents.interface.v1 delete). Rust: `2026_12_03_000001_create_settings_table` (M1). |
| app.db | `timeline_events` | database/schema/initialSchema.ts via 2026_06_03_000001_create_initial_schema | yes | M2 | carried: Keep IDs, actor/target references, event timestamps and metadata. | First writers: RegisterProcessAction/ProcessLauncher via TimelineService; later milestones add event types. Rust: `2026_12_03_000003_create_timeline_events_table` (M1). Its `session_id`/`process_id` set-null are triggers added with `sessions` (M4) and `processes` (M2: `processes_timeline_unlink`). |
| app.db | `task_artifacts_fts` | database/schema/initialSchema.ts via 2026_06_03_000001_create_initial_schema; rebuilt by 2026_06_03_000004_rebuild_task_artifacts_fts_scope | dropped by 2026_09_08_000017_remove_tasks | — | n/a (gone before head) | FTS5 virtual. Expected absence from DISPOSITION. |
| app.db | `task_artifacts_fts_{config,content,data,docsize,idx}` | FTS5 shadow tables of task_artifacts_fts | dropped by 2026_09_08_000017_remove_tasks | — | n/a (gone before head) | Expected absence from DISPOSITION. |
| app.db | `migrations` | app/Database/Migrator.ts (ensureMigrationTable), not a migration | yes | M1 | dropped (rebuilt: regenerated, not copied): Start the Rust ledger and record the source schema in the import report. | 75 rows = 75 migration files (matches index.ts). Rust: Laravel's migrator creates it (M1). |
| app.db | `conversation_import_sources` | 2026_07_01_000011_add_conversation_history | yes | M6 | carried: Keep ID, provider, source kind and host-local path. Preserve generated source identity rules. | AgentHistorySourceService (M6) owns it; stays in app.db. Rust: `2026_12_06_000300`, same columns; M8 carries rows. |
| app.db | `conversation_import_batches` | 2026_07_01_000011_add_conversation_history | yes | M8 | dropped if empty: History DB replaces this table. | Legacy, empty; history.db holds the live copy. 017 back-fills project_id on conversations/batches. |
| app.db | `conversation_import_files` | 2026_07_01_000011_add_conversation_history | yes | M8 | dropped if empty: History DB replaces this table. | Legacy, empty; history.db holds the live copy. 017 back-fills project_id on conversations/batches. |
| app.db | `conversations` | 2026_07_01_000011_add_conversation_history | yes | M8 | dropped if empty: History DB replaces this table. | Legacy, empty; history.db holds the live copy. 017 back-fills project_id on conversations/batches. |
| app.db | `conversation_messages` | 2026_07_01_000011_add_conversation_history | yes | M8 | dropped if empty: History DB replaces this table. | Legacy, empty; history.db holds the live copy. 017 back-fills project_id on conversations/batches. |
| app.db | `conversation_deletions` | 2026_07_01_000011_add_conversation_history | yes | M8 | dropped if empty: History DB owns authoritative tombstones. Refuse or explicitly merge nonempty legacy data. | Legacy, empty; history.db holds the live copy. 017 back-fills project_id on conversations/batches. |
| app.db | `conversation_import_watermarks` | 2026_07_03_000013_add_history_import_watermarks | yes | M8 | dropped if empty: History DB replaces this table. | Legacy, empty; history.db holds the live copy. |
| app.db | `app_artifacts_fts` | 2026_07_15_000014_create_app_artifacts_search_index; dropped and recreated without task_id by 2026_09_08_000017_remove_tasks | yes | M5 | dropped (rebuilt: regenerated, not copied): Project sessions and timeline with existing fields, tokenizer and access rules. | FTS5 virtual; keyword search over app records. Rust: `2026_12_06_000031_create_app_artifacts_search_index`, rebuilt at startup. |
| app.db | `app_artifacts_fts_config` | FTS5 shadow of app_artifacts_fts (2026_09_08_000017_remove_tasks) | yes | M5 | dropped (rebuilt: regenerated, not copied): Generated from the fresh virtual table. |  |
| app.db | `app_artifacts_fts_content` | FTS5 shadow of app_artifacts_fts (2026_09_08_000017_remove_tasks) | yes | M5 | dropped (rebuilt: regenerated, not copied): Generated from the fresh virtual table. |  |
| app.db | `app_artifacts_fts_data` | FTS5 shadow of app_artifacts_fts (2026_09_08_000017_remove_tasks) | yes | M5 | dropped (rebuilt: regenerated, not copied): Generated from the fresh virtual table. |  |
| app.db | `app_artifacts_fts_docsize` | FTS5 shadow of app_artifacts_fts (2026_09_08_000017_remove_tasks) | yes | M5 | dropped (rebuilt: regenerated, not copied): Generated from the fresh virtual table. |  |
| app.db | `app_artifacts_fts_idx` | FTS5 shadow of app_artifacts_fts (2026_09_08_000017_remove_tasks) | yes | M5 | dropped (rebuilt: regenerated, not copied): Generated from the fresh virtual table. |  |
| app.db | `todos` | 2026_09_08_000018_add_auto_summaries | yes | M5 | carried: Keep IDs, status, revision, owner and ordering. | 049 adds context_revision triggers. |
| app.db | `todo_dependencies` | 2026_09_08_000018_add_auto_summaries | yes | M5 | carried: Keep edge IDs and dependency direction. | 049 adds context_revision triggers. |
| app.db | `todo_assignments` | 2026_09_08_000018_add_auto_summaries | yes | M5 | carried: Keep owners, relation IDs and session links. | 049 adds context_revision triggers. |
| app.db | `todo_leases` | 2026_09_08_000018_add_auto_summaries | yes | M5 | transformed: Keep expiry and ownership; reconcile ended owners with native lease semantics. | 049 adds context_revision triggers. |
| app.db | `scratchpads` | 2026_09_08_000018_add_auto_summaries | yes | M5 | carried: Keep IDs, content, dates and revisions. | 049 adds context_revision triggers. |
| app.db | `session_scratchpads` | 2026_09_08_000018_add_auto_summaries | yes | M5 | carried: Keep join identity and revision semantics. | 049 adds context_revision triggers. |
| app.db | `external_references` | 2026_09_08_000018_add_auto_summaries | yes | M5 | carried: Keep IDs, provider/resource metadata and URLs. | 049 adds context_revision triggers. |
| app.db | `todo_references` | 2026_09_08_000018_add_auto_summaries | yes | M5 | carried: Keep attachment identity and links. | 049 adds context_revision triggers. |
| app.db | `scratchpad_references` | 2026_09_08_000018_add_auto_summaries | yes | M5 | carried: Keep attachment identity and links. | 049 adds context_revision triggers. |
| app.db | `session_references` | 2026_09_08_000018_add_auto_summaries | yes | M5 | carried: Keep reference relationships. | 049 adds context_revision triggers. |
| app.db | `runtime_timers` | 2026_09_10_000020_add_runtime_timers | yes | M3 | transformed: Keep deadlines and host-qualified watches; reconcile stopped local activities and deliver overdue callbacks once. |  |
| app.db | `integrated_submissions` | 2026_09_22_000022_add_integrated_submissions | yes | M4 | transformed: Keep submission/idempotency and attachment metadata; settle interrupted deliveries without replaying ambiguous native sends. |  |
| app.db | `notifications` | 2026_09_30_000023_add_notifications | yes | M4 | carried: Keep read/delivery state, IDs and deduplication metadata. | Basic records in M4; triage/delivery M5. 054 adds held. |
| app.db | `push_subscriptions` | 2026_09_30_000023_add_notifications | yes | M5 | transformed: Carry endpoints, keys and delivery state; seal `auth` per row. Keep the VAPID pair. | Rust table 000660; M8 importer seals `auth` with the shared vault, carries the rest, and copies `push-vapid.json`. |
| app.db | `feed_threads` | 2026_09_30_000024_add_feed | dropped by 2026_10_05_000034_remove_feed | — | n/a (gone before head) | Expected absence from DISPOSITION. PLAN lists orphan feed-images/ dir as not copied. |
| app.db | `feed_posts` | 2026_09_30_000024_add_feed | dropped by 2026_10_05_000034_remove_feed | — | n/a (gone before head) | Expected absence from DISPOSITION. |
| app.db | `mcp_servers` | 2026_09_30_000025_add_mcp_servers | yes | M7 | transformed: Keep tools, URLs and IDs; vault-seal env, headers and client secret. | 072 adds delivery. External MCP hub. |
| app.db | `mcp_server_credentials` | 2026_09_30_000025_add_mcp_servers | yes | M7 | transformed: Seal tokens and any secret-bearing client/discovery state using stable server identity; preserve OAuth bindings without token rotation. |  |
| app.db | `session_worktrees` | 2026_10_01_000026_add_session_worktrees | yes | M3 | carried: Keep attachments and their worktree/session IDs. | worktree_create/link attach to caller session (M3); 049 context_revision triggers; M5 session context reads. |
| app.db | `assistant_inbox` | 2026_10_05_000031_add_assistant_inbox | yes | M7 | carried: Keep ordinary pending rows and terminal delivery identity with seq, ID, digest, timestamps, source process/scope and NULLs. An in-flight row with `digest_id` but no `delivered_at` is refused by strict preflight: TS's claim/ack boundary makes delivery ambiguous, so the importer neither drops nor requeues nor maps it. Rust 000600's `dispatch_started_at` stays NULL. The source `assistant_inbox` sqlite_sequence high-water is seeded explicitly, including an empty table or deleted high rows. A legacy `integrated_held_prompts` payload carrying `focusDigestId` is refused too. The same hard checks are re-run under the source lock when an authenticated Verified or Published staging/output is reused, before publication or swap; a nonzero source sequence must match the report’s Carry digest, equal counts and high-water expectation, while a zero sequence remains reusable. | AUTOINCREMENT seq (sqlite_sequence). 060 bot_id, 069 source_scope. |
| app.db | `integrated_held_prompts` | 2026_10_05_000032_add_integrated_held_prompts | yes | M4 | transformed: Keep prompt and delivery identity; reconcile stopped-runtime state, prevent accidental replay. | AUTOINCREMENT seq (sqlite_sequence). |
| app.db | `harness_rate_limits` | 2026_10_05_000033_add_harness_rate_limits | yes | M7 | carried: Keep latest limit readings until refreshed. | Usage. Rust: `2026_12_06_000301`, same columns; M8 carries rows. |
| app.db | `routines` | 2026_10_05_000035_add_routines | yes | M7 | carried: Keep schedule, TZ, next run, ownership, remote creator and delivery settings. | 038 run_at/worktree_id, 044 remote creator, 069 delivery_bot_id. DISPOSITION cites 035, 044, 069 (omits 038). Rust: `2026_12_06_000400_create_routines_tables`, same columns, so M8 copies rows unchanged. |
| app.db | `routine_runs` | 2026_10_05_000035_add_routines | yes | M7 | transformed: Keep reports and run IDs; settle interrupted runs with explicit recovery state. | 036 report, 037 backfill. Rust: `2026_12_06_000400_create_routines_tables`, same columns; the startup sweep settles interrupted runs. |
| app.db | `host_identity` | 2026_10_06_000041_add_hosts | yes | M7 | carried: Keep exact local host ID and peer identity. | Pairing. |
| app.db | `paired_hosts` | 2026_10_06_000041_add_hosts | yes | M7 | transformed: Keep remote host ID and URL; seal stable outbound credential bytes. | Pairing; credential sealed. |
| app.db | `peer_grants` | 2026_10_06_000041_add_hosts | yes | M7 | carried: Keep token hashes, grant IDs, revocations and remote host bindings. | Pairing. |
| app.db | `project_links` | 2026_10_06_000042_add_project_links | yes | M7 | carried: Keep local and remote IDs and scoped links. | Pairing. |
| app.db | `peer_messages` | 2026_10_06_000043_add_peer_messages | yes | M7 | carried: Keep IDs, relay states, metadata and host-scoped deduplication; reconcile pending sends. | Cross-host messaging. |
| app.db | `assistant_memory` | 2026_10_09_000046_add_assistant_memory | yes | M5 | carried: Keep IDs, revisions, replacement chains, authors, project labels and shared visibility. | 059 bot_id, 061 author/evidence columns. DISPOSITION cites 046, 061 (omits 059). Rust: `2026_12_06_000020`, the same columns (STRICT). |
| app.db | `auto_summary_enrollments` | 2026_10_12_000048_add_summary_memory | yes | M7 | carried: Keep opt-ins by session. | Auto summaries. Rust: `2026_12_06_000701_create_auto_summary_tables`, same columns (STRICT); M8 carries rows. |
| app.db | `auto_summary_memory` | 2026_10_12_000048_add_summary_memory | yes | M7 | carried: Keep stored memory and coverage/hash checkpoints. | Auto summaries. Rust: `2026_12_06_000701_create_auto_summary_tables`, same columns (STRICT); M8 carries rows. |
| app.db | `auto_summary_usage` | 2026_10_16_000050_add_auto_summary_usage | yes | M7 | carried: Preserve summary spend and timestamps. | Usage owns the table; Rust `2026_12_06_000301`, same columns; M8 carries rows. |
| app.db | `harness_rate_limit_readings` | 2026_10_16_000051_add_harness_rate_limit_readings | yes | M7 | carried: Keep historical quota observations. | Usage. Rust: `2026_12_06_000301`, same columns; M8 carries rows. |
| app.db | `session_secrets` | 2026_10_30_000058_add_session_secrets | yes | M7 | carried: Keep ciphertext, exact ID/AAD, scope, expiry and vault key. Verify Electron key unwrap separately. | 064 expires_at. Secrets vault. |
| app.db | `memory_review_marks` | 2026_11_02_000061_share_memory | yes | M5 | carried: Keep reviewed objects, timestamps and marks. | MemoryReviewService. Rust: `2026_12_06_000021`, the same columns (STRICT). |
| app.db | `opencode_pending_prompts` | 2026_11_04_000063_add_opencode_pending_prompts | yes | M4 | transformed: Keep prompt/native correlation, fingerprint and retry state; reconcile prior requests before replay. | Driver keeps tracked prompts in memory; `SessionSpec.tracked` and `OpenCodeEvent::Tracked` are the persistence seam. |
| app.db | `figure_templates` | 2026_11_10_000066_add_figure_templates | yes | M5 | carried: Keep template IDs and HTML/settings. | HTML figures. Rust: `2026_12_06_000040`, the same columns (STRICT). |
| app.db | `decisions` | 2026_11_16_000067_add_decisions | yes | M5 | carried: Keep IDs, project, revision and references. | Has own context_revision triggers. |
| app.db | `app_artifacts_fts_rows` | 2026_11_20_000068_add_missing_performance_indexes | yes | M5 | dropped (rebuilt: regenerated, not copied): Generate alongside the new FTS rowids. | Trigger-free FTS rowid map maintained by SearchService. Rust: `2026_12_06_000031`, kept by `search.rs`. |
| app.db | `mcp_tool_permissions` | 2026_11_29_000072_add_mcp_code_mode | yes | M3 | carried: Keep decisions and server/tool identity independent of delivery shim. | PLAN M3 applies saved policies; M7 extends to external servers. |
| app.db | `rendered_figures` | 2026_11_30_000073_add_rendered_figures | yes | M5 | carried: Keep content/hash and aliases; copy file-backed assets from manifest. | Rust: `2026_12_06_000041`, the same columns (STRICT). Image and video files keep TS's paths. |
| app.db | `sqlite_sequence` | SQLite (AUTOINCREMENT on migrations, 2026_10_05_000031_add_assistant_inbox, 2026_10_05_000032_add_integrated_held_prompts) | yes | M1 | dropped (rebuilt: regenerated, not copied): If retaining a numeric identity allocator, seed it at or above the source watermark. TS ledger counters can reset. | 3 rows = migrations, assistant_inbox, integrated_held_prompts. M8 seeds assistant_inbox from the source high-water, including empty/deleted high rows. |
| app.db | `sqlite_stat1` | SQLite (pragma optimize in DatabaseService) | yes | M1 | dropped (rebuilt: regenerated, not copied): Regenerate against new indexes. |  |
| app.db | `sqlite_schema` | SQLite | yes | M1 | dropped (rebuilt: regenerated, not copied): Declare fresh target tables, indexes and triggers. |  |
| app.db | `trigger: context_revision_<table>_{insert,update,delete} ×36` | 2026_10_15_000049_add_context_revisions | yes | M5 | n/a (DDL; Rust recreates) | Recreated: worktrees and session_worktrees in M3; the rest by `revision_triggers!` in `2026_12_06_000001`–`000003`. Not in DISPOSITION (triggers are not tables; it says the Rust schema creates its own). On 12 tables (todos, scratchpads, external_references, worktrees, todo_*, scratchpad_references, session_references, session_scratchpads, session_worktrees). DISPOSITION: Rust schema creates its own triggers; not listed per trigger. |
| app.db | `trigger: context_revision_decisions_{insert,update}` | 2026_11_16_000067_add_decisions | yes | M5 | n/a (DDL; Rust recreates) | Recreated in `2026_12_06_000004`. Not in DISPOSITION (see above). No delete trigger on decisions (unlike the 049 set). |
| history.db | `conversation_import_batches` | 2026_07_04_000001_create_conversation_history_schema | yes | M6 | transformed: Keep identity, counts and audit history. Settle interrupted running batches explicitly. | Done: copied with their counts; batches still marked running become `interrupted`, since the TS server is quit first, and the check fails if any stay running. 003 removes task_id. |
| history.db | `conversation_import_files` | 2026_07_04_000001_create_conversation_history_schema | yes | M6 | carried: Keep ID, provider/path uniqueness, parser version, status and mtime/hash metadata including retired/error rows. | Done: copied. |
| history.db | `conversations` | 2026_07_04_000001_create_conversation_history_schema | yes | M6 | carried: Keep IDs, provider identity, app-level links, metadata and both titles. Keep backing transcripts required for usage. | Done: copied with a fresh `doc_id` (FTS rowid, from 2^52) and a derived `search_metadata` column. 011 adds session_title. |
| history.db | `conversation_messages` | 2026_07_04_000001_create_conversation_history_schema | yes | M6 | carried: Keep IDs and sequence, nullable fields, tool summaries, already-redacted bytes and metadata. | Done: copied with a fresh `doc_id`; text, tool summaries and metadata zstd-compressed with a trained dictionary, every payload verified on import. |
| history.db | `conversation_deletions` | 2026_07_04_000001_create_conversation_history_schema | yes | M6 | carried: Keep tombstone ID, provider/external ID uniqueness, source provenance and timestamps. Apply before enabling watchers. | Done: copied. |
| history.db | `conversation_import_watermarks` | 2026_07_04_000001_create_conversation_history_schema | yes | M6 | carried: Keep identity and watermark state. Invalidate deliberately when Rust parser source/version semantics differ. | Done: copied; Rust parser invalidation is the adapters' job. |
| history.db | `conversation_history_fts` | 2026_07_04_000001_create_conversation_history_schema; recreated without task scope by 2026_09_08_000003_remove_task_scope | yes | M6 | dropped (rebuilt: regenerated, not copied): Derive from redacted conversations/messages. Keep title precedence, tokenizer, scope and snippet fields. | Done: external-content FTS5 over the `history_search_documents` view, built from the copied rows and integrity-checked. FTS5 virtual; PLAN M6 replaces with external-content FTS5 over compressed rows. |
| history.db | `conversation_history_fts_config` | FTS5 shadow of conversation_history_fts | yes | M6 | dropped (rebuilt: regenerated, not copied): Generated from the fresh virtual table. | Done: regenerated. _content disappears in the M0.9 external-content layout. |
| history.db | `conversation_history_fts_content` | FTS5 shadow of conversation_history_fts | yes | M6 | dropped (rebuilt: regenerated, not copied): Generated from the fresh virtual table. | Done: gone with external content. _content disappears in the M0.9 external-content layout. |
| history.db | `conversation_history_fts_data` | FTS5 shadow of conversation_history_fts | yes | M6 | dropped (rebuilt: regenerated, not copied): Generated from the fresh virtual table. | Done: regenerated. _content disappears in the M0.9 external-content layout. |
| history.db | `conversation_history_fts_docsize` | FTS5 shadow of conversation_history_fts | yes | M6 | dropped (rebuilt: regenerated, not copied): Generated from the fresh virtual table. | Done: regenerated. _content disappears in the M0.9 external-content layout. |
| history.db | `conversation_history_fts_idx` | FTS5 shadow of conversation_history_fts | yes | M6 | dropped (rebuilt: regenerated, not copied): Generated from the fresh virtual table. | Done: regenerated. _content disappears in the M0.9 external-content layout. |
| history.db | `previous_history_fts` | 2026_09_08_000003_remove_task_scope (rename of old FTS) | dropped by 2026_09_08_000003_remove_task_scope | — | n/a (gone before head) | Transient within one migration; plus its FTS5 shadows. Expected absence from DISPOSITION. |
| history.db | `conversation_history_index_state` | 2026_07_15_000002_create_history_search_index_state | yes | M6 | dropped (rebuilt: regenerated, not copied): Derive header/body signature, counts and project per successfully rebuilt conversation. | Done: dropped; the writer indexes in the same transaction as each row change, so there is no stale state to track. |
| history.db | `conversation_history_rows` | 2026_09_09_000004_index_history_search_rows | yes | M6 | dropped (rebuilt: regenerated, not copied): Regenerate mapping to destination FTS rowids. | Done: dropped; FTS rowids are the rows' own `doc_id`s. |
| history.db | `conversation_usage` | 2026_10_05_000005_create_conversation_usage | yes | M6 | carried: Keep model/provider, counters, Claude session links, subagent flags and nullable costs. | Done: copied. Written by history import (M6); read by UsageService/QuotaAttribution (M7). 012 claude_session_id. |
| history.db | `provider_rate_limits` | 2026_10_05_000005_create_conversation_usage | yes | M6 | carried: Keep current provider windows and reset timestamps. | Done: copied. Written by import (M6); read by usage (M7). |
| history.db | `conversation_skill_uses` | 2026_10_05_000006_create_conversation_skill_uses | yes | M6 | carried: Keep attribution and subagent flag. | Done: copied. Read by usage (M7). |
| history.db | `conversation_media` | 2026_10_10_000007_create_conversation_media | yes | M6 | carried: Keep conversation, message seq, locator, path, SHA256 and MIME/length. Validate stored and native media access. | Done: copied; the media service is left. |
| history.db | `summary_prose_sources` | 2026_10_12_000008_add_summary_prose | yes | M6 | carried: Keep revision, content hash and totals with the prose rows. | Done: copied. Written by import via SummaryProseIndex; read by auto summaries (M7). |
| history.db | `summary_prose` | 2026_10_12_000008_add_summary_prose | yes | M6 | carried: Keep message anchors and summary coverage hashes unless rebuild parity is verified. | Done: copied. Same; 011 adds idx_summary_prose_message. |
| history.db | `provider_rate_limit_readings` | 2026_10_16_000009_add_provider_rate_limit_readings | yes | M6 | carried: Keep quota observation history. | Done: copied. Written by import; read by usage (M7). |
| history.db | `history_embedding_queue` | 2026_10_19_000010_create_history_embeddings | yes | M6 | transformed: Keep pending generations and backoff. Restore runtime enqueue triggers after copy; reconcile missing/stale work. | Done: source queue recopied after messages (the triggers refill it during the copy); `Writer::reconcile_embeddings` queues stale work. Queue fed by 3 message triggers. |
| history.db | `history_embedding_vectors` | 2026_10_19_000010_create_history_embeddings | yes | M6 | carried: Keep composite key and exact blob encoding when compatible. Keep reusable queued cache; prune unreferenced vectors only once queue is safe. | Done: whole table copied; a bucket sample copies only referenced vectors. |
| history.db | `history_embedding_passages` | 2026_10_19_000010_create_history_embeddings | yes | M6 | carried: Keep message/conversation FKs and model/hash/chunk/seq. Publish against compatible vectors only. | Done: copied. |
| history.db | `history_embedding_state` | 2026_10_19_000010_create_history_embeddings | yes | M6 | carried: Keep published state only if model parity and relationships validate; otherwise queue replacements. | Done: copied. |
| history.db | `trigger: history_embedding_message_{insert,delete,update}` | 2026_10_19_000010_create_history_embeddings | yes | M6 | n/a (DDL; Rust recreates) | Done: recreated in the Rust migration. Not listed as its own row; DISPOSITION asks to restore after copy (history_embedding_queue row). |
| history.db | `migrations` | app/Database/Migrator.ts via HistoryDatabaseService | yes | M6 | dropped (rebuilt: regenerated, not copied): Start Rust ledger and record source schema separately. | Done: SQLx `_sqlx_migrations` ledger; the source schema is not recorded. 12 rows = 12 history migrations. |
| history.db | `sqlite_sequence` | SQLite (AUTOINCREMENT on migrations) | yes | M6 | dropped (rebuilt: regenerated, not copied): If retaining a numeric identity allocator, seed it at or above the source watermark. TS ledger counters can reset. | Done: regenerated; header doc IDs are seeded at 2^52. |
| history.db | `sqlite_stat1` | SQLite (pragma optimize in HistoryDatabaseService) | yes | M6 | dropped (rebuilt: regenerated, not copied): Regenerate against new indexes. | Done: `pragma optimize` on close. |
| history.db | `sqlite_schema` | SQLite | yes | M6 | dropped (rebuilt: regenerated, not copied): Declare fresh target tables, indexes and triggers. | Done: fresh schema. |

## Agent-facing MCP tools

All 117 public tools in the registry (`createMcpRegistry` plus the `register*` functions `App.ts` calls), dumped
from the code, with the milestone that implements each. Core tools land with their services (PLAN M3).
"Scoped" tools are hidden from callers whose role can't use them.

| Tool | Namespace | Scoped | Milestone |
|---|---|---|---|
| `agent_request_reply` | cli.coordination | yes | M4 |
| `assistant_focus` | assistant |  | M7 |
| `assistant_focus_set` | assistant |  | M7 |
| `assistant_memory_read` | assistant.memory | yes | M5 |
| `assistant_memory_search` | assistant.memory | yes | M5 |
| `assistant_memory_write` | assistant.memory | yes | M5 |
| `assistant_overview` | assistant |  | M7 |
| `assistant_project_create` | assistant.project | yes | M7 |
| `assistant_project_list` | assistant.project | yes | M7 |
| `assistant_project_rename` | assistant.project | yes | M7 |
| `browser_fill_secret` | browser |  | M7 |
| `browser_open` | browser |  | M7 |
| `browser_request_help` | browser |  | M7 |
| `close_process` | cli.process |  | M3 |
| `diff_current` | diff |  | M3 |
| `diff_file` | diff |  | M3 |
| `discord_reply` | bots | yes | M7 |
| `execute` | meta | yes | M3 |
| `get_conversation_output` | cli.process |  | M4 |
| `get_process_output` | cli.process |  | M3 |
| `get_process_ports` | cli.process |  | M3 |
| `get_process_status` | cli.process |  | M3 |
| `get_project_status` | cli.project |  | M3 |
| `harness_list` | harness |  | M4 |
| `harness_models` | harness |  | M4 |
| `harness_presets` | harness |  | M4 |
| `help` | meta |  | M3 |
| `history_get` | history |  | M6 |
| `history_list` | history |  | M6 |
| `host_read` | cli.hosts |  | M7 |
| `html_preview` | cli.ui | yes | M7 |
| `html_render` | cli.ui | yes | M5 |
| `list_decisions` | decision |  | M5 |
| `list_processes` | cli.process |  | M3 |
| `memory_review_activity` | assistant.memory | yes | M5 |
| `memory_review_checkpoint` | assistant.memory | yes | M5 |
| `notification_list` | notification |  | M4 |
| `notify_user` | cli.coordination |  | M4 |
| `parent_request_reply` | cli.coordination | yes | M4 |
| `reference_attach` | reference |  | M5 |
| `reference_detach` | reference |  | M5 |
| `reference_list` | reference |  | M5 |
| `reference_update` | reference |  | M5 |
| `rename_process` | cli.process |  | M3 |
| `report_to_parent` | cli.coordination |  | M3 |
| `request_close` | cli.coordination |  | M4 |
| `restart_process` | cli.process |  | M3 |
| `routine_create` | routine |  | M7 |
| `routine_delete` | routine |  | M7 |
| `routine_get` | routine |  | M7 |
| `routine_list` | routine |  | M7 |
| `routine_log` | routine |  | M7 |
| `routine_run` | routine |  | M7 |
| `routine_run_now` | routine |  | M7 |
| `routine_runs` | routine |  | M7 |
| `routine_schedule_once` | routine |  | M7 |
| `routine_update` | routine |  | M7 |
| `scratchpad_append` | scratchpad |  | M5 |
| `scratchpad_attach` | scratchpad |  | M5 |
| `scratchpad_create` | scratchpad |  | M5 |
| `scratchpad_delete` | scratchpad |  | M5 |
| `scratchpad_detach` | scratchpad |  | M5 |
| `scratchpad_get` | scratchpad |  | M5 |
| `scratchpad_list` | scratchpad |  | M5 |
| `scratchpad_update` | scratchpad |  | M5 |
| `search` | search |  | M5 |
| `search_conversation_history` | cli.history |  | M6 |
| `search_output` | cli.process |  | M3 |
| `secret_list` | secrets |  | M7 |
| `secret_request` | secrets |  | M7 |
| `secret_run` | secrets |  | M7 |
| `secret_write` | secrets |  | M7 |
| `send_input` | cli.process |  | M3 |
| `send_message` | cli.coordination |  | M3 |
| `session_context` | session |  | M3 |
| `session_rename` | session |  | M5 |
| `spawn_agent` | cli.process |  | M4 |
| `spawn_process` | cli.process |  | M3 |
| `status_label_create` | session |  | M5 |
| `status_label_list` | session |  | M5 |
| `status_set` | session |  | M5 |
| `stay_quiet` | cli.coordination | yes | M7 |
| `stop_process` | cli.process |  | M3 |
| `store_decision` | decision |  | M5 |
| `template_get` | cli.ui | yes | M5 |
| `template_list` | cli.ui | yes | M5 |
| `template_publish` | cli.ui | yes | M5 |
| `timer_cancel` | cli.timer |  | M3 |
| `timer_fire_when_idle_all` | cli.timer |  | M3 |
| `timer_fire_when_idle_any` | cli.timer |  | M3 |
| `timer_fire_when_reported_all` | cli.timer |  | M3 |
| `timer_fire_when_reported_any` | cli.timer |  | M3 |
| `timer_list` | cli.timer |  | M3 |
| `timer_pause` | cli.timer |  | M3 |
| `timer_resume` | cli.timer |  | M3 |
| `timer_set` | cli.timer |  | M3 |
| `todo_assign` | todo |  | M5 |
| `todo_create` | todo |  | M5 |
| `todo_delete` | todo |  | M5 |
| `todo_dependency_add` | todo |  | M5 |
| `todo_dependency_remove` | todo |  | M5 |
| `todo_get` | todo |  | M5 |
| `todo_lease_acquire` | todo |  | M5 |
| `todo_lease_release` | todo |  | M5 |
| `todo_lease_renew` | todo |  | M5 |
| `todo_list` | todo |  | M5 |
| `todo_unassign` | todo |  | M5 |
| `todo_update` | todo |  | M5 |
| `usage_summary` | usage | yes | M7 |
| `wait_for_pattern` | cli.process |  | M3 |
| `whoami` | cli.meta |  | M3 |
| `worktree_abandon` | worktree |  | M3 |
| `worktree_attach` | worktree |  | M3 |
| `worktree_create` | worktree |  | M3 |
| `worktree_detach` | worktree |  | M3 |
| `worktree_link` | worktree |  | M3 |
| `worktree_list` | worktree |  | M3 |

Per milestone: M3 36, M4 10, M5 40, M6 3, M7 28.

## Browser tools

Every tool in `BROWSER_TOOLS` (B) and `INTEGRATED_CONTROL_TOOLS` (C) in `app/Http/BrowserTools.ts`, 185 in all,
with the milestone whose typed client API replaces it. C tools are control-gated in one place (PLAN
"What the redesign changes", Write control).

| Tool | Set | Agent-facing | Milestone |
|---|---|---|---|
| `agent_snooze` | B |  | M5 |
| `agent_snooze_reminder_dismiss` | B |  | M5 |
| `agent_unsnooze` | B |  | M5 |
| `auto_summary_control` | B |  | M7 |
| `bot_discord_status` | B |  | M7 |
| `bot_discord_token_set` | B |  | M7 |
| `bot_restart` | C |  | M7 |
| `bot_set_focus_mode` | B |  | M7 |
| `bot_start` | B |  | M7 |
| `bot_state` | B |  | M7 |
| `bot_voice_start` | B |  | M7 |
| `bot_voice_stop` | B |  | M7 |
| `browser_frame` | B |  | M7 |
| `browser_help_decline` | C |  | M7 |
| `browser_help_done` | C |  | M7 |
| `browser_input` | C |  | M7 |
| `browser_navigate` | C |  | M7 |
| `browser_select_tab` | C |  | M7 |
| `browser_state` | B |  | M7 |
| `close_process` | B | yes | M3 |
| `close_request_answer` | B |  | M4 |
| `diff_current` | B | yes | M3 |
| `diff_file` | B | yes | M3 |
| `figure_get` | B |  | M5 |
| `figure_template_page` | B |  | M5 |
| `fs_directories` | B |  | M1 |
| `harness_discover` | B |  | M4 |
| `harness_launch` | B |  | M4 |
| `harness_list` | B | yes | M4 |
| `harness_models` | B | yes | M4 |
| `harness_models_refresh` | B |  | M4 |
| `harness_presets` | B | yes | M4 |
| `history_delete` | B |  | M6 |
| `history_families` | B |  | M6 |
| `history_get` | B | yes | M6 |
| `history_import` | B |  | M6 |
| `history_import_status` | B |  | M6 |
| `history_list` | B | yes | M6 |
| `history_reset_imports` | B |  | M6 |
| `history_resume` | B |  | M6 |
| `history_search` | B |  | M6 |
| `hosts_code_cancel` | B |  | M7 |
| `hosts_code_create` | B |  | M7 |
| `hosts_get` | B |  | M7 |
| `hosts_link` | B |  | M7 |
| `hosts_pair` | B |  | M7 |
| `hosts_projects` | B |  | M7 |
| `hosts_rename` | B |  | M7 |
| `hosts_show_agents` | B |  | M7 |
| `hosts_unlink` | B |  | M7 |
| `hosts_unpair` | B |  | M7 |
| `integrated_command` | B+C |  | M4 |
| `integrated_configure` | B+C |  | M4 |
| `integrated_controls` | B |  | M4 |
| `integrated_delivery` | B |  | M4 |
| `integrated_files_search` | B |  | M4 |
| `integrated_form_reply` | B+C |  | M4 |
| `integrated_get` | B |  | M4 |
| `integrated_goal` | B+C |  | M4 |
| `integrated_history` | B |  | M4 |
| `integrated_image` | B |  | M4 |
| `integrated_interrupt` | B+C |  | M4 |
| `integrated_new` | B+C |  | M4 |
| `integrated_permission_reply` | B+C |  | M4 |
| `integrated_question_reply` | B+C |  | M4 |
| `integrated_queue_update` | B+C |  | M4 |
| `integrated_restart` | C |  | M4 |
| `integrated_send` | B+C |  | M4 |
| `integrated_task_output` | B |  | M4 |
| `integrated_task_stop` | B+C |  | M4 |
| `list_decisions` | B | yes | M5 |
| `mcp_callback_paste` | B |  | M7 |
| `mcp_servers_delete` | B |  | M7 |
| `mcp_servers_import` | B |  | M7 |
| `mcp_servers_list` | B |  | M7 |
| `mcp_servers_save` | B |  | M7 |
| `mcp_servers_signin_cancel` | B |  | M7 |
| `mcp_servers_signin_complete` | B |  | M7 |
| `mcp_servers_signin_start` | B |  | M7 |
| `mcp_servers_signout` | B |  | M7 |
| `mcp_servers_test` | B |  | M7 |
| `mcp_tool_permissions_list` | B |  | M3 |
| `mcp_tool_permissions_set` | B |  | M3 |
| `media_get` | B |  | M6 |
| `media_list` | B |  | M6 |
| `notifications_test` | B |  | M5 |
| `onboarding_status` | B |  | M5 |
| `onboarding_update` | B |  | M5 |
| `opencode_service_restart` | B |  | M4 |
| `process_create` | B |  | M2 |
| `process_restart` | B |  | M2 |
| `process_status_set` | B |  | M5 |
| `project_create` | B |  | M1 |
| `project_get` | B |  | M1 |
| `project_list` | B |  | M1 |
| `project_logo_candidates` | B |  | M1 |
| `project_remove` | B |  | M1 |
| `project_rename` | B |  | M1 |
| `project_set_logo` | B |  | M1 |
| `project_snooze` | B |  | M5 |
| `project_wake` | B |  | M5 |
| `reference_attach` | B | yes | M5 |
| `reference_detach` | B | yes | M5 |
| `reference_list` | B | yes | M5 |
| `reference_update` | B | yes | M5 |
| `rename_process` | B | yes | M3 |
| `routine_create` | B | yes | M7 |
| `routine_delete` | B | yes | M7 |
| `routine_get` | B | yes | M7 |
| `routine_list` | B | yes | M7 |
| `routine_log` | B | yes | M7 |
| `routine_run` | B | yes | M7 |
| `routine_run_now` | B | yes | M7 |
| `routine_runs` | B | yes | M7 |
| `routine_update` | B | yes | M7 |
| `scratchpad_append` | B | yes | M5 |
| `scratchpad_attach` | B | yes | M5 |
| `scratchpad_create` | B | yes | M5 |
| `scratchpad_delete` | B | yes | M5 |
| `scratchpad_detach` | B | yes | M5 |
| `scratchpad_get` | B | yes | M5 |
| `scratchpad_list` | B | yes | M5 |
| `scratchpad_update` | B | yes | M5 |
| `search` | B | yes | M5 |
| `secret_remove` | C |  | M7 |
| `secret_save` | C |  | M7 |
| `secret_session_list` | B |  | M7 |
| `session_context` | B | yes | M3 |
| `settings_bots_get` | B |  | M7 |
| `settings_bots_update` | B |  | M7 |
| `settings_figure_templates` | B |  | M5 |
| `settings_figures_get` | B |  | M5 |
| `settings_figures_update` | B |  | M5 |
| `settings_harness_presets_get` | B |  | M4 |
| `settings_harness_presets_update` | B |  | M4 |
| `settings_idle_compaction_get` | B |  | M4 |
| `settings_idle_compaction_update` | B |  | M4 |
| `settings_notifications_get` | B |  | M5 |
| `settings_notifications_update` | B |  | M5 |
| `settings_semantic_search_cancel_install` | B |  | M6 |
| `settings_semantic_search_get` | B |  | M6 |
| `settings_semantic_search_install` | B |  | M6 |
| `settings_semantic_search_rebuild` | B |  | M6 |
| `settings_semantic_search_remove` | B |  | M6 |
| `settings_semantic_search_update` | B |  | M6 |
| `settings_status_label_delete` | B |  | M5 |
| `settings_status_label_save` | B |  | M5 |
| `settings_status_labels_get` | B |  | M5 |
| `settings_summaries_get` | B |  | M7 |
| `settings_summaries_test` | B |  | M7 |
| `settings_summaries_update` | B |  | M7 |
| `settings_tab_layout_get` | B |  | M5 |
| `settings_tab_layout_save` | B |  | M5 |
| `settings_telemetry_get` | B |  | M7 |
| `settings_telemetry_update` | B |  | M7 |
| `settings_updates_apply` | B |  | M7 |
| `settings_updates_check` | B |  | M7 |
| `settings_updates_get` | B |  | M7 |
| `settings_updates_update` | B |  | M7 |
| `settings_usage_plans_get` | B |  | M7 |
| `settings_usage_plans_update` | B |  | M7 |
| `stop_process` | B | yes | M3 |
| `store_decision` | B | yes | M5 |
| `telemetry_feedback` | B |  | M7 |
| `telemetry_record` | B |  | M7 |
| `todo_assign` | B | yes | M5 |
| `todo_create` | B | yes | M5 |
| `todo_delete` | B | yes | M5 |
| `todo_dependency_add` | B | yes | M5 |
| `todo_dependency_remove` | B | yes | M5 |
| `todo_get` | B | yes | M5 |
| `todo_lease_acquire` | B | yes | M5 |
| `todo_lease_release` | B | yes | M5 |
| `todo_lease_renew` | B | yes | M5 |
| `todo_lease_revoke` | B |  | M5 |
| `todo_list` | B | yes | M5 |
| `todo_unassign` | B | yes | M5 |
| `todo_update` | B | yes | M5 |
| `usage_summary` | B | yes | M7 |
| `worktree_abandon` | B | yes | M3 |
| `worktree_attach` | B | yes | M3 |
| `worktree_create` | B | yes | M3 |
| `worktree_detach` | B | yes | M3 |
| `worktree_link` | B | yes | M3 |
| `worktree_list` | B | yes | M3 |

Per milestone: M1 8, M2 2, M3 14, M4 31, M5 49, M6 17, M7 64.

## Hidden tools outside the browser sets

Internal tools called by Patterm itself (IPC, the desktop window, routines and wiring), not by
agents or the browser. They become internal calls or client API in the same milestone.

| Tool | Namespace | Milestone |
|---|---|---|
| `harness_preset_create` | harness | M4 |
| `harness_preset_delete` | harness | M4 |
| `harness_preset_update` | harness | M4 |
| `history_configure` | history | M6 |
| `history_sources` | history | M6 |
| `integrated_restart_all` | integrated | M4 |
| `process_update` | process | M2 |
| `terminal_process_input` | terminal.process | M2 |
| `terminal_process_output` | terminal.process | M2 |
| `terminal_process_scroll` | terminal.process | M2 |
| `terminal_process_search` | terminal.process | M2 |
| `terminal_process_select` | terminal.process | M2 |
| `terminal_process_selection_text` | terminal.process | M2 |
| `terminal_process_spawn` | terminal.process | M2 |
