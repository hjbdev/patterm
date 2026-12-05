//! What a paired host's owner UI may run on this host: the default-deny
//! tables for `client.api`, `client.socket` and `client.tool`
//! (`docs/rust-rewrite/PEER-V3.md`, "Owner UI plane").
//!
//! They are ported from the TypeScript server, each entry naming where it
//! came from:
//! - `RELAY_CHANNELS` (`app/Services/RemoteClientService.ts`): the UI
//!   requests that may name a paired host's records;
//! - the peer `allowedTools` (`app/App.ts`): `BROWSER_TOOLS` minus `hosts_*`,
//!   plus `timer_cancel`, `timer_pause`, `timer_resume`,
//!   `integrated_restart`, `bot_restart`, `secret_save` and
//!   `secret_remove`.
//!
//! Each maps to the Rust route, socket operation or seam that replaced it.
//! A route, operation or tool missing from these tables is refused with 403,
//! on both hosts: the originating host doesn't send it and the executing
//! host doesn't run it. [`NEVER`] lists what is left out on purpose.

/// An HTTP route a paired host may call, as `client.api`. Paths are
/// written as the router has them; `{name}` is one path segment.
pub struct Route {
    pub method: &'static str,
    pub path: &'static str,
    /// The TypeScript channel or tool it replaced.
    pub origin: &'static str,
}

const fn route(method: &'static str, path: &'static str, origin: &'static str) -> Route {
    Route {
        method,
        path,
        origin,
    }
}

/// `client.api`, default-deny.
pub const ROUTES: &[Route] = &[
    // RELAY_CHANNELS.
    route("GET", "/api/workbench/record", "patterm:workbench:record"),
    route("POST", "/api/timers", "patterm:timers:set"),
    // BROWSER_TOOLS: processes.
    route("POST", "/api/processes", "process_create"),
    route(
        "PUT",
        "/api/processes/{process}",
        "process_restart (edit and restart)",
    ),
    route("PUT", "/api/processes/{process}/name", "rename_process"),
    route(
        "POST",
        "/api/processes/{process}/restart",
        "process_restart",
    ),
    route("POST", "/api/processes/{process}/stop", "stop_process"),
    route("POST", "/api/processes/{process}/close", "close_process"),
    route(
        "PUT",
        "/api/processes/{process}/status-label",
        "process_status_set",
    ),
    // BROWSER_TOOLS: SECRET_VIEW_TOOLS and BROWSER_VIEW_TOOLS.
    route(
        "GET",
        "/api/processes/{process}/secrets",
        "secret_session_list",
    ),
    route("GET", "/api/browser/{process}/state", "browser_state"),
    route("GET", "/api/browser/{process}/frame", "browser_frame"),
    // BROWSER_TOOLS: projects.
    route("GET", "/api/projects", "project_list"),
    route("POST", "/api/projects", "project_create"),
    route("PUT", "/api/projects/{project}/name", "project_rename"),
    route(
        "GET",
        "/api/projects/{project}/logo-candidates",
        "project_logo_candidates",
    ),
    route("PUT", "/api/projects/{project}/logo", "project_set_logo"),
    route("DELETE", "/api/projects/{project}", "project_remove"),
    route("GET", "/api/directories", "fs_directories"),
    // BROWSER_TOOLS: contextSchemas, the project context tools. The
    // executing host checks `{operation}` against its own list.
    route(
        "POST",
        "/api/projects/{project}/context/{operation}",
        "contextSchemas (todo_*, scratchpad_*, reference_*, worktree_attach/detach, session_context, store_decision, list_decisions)",
    ),
    // BROWSER_TOOLS: worktrees and diffs.
    route("GET", "/api/projects/{project}/worktrees", "worktree_list"),
    route(
        "POST",
        "/api/projects/{project}/worktrees",
        "worktree_create",
    ),
    route(
        "POST",
        "/api/projects/{project}/worktrees/link",
        "worktree_link",
    ),
    route("DELETE", "/api/worktrees/{worktree}", "worktree_abandon"),
    route("GET", "/api/worktrees/{worktree}/diff", "diff_current"),
    route("GET", "/api/worktrees/{worktree}/diff/file", "diff_file"),
    // Owner history: a linked project's picker rows and resume. Imports,
    // resets, deletes, sources and settings stay local.
    route("GET", "/api/projects/{project}/history", "history_list"),
    route(
        "GET",
        "/api/projects/{project}/history/search",
        "history_search",
    ),
    route("POST", "/api/history/resume", "history_resume"),
    // The history page's read-only paths.
    route(
        "GET",
        "/api/projects/{project}/history/families",
        "history_families",
    ),
    route(
        "GET",
        "/api/history/conversations/{conversation}",
        "history_get",
    ),
    route("GET", "/api/projects/{project}/media", "media_list"),
    route("GET", "/api/projects/{project}/media/{sha256}", "media_get"),
    // BROWSER_TOOLS: Integrated agent reads and a new agent in a linked
    // project, and the answer to a close request.
    route("POST", "/api/agents", "harness_launch"),
    route(
        "GET",
        "/api/agents/{process}/conversation",
        "integrated_get, integrated_controls",
    ),
    route("GET", "/api/agents/{process}/older", "integrated_history"),
    route(
        "GET",
        "/api/agents/{process}/delivery",
        "integrated_delivery",
    ),
    route(
        "GET",
        "/api/agents/{process}/tasks/{task}/output",
        "integrated_task_output",
    ),
    route(
        "GET",
        "/api/agents/{process}/files",
        "integrated_files_search",
    ),
    route(
        "POST",
        "/api/processes/{process}/close-request",
        "close_request_answer",
    ),
    // BROWSER_TOOLS: search.
    route("GET", "/api/search", "search"),
    // BROWSER_TOOLS: figures.
    route("GET", "/api/settings/figures", "settings_figures_get"),
    route("PUT", "/api/settings/figures", "settings_figures_update"),
    route(
        "GET",
        "/api/settings/figure-templates",
        "settings_figure_templates",
    ),
    route("GET", "/api/figure-templates/page", "figure_template_page"),
    route("GET", "/api/figures/{sha256}", "figure_get"),
    // BROWSER_TOOLS via patterm:mcp:call: the hidden integrated_image tool,
    // with `sha256` in ID_KEYS. Stored transcript images and a figure's
    // images (the Rust browser reads both here), at most 10 MiB, so the
    // base64 reply fits a frame.
    route("GET", "/api/transcript-images/{sha256}", "integrated_image"),
    // BROWSER_TOOLS: harnesses and presets, reached by `?host=`.
    route("GET", "/api/harnesses", "harness_list"),
    route("POST", "/api/harnesses/discover", "harness_discover"),
    route("GET", "/api/harnesses/models", "harness_models"),
    route(
        "POST",
        "/api/harnesses/models/refresh",
        "harness_models_refresh",
    ),
    route(
        "GET",
        "/api/settings/harness-presets",
        "harness_presets, settings_harness_presets_get",
    ),
    route(
        "PUT",
        "/api/settings/harness-presets",
        "settings_harness_presets_update",
    ),
    route(
        "POST",
        "/api/harnesses/opencode/restart",
        "opencode_service_restart",
    ),
    route(
        "GET",
        "/api/settings/idle-compaction",
        "settings_idle_compaction_get",
    ),
    route(
        "PUT",
        "/api/settings/idle-compaction",
        "settings_idle_compaction_update",
    ),
    // BROWSER_TOOLS: bots.
    route("GET", "/api/settings/bots", "settings_bots_get"),
    route("PUT", "/api/settings/bots", "settings_bots_update"),
    route("GET", "/api/bots/{bot}/state", "bot_state"),
    route("POST", "/api/bots/{bot}/start", "bot_start"),
    // BROWSER_TOOLS: DISCORD_TOOLS. A paired host's bot saves and reads its
    // own token there; the token never crosses.
    route("GET", "/api/bots/{bot}/discord", "bot_discord_status"),
    route(
        "PUT",
        "/api/bots/{bot}/discord/token",
        "bot_discord_token_set",
    ),
    // BROWSER_TOOLS: routines, reached by `?host=`.
    route("GET", "/api/routines", "routine_list"),
    route("POST", "/api/routines", "routine_create"),
    route("PUT", "/api/routines/{routine}", "routine_update"),
    route("DELETE", "/api/routines/{routine}", "routine_delete"),
    route("POST", "/api/routines/{routine}/run", "routine_run_now"),
    route("GET", "/api/routines/{routine}/runs", "routine_runs"),
    route("GET", "/api/routine-runs", "routine_log"),
    route("GET", "/api/routine-runs/{run}", "routine_run"),
    // BROWSER_TOOLS: status labels.
    route(
        "GET",
        "/api/settings/status-labels",
        "settings_status_labels_get",
    ),
    route(
        "POST",
        "/api/settings/status-labels",
        "settings_status_label_save",
    ),
    route(
        "DELETE",
        "/api/settings/status-labels/{label}",
        "settings_status_label_delete",
    ),
    // BROWSER_TOOLS: MCP_SERVER_TOOLS. Configuration reaches paired hosts as
    // it did on a TypeScript server (PEER-V3: excluding it would be a
    // product change).
    route("GET", "/api/mcp-servers", "mcp_servers_list"),
    route("POST", "/api/mcp-servers", "mcp_servers_save"),
    route("POST", "/api/mcp-servers/import", "mcp_servers_import"),
    route("DELETE", "/api/mcp-servers/{server}", "mcp_servers_delete"),
    route("POST", "/api/mcp-servers/{server}/test", "mcp_servers_test"),
    route(
        "POST",
        "/api/mcp-servers/{server}/sign-in",
        "mcp_servers_signin_start",
    ),
    route(
        "DELETE",
        "/api/mcp-servers/{server}/sign-in",
        "mcp_servers_signin_cancel",
    ),
    route(
        "POST",
        "/api/mcp-servers/{server}/sign-out",
        "mcp_servers_signout",
    ),
    route(
        "GET",
        "/api/mcp-servers/{server}/tools",
        "mcp_tool_permissions_list",
    ),
    route(
        "PUT",
        "/api/mcp-servers/{server}/tools",
        "mcp_tool_permissions_set",
    ),
    route(
        "POST",
        "/api/mcp-sign-in/complete",
        "mcp_servers_signin_complete",
    ),
    route("POST", "/api/mcp-sign-in/paste", "mcp_callback_paste"),
    // BROWSER_TOOLS: UPDATE_TOOLS. The server applies updates the way a
    // TypeScript server did (the desktop exception left with Electron).
    route("GET", "/api/settings/updates", "settings_updates_get"),
    route("PUT", "/api/settings/updates", "settings_updates_update"),
    route("POST", "/api/updates/check", "settings_updates_check"),
    route("POST", "/api/updates/apply", "settings_updates_apply"),
    // BROWSER_TOOLS: automatic summaries, reached by `?host=`.
    route(
        "GET",
        "/api/settings/auto-summaries",
        "settings_summaries_get",
    ),
    route(
        "PUT",
        "/api/settings/auto-summaries",
        "settings_summaries_update",
    ),
    route(
        "POST",
        "/api/settings/auto-summaries/test",
        "settings_summaries_test",
    ),
    route(
        "POST",
        "/api/settings/auto-summaries/control",
        "auto_summary_control",
    ),
    // BROWSER_TOOLS: bot voice, reached by `?host=`.
    route("POST", "/api/bots/voice/start", "bot_voice_start"),
    route("POST", "/api/bots/voice/stop", "bot_voice_stop"),
    // BROWSER_TOOLS: notification settings and the test notice, reached by
    // `?host=`. Phone push subscriptions stay on their own host.
    route(
        "GET",
        "/api/settings/notifications",
        "settings_notifications_get",
    ),
    route(
        "PUT",
        "/api/settings/notifications",
        "settings_notifications_update",
    ),
    route("POST", "/api/notifications/test", "notifications_test"),
];

/// A socket operation a paired host may send, as `client.socket`.
pub struct Operation {
    pub channel: &'static str,
    pub origin: &'static str,
}

const fn operation(channel: &'static str, origin: &'static str) -> Operation {
    Operation { channel, origin }
}

/// `client.socket`, default-deny. `Access::Controller` operations are
/// checked again here, against the paired host's control.
pub const OPERATIONS: &[Operation] = &[
    // RELAY_CHANNELS: every terminal operation.
    operation("patterm:terminal:subscribe", "patterm:terminal:subscribe"),
    operation(
        "patterm:terminal:take-control",
        "patterm:terminal:take-control",
    ),
    operation("patterm:terminal:input", "patterm:terminal:input"),
    operation("patterm:terminal:resize", "patterm:terminal:resize"),
    operation("patterm:terminal:configure", "patterm:terminal:configure"),
    operation("patterm:terminal:refresh", "patterm:terminal:refresh"),
    operation("patterm:terminal:output", "patterm:terminal:output"),
    operation("patterm:terminal:status", "patterm:terminal:status"),
    operation("patterm:terminal:focus", "patterm:terminal:focus"),
    operation("patterm:terminal:stop", "patterm:terminal:stop"),
    operation("patterm:terminal:select", "patterm:terminal:select"),
    operation(
        "patterm:terminal:selection-text",
        "patterm:terminal:selection-text",
    ),
    operation("patterm:terminal:search", "patterm:terminal:search"),
    operation("patterm:terminal:scroll", "patterm:terminal:scroll"),
    operation("patterm:terminal:wheel", "patterm:terminal:wheel"),
    operation("patterm:terminal:mouse", "patterm:terminal:mouse"),
    // BROWSER_TOOLS: Integrated agent writes, the Rust equivalents of the
    // hidden integrated_* tools. The executing host checks control again.
    operation("patterm:agent:send", "integrated_send"),
    operation("patterm:agent:configure", "integrated_configure"),
    operation("patterm:agent:command", "integrated_command"),
    operation("patterm:agent:goal", "integrated_goal"),
    operation("patterm:agent:interrupt", "integrated_interrupt"),
    operation("patterm:agent:permission", "integrated_permission_reply"),
    operation("patterm:agent:question", "integrated_question_reply"),
    operation("patterm:agent:form", "integrated_form_reply"),
    operation("patterm:agent:queue", "integrated_queue_update"),
    operation("patterm:agent:task-stop", "integrated_task_stop"),
    operation("patterm:agent:compact", "integrated_command (compact)"),
    operation("patterm:agent:restart", "integrated_restart"),
    operation("patterm:agent:new", "integrated_new"),
    operation("patterm:agent:close-answer", "close_request_answer"),
    // allowedTools extras: bots restart over the socket under control.
    operation("patterm:bot:restart", "bot_restart"),
    // allowedTools extras: SECRET_CONTROL_TOOLS.
    operation("patterm:secrets:save", "secret_save"),
    operation("patterm:secrets:remove", "secret_remove"),
    // Shell voice, from the controlling browser's signed-in socket.
    operation("patterm:voice:start", "bot_voice_start"),
    operation("patterm:voice:audio", "bot_voice_audio"),
];

/// What a TypeScript tool became on the Rust server.
pub enum Replacement {
    /// The `client.api` route; the tool's arguments fill its `{name}`
    /// segments (`process_id` fills `{process}`), then its query (GET) or
    /// body.
    Route(&'static str, &'static str),
    /// The `client.socket` operation, with the tool's arguments.
    Socket(&'static str),
    /// Not ported yet: answers 503 "Not available yet". Names the milestone
    /// that brings it.
    NotYet(&'static str),
}

pub struct Tool {
    pub tool: &'static str,
    pub replacement: Replacement,
}

const fn api(tool: &'static str, method: &'static str, path: &'static str) -> Tool {
    Tool {
        tool,
        replacement: Replacement::Route(method, path),
    }
}

const fn socket(tool: &'static str, channel: &'static str) -> Tool {
    Tool {
        tool,
        replacement: Replacement::Socket(channel),
    }
}

/// No Rust implementation yet; names the milestone that brings it.
const fn later(tool: &'static str, milestone: &'static str) -> Tool {
    Tool {
        tool,
        replacement: Replacement::NotYet(milestone),
    }
}

const CONTEXT: &str = "/api/projects/{project}/context/{tool}";

/// `client.tool`: TS's peer `allowedTools`, every one, default-deny. The
/// Rust browser calls the typed routes instead, so a Rust host never sends
/// this; it stays for parity with the TypeScript peer set.
pub const TOOLS: &[Tool] = &[
    // BROWSER_TOOLS: contextSchemas.
    api("todo_create", "POST", CONTEXT),
    api("todo_list", "POST", CONTEXT),
    api("todo_get", "POST", CONTEXT),
    api("todo_update", "POST", CONTEXT),
    api("todo_delete", "POST", CONTEXT),
    api("todo_assign", "POST", CONTEXT),
    api("todo_unassign", "POST", CONTEXT),
    api("todo_dependency_add", "POST", CONTEXT),
    api("todo_dependency_remove", "POST", CONTEXT),
    api("todo_lease_acquire", "POST", CONTEXT),
    api("todo_lease_renew", "POST", CONTEXT),
    api("todo_lease_release", "POST", CONTEXT),
    api("todo_lease_revoke", "POST", CONTEXT),
    api("scratchpad_create", "POST", CONTEXT),
    api("scratchpad_list", "POST", CONTEXT),
    api("scratchpad_get", "POST", CONTEXT),
    api("scratchpad_update", "POST", CONTEXT),
    api("scratchpad_append", "POST", CONTEXT),
    api("scratchpad_delete", "POST", CONTEXT),
    api("scratchpad_attach", "POST", CONTEXT),
    api("scratchpad_detach", "POST", CONTEXT),
    api("worktree_attach", "POST", CONTEXT),
    api("worktree_detach", "POST", CONTEXT),
    api("reference_attach", "POST", CONTEXT),
    api("reference_list", "POST", CONTEXT),
    api("reference_update", "POST", CONTEXT),
    api("reference_detach", "POST", CONTEXT),
    api("session_context", "POST", CONTEXT),
    api("store_decision", "POST", CONTEXT),
    api("list_decisions", "POST", CONTEXT),
    // BROWSER_TOOLS: projects.
    api("project_create", "POST", "/api/projects"),
    api("fs_directories", "GET", "/api/directories"),
    api("project_list", "GET", "/api/projects"),
    later(
        "project_get",
        "M1 (no single-project route; GET /api/projects lists them)",
    ),
    api(
        "project_logo_candidates",
        "GET",
        "/api/projects/{project}/logo-candidates",
    ),
    api("project_set_logo", "PUT", "/api/projects/{project}/logo"),
    later("project_snooze", "M5"),
    later("project_wake", "M5"),
    api("project_rename", "PUT", "/api/projects/{project}/name"),
    api("project_remove", "DELETE", "/api/projects/{project}"),
    // BROWSER_TOOLS: harnesses.
    api("harness_launch", "POST", "/api/agents"),
    api("harness_list", "GET", "/api/harnesses"),
    api("harness_discover", "POST", "/api/harnesses/discover"),
    api("harness_presets", "GET", "/api/settings/harness-presets"),
    api("harness_models", "GET", "/api/harnesses/models"),
    api(
        "harness_models_refresh",
        "POST",
        "/api/harnesses/models/refresh",
    ),
    api(
        "settings_harness_presets_get",
        "GET",
        "/api/settings/harness-presets",
    ),
    api(
        "settings_harness_presets_update",
        "PUT",
        "/api/settings/harness-presets",
    ),
    api(
        "opencode_service_restart",
        "POST",
        "/api/harnesses/opencode/restart",
    ),
    // BROWSER_TOOLS: Integrated agents, the Rust typed and socket routes.
    api(
        "integrated_get",
        "GET",
        "/api/agents/{process}/conversation",
    ),
    api("integrated_history", "GET", "/api/agents/{process}/older"),
    api("integrated_image", "GET", "/api/transcript-images/{sha256}"),
    socket("integrated_send", "patterm:agent:send"),
    api(
        "integrated_controls",
        "GET",
        "/api/agents/{process}/conversation",
    ),
    api(
        "integrated_files_search",
        "GET",
        "/api/agents/{process}/files",
    ),
    api(
        "integrated_delivery",
        "GET",
        "/api/agents/{process}/delivery",
    ),
    socket("integrated_configure", "patterm:agent:configure"),
    socket("integrated_command", "patterm:agent:command"),
    socket("integrated_goal", "patterm:agent:goal"),
    socket("integrated_interrupt", "patterm:agent:interrupt"),
    socket("integrated_permission_reply", "patterm:agent:permission"),
    socket("integrated_question_reply", "patterm:agent:question"),
    socket("integrated_form_reply", "patterm:agent:form"),
    socket("integrated_task_stop", "patterm:agent:task-stop"),
    api(
        "integrated_task_output",
        "GET",
        "/api/agents/{process}/tasks/{task}/output",
    ),
    socket("integrated_queue_update", "patterm:agent:queue"),
    socket("integrated_new", "patterm:agent:new"),
    // BROWSER_TOOLS: figures.
    api("settings_figures_get", "GET", "/api/settings/figures"),
    api("settings_figures_update", "PUT", "/api/settings/figures"),
    api(
        "settings_figure_templates",
        "GET",
        "/api/settings/figure-templates",
    ),
    api("figure_template_page", "GET", "/api/figure-templates/page"),
    api("figure_get", "GET", "/api/figures/{sha256}"),
    // BROWSER_TOOLS: routines.
    api("routine_list", "GET", "/api/routines"),
    later(
        "routine_get",
        "M7 (no owner route; the MCP tool and GET /api/routines cover it)",
    ),
    api("routine_create", "POST", "/api/routines"),
    api("routine_update", "PUT", "/api/routines/{routine}"),
    api("routine_delete", "DELETE", "/api/routines/{routine}"),
    api("routine_run_now", "POST", "/api/routines/{routine}/run"),
    api("routine_run", "GET", "/api/routine-runs/{run}"),
    api("routine_runs", "GET", "/api/routines/{routine}/runs"),
    api("routine_log", "GET", "/api/routine-runs"),
    // BROWSER_TOOLS: usage and summaries.
    later("usage_summary", "M7"),
    api(
        "auto_summary_control",
        "POST",
        "/api/settings/auto-summaries/control",
    ),
    api(
        "settings_summaries_get",
        "GET",
        "/api/settings/auto-summaries",
    ),
    api(
        "settings_summaries_update",
        "PUT",
        "/api/settings/auto-summaries",
    ),
    api(
        "settings_summaries_test",
        "POST",
        "/api/settings/auto-summaries/test",
    ),
    // BROWSER_TOOLS: notification settings and the test notice.
    api(
        "settings_notifications_get",
        "GET",
        "/api/settings/notifications",
    ),
    api(
        "settings_notifications_update",
        "PUT",
        "/api/settings/notifications",
    ),
    api("notifications_test", "POST", "/api/notifications/test"),
    // BROWSER_TOOLS: compaction, plans and onboarding.
    api(
        "settings_idle_compaction_get",
        "GET",
        "/api/settings/idle-compaction",
    ),
    api(
        "settings_idle_compaction_update",
        "PUT",
        "/api/settings/idle-compaction",
    ),
    later("settings_usage_plans_get", "M7"),
    later("settings_usage_plans_update", "M7"),
    later("onboarding_status", "M5"),
    later("onboarding_update", "M5"),
    // BROWSER_TOOLS: status labels.
    api(
        "settings_status_labels_get",
        "GET",
        "/api/settings/status-labels",
    ),
    api(
        "settings_status_label_save",
        "POST",
        "/api/settings/status-labels",
    ),
    api(
        "settings_status_label_delete",
        "DELETE",
        "/api/settings/status-labels/{label}",
    ),
    api(
        "process_status_set",
        "PUT",
        "/api/processes/{process}/status-label",
    ),
    // BROWSER_TOOLS: bots.
    api("settings_bots_get", "GET", "/api/settings/bots"),
    api("settings_bots_update", "PUT", "/api/settings/bots"),
    api("bot_start", "POST", "/api/bots/{bot}/start"),
    api("bot_state", "GET", "/api/bots/{bot}/state"),
    api("bot_voice_start", "POST", "/api/bots/voice/start"),
    api("bot_voice_stop", "POST", "/api/bots/voice/stop"),
    later("bot_set_focus_mode", "M7"),
    // BROWSER_TOOLS: MCP_SERVER_TOOLS.
    api("mcp_servers_list", "GET", "/api/mcp-servers"),
    api("mcp_servers_save", "POST", "/api/mcp-servers"),
    api("mcp_servers_delete", "DELETE", "/api/mcp-servers/{server}"),
    api("mcp_servers_import", "POST", "/api/mcp-servers/import"),
    api("mcp_servers_test", "POST", "/api/mcp-servers/{server}/test"),
    api(
        "mcp_servers_signin_start",
        "POST",
        "/api/mcp-servers/{server}/sign-in",
    ),
    api(
        "mcp_servers_signin_complete",
        "POST",
        "/api/mcp-sign-in/complete",
    ),
    api(
        "mcp_servers_signin_cancel",
        "DELETE",
        "/api/mcp-servers/{server}/sign-in",
    ),
    api(
        "mcp_servers_signout",
        "POST",
        "/api/mcp-servers/{server}/sign-out",
    ),
    api("mcp_callback_paste", "POST", "/api/mcp-sign-in/paste"),
    api(
        "mcp_tool_permissions_list",
        "GET",
        "/api/mcp-servers/{server}/tools",
    ),
    api(
        "mcp_tool_permissions_set",
        "PUT",
        "/api/mcp-servers/{server}/tools",
    ),
    // BROWSER_TOOLS: UPDATE_TOOLS.
    api("settings_updates_get", "GET", "/api/settings/updates"),
    api("settings_updates_update", "PUT", "/api/settings/updates"),
    api("settings_updates_check", "POST", "/api/updates/check"),
    api("settings_updates_apply", "POST", "/api/updates/apply"),
    // BROWSER_TOOLS: SEMANTIC_SEARCH_TOOLS.
    later("settings_semantic_search_get", "M6"),
    later("settings_semantic_search_update", "M6"),
    later("settings_semantic_search_install", "M6"),
    later("settings_semantic_search_cancel_install", "M6"),
    later("settings_semantic_search_rebuild", "M6"),
    later("settings_semantic_search_remove", "M6"),
    // BROWSER_TOOLS: TELEMETRY_TOOLS.
    later("settings_telemetry_get", "M7"),
    later("settings_telemetry_update", "M7"),
    later("telemetry_record", "M7"),
    later("telemetry_feedback", "M7"),
    // BROWSER_TOOLS: BROWSER_VIEW_TOOLS.
    api("browser_state", "GET", "/api/browser/{process}/state"),
    api("browser_frame", "GET", "/api/browser/{process}/frame"),
    // BROWSER_TOOLS: SECRET_VIEW_TOOLS.
    api(
        "secret_session_list",
        "GET",
        "/api/processes/{process}/secrets",
    ),
    // BROWSER_TOOLS: DISCORD_TOOLS.
    api("bot_discord_status", "GET", "/api/bots/{bot}/discord"),
    api(
        "bot_discord_token_set",
        "PUT",
        "/api/bots/{bot}/discord/token",
    ),
    // BROWSER_TOOLS: processes.
    api("process_create", "POST", "/api/processes"),
    api(
        "process_restart",
        "POST",
        "/api/processes/{process}/restart",
    ),
    api("stop_process", "POST", "/api/processes/{process}/stop"),
    api("close_process", "POST", "/api/processes/{process}/close"),
    api(
        "close_request_answer",
        "POST",
        "/api/processes/{process}/close-request",
    ),
    api("rename_process", "PUT", "/api/processes/{process}/name"),
    later("agent_snooze", "M5"),
    later("agent_unsnooze", "M5"),
    later("agent_snooze_reminder_dismiss", "M5"),
    // BROWSER_TOOLS: history and media. The picker and history page use the
    // typed routes above; these remaining tools stay later, and a generic
    // `/api/rpc` relay would widen this table.
    later("history_import", "M6"),
    later("history_import_status", "M6"),
    later("history_reset_imports", "M6"),
    later("history_list", "M6"),
    later("history_families", "M6"),
    later("history_get", "M6"),
    later("history_search", "M6"),
    later("history_delete", "M6"),
    later("history_resume", "M6"),
    later("media_list", "M6"),
    later("media_get", "M6"),
    // BROWSER_TOOLS: search, worktrees and diffs.
    api("search", "GET", "/api/search"),
    api(
        "worktree_create",
        "POST",
        "/api/projects/{project}/worktrees",
    ),
    api(
        "worktree_link",
        "POST",
        "/api/projects/{project}/worktrees/link",
    ),
    api("worktree_list", "GET", "/api/projects/{project}/worktrees"),
    api("worktree_abandon", "DELETE", "/api/worktrees/{worktree}"),
    api("diff_current", "GET", "/api/worktrees/{worktree}/diff"),
    api("diff_file", "GET", "/api/worktrees/{worktree}/diff/file"),
    // allowedTools extras: the command palette's timer controls, which have
    // no owner route on the Rust server yet.
    later(
        "timer_cancel",
        "M3 (MCP tool and palette only; no owner route)",
    ),
    later(
        "timer_pause",
        "M3 (MCP tool and palette only; no owner route)",
    ),
    later(
        "timer_resume",
        "M3 (MCP tool and palette only; no owner route)",
    ),
    // allowedTools extras: socket-only for browsers.
    socket("integrated_restart", "patterm:agent:restart"),
    socket("bot_restart", "patterm:bot:restart"),
    socket("secret_save", "patterm:secrets:save"),
    socket("secret_remove", "patterm:secrets:remove"),
];

/// Left out on purpose, and why. Nothing here is relayed either way.
pub const NEVER: &[(&str, &str)] = &[
    (
        "settings_tab_layout_get, settings_tab_layout_save; /api/settings/tab-layouts/{scope}",
        "Tab layouts are per-host settings (PEER-V3, Status mapping).",
    ),
    (
        "hosts_* tools; /api/hosts*",
        "Pairing changes this host only (App.ts drops hosts_* from the peer set).",
    ),
    (
        "/api/peer/pair, /api/peer/link",
        "The peer routes themselves.",
    ),
    (
        "/api/session, /api/login, /api/logout, /api/access/password, /api/access/remote",
        "Sign-in, password and access are this host's.",
    ),
    (
        "/api/settings/appearance, /api/settings/layout, /api/settings/sidebar",
        "Per-browser and per-host settings; never TS peer tools either.",
    ),
    (
        "/api/workbench, /api/events, /api/commands*",
        "This host's own view; the workbench merges paired hosts itself (workbench.read).",
    ),
    (
        "/api/upload",
        "Uploads have their own method, client.upload.",
    ),
    (
        "/api/figure-video/{sha256}",
        "Local-only, as in TS: figureVideo fetched only from its own host. Figure images go as transcript images.",
    ),
    (
        "patterm:browser:* (BROWSER_CONTROL_TOOLS)",
        "Not in TS's peer allowedTools: an agent's browser is driven from its own host.",
    ),
    ("patterm:presence:update", "Presence is this host's."),
    (
        "Agent secret tools (secret_request, secret_list, secret_run, secret_write, browser_fill_secret)",
        "Not browser tools, so the plane can't reach them; they also refuse remote callers.",
    ),
];

/// The allowed route for a request, and the values of its `{name}`
/// segments in order, with their names.
pub fn route_for<'p>(
    method: &str,
    path: &'p str,
) -> Option<(&'static Route, Vec<(&'static str, &'p str)>)> {
    ROUTES.iter().find_map(|route| {
        (route.method == method)
            .then(|| matches(route.path, path))
            .flatten()
            .map(|params| (route, params))
    })
}

pub fn operation_allowed(channel: &str) -> bool {
    OPERATIONS
        .iter()
        .any(|operation| operation.channel == channel)
}

pub fn tool(name: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|tool| tool.tool == name)
}

/// The segment values of `path` for `pattern`, or none when it doesn't
/// match. A segment is never empty.
fn matches<'p>(pattern: &'static str, path: &'p str) -> Option<Vec<(&'static str, &'p str)>> {
    let mut params = Vec::new();
    let mut pattern_segments = pattern.split('/');
    let mut path_segments = path.split('/');
    loop {
        match (pattern_segments.next(), path_segments.next()) {
            (None, None) => return Some(params),
            (Some(expected), Some(actual)) => {
                if let Some(name) = expected
                    .strip_prefix('{')
                    .and_then(|rest| rest.strip_suffix('}'))
                {
                    if actual.is_empty() {
                        return None;
                    }
                    params.push((name, actual));
                } else if expected != actual {
                    return None;
                }
            }
            _ => return None,
        }
    }
}

/// Fills a pattern's `{name}` segments, each percent-encoded.
pub fn fill(pattern: &str, mut value: impl FnMut(&str) -> Option<String>) -> Option<String> {
    let mut out = Vec::new();
    for segment in pattern.split('/') {
        match segment
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
        {
            Some(name) => out.push(encode_segment(&value(name)?)),
            None => out.push(segment.to_owned()),
        }
    }
    Some(out.join("/"))
}

pub fn encode_segment(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_bots_use_their_typed_routes_and_restart_socket() {
        for (method, path) in [
            ("GET", "/api/settings/bots"),
            ("PUT", "/api/settings/bots"),
            ("GET", "/api/bots/assistant/state"),
            ("POST", "/api/bots/assistant/start"),
        ] {
            assert!(
                route_for(method, path).is_some(),
                "{method} {path} should be relayed"
            );
        }
        for (name, method, path) in [
            ("settings_bots_get", "GET", "/api/settings/bots"),
            ("settings_bots_update", "PUT", "/api/settings/bots"),
            ("bot_state", "GET", "/api/bots/{bot}/state"),
            ("bot_start", "POST", "/api/bots/{bot}/start"),
        ] {
            let entry = tool(name).expect("the tool is relayed");
            assert!(
                matches!(entry.replacement, Replacement::Route(actual_method, actual_path)
                    if actual_method == method && actual_path == path),
                "{name}"
            );
        }
        assert!(operation_allowed("patterm:bot:restart"));
        assert!(matches!(
            tool("bot_restart").expect("restart is relayed").replacement,
            Replacement::Socket("patterm:bot:restart")
        ));
        // Local-only bot routes stay local even with `?host=`.
        assert!(route_for("GET", "/api/bots/state").is_none());
        assert!(route_for("POST", "/api/bots/assistant/voice").is_none());
    }

    #[test]
    fn notification_settings_relay_maps_to_the_typed_routes() {
        for (method, path) in [
            ("GET", "/api/settings/notifications"),
            ("PUT", "/api/settings/notifications"),
            ("POST", "/api/notifications/test"),
        ] {
            let (route, segments) = route_for(method, path).expect("the route is relayed");
            assert!(segments.is_empty(), "{method} {path}");
            assert_eq!((route.method, route.path), (method, path));
        }
        for (name, method, path) in [
            (
                "settings_notifications_get",
                "GET",
                "/api/settings/notifications",
            ),
            (
                "settings_notifications_update",
                "PUT",
                "/api/settings/notifications",
            ),
            ("notifications_test", "POST", "/api/notifications/test"),
        ] {
            let entry = tool(name).expect("the tool is relayed");
            assert!(
                matches!(entry.replacement, Replacement::Route(actual_method, actual_path)
                    if actual_method == method && actual_path == path),
                "{name}"
            );
        }
    }

    #[test]
    fn history_picker_relay_is_list_search_and_resume_only() {
        for (method, path) in [
            ("GET", "/api/projects/project_a/history"),
            ("GET", "/api/projects/project_a/history/search"),
            ("POST", "/api/history/resume"),
            ("GET", "/api/projects/project_a/history/families"),
            ("GET", "/api/history/conversations/conversation_1"),
            ("GET", "/api/projects/project_a/media"),
            (
                "GET",
                "/api/projects/project_a/media/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
        ] {
            assert!(
                route_for(method, path).is_some(),
                "{method} {path} should be relayed"
            );
        }
        for (method, path) in [
            ("POST", "/api/history/import"),
            ("POST", "/api/history/reset-imports"),
            ("POST", "/api/history/delete"),
            ("PUT", "/api/settings/history"),
            ("POST", "/api/rpc"),
        ] {
            assert!(
                route_for(method, path).is_none(),
                "{method} {path} must stay local"
            );
        }
        assert!(route_for("GET", "/api/projects//history").is_none());
        assert!(route_for("GET", "/api/history/conversations/").is_none());
        assert!(route_for("GET", "/api/projects/project_a/media/").is_none());
    }

    #[test]
    fn integrated_agents_relay_their_owner_routes_and_writes() {
        for (method, path) in [
            ("POST", "/api/agents"),
            ("GET", "/api/agents/process_7/conversation"),
            ("GET", "/api/agents/process_7/older"),
            ("GET", "/api/agents/process_7/delivery"),
            ("GET", "/api/agents/process_7/tasks/task_1/output"),
            ("GET", "/api/agents/process_7/files"),
            ("POST", "/api/processes/process_7/close-request"),
        ] {
            assert!(
                route_for(method, path).is_some(),
                "{method} {path} should be relayed"
            );
        }
        for channel in [
            "patterm:agent:send",
            "patterm:agent:configure",
            "patterm:agent:command",
            "patterm:agent:goal",
            "patterm:agent:interrupt",
            "patterm:agent:permission",
            "patterm:agent:question",
            "patterm:agent:form",
            "patterm:agent:queue",
            "patterm:agent:task-stop",
            "patterm:agent:compact",
            "patterm:agent:restart",
            "patterm:agent:new",
            "patterm:agent:close-answer",
        ] {
            assert!(operation_allowed(channel), "{channel} should be relayed");
        }
        for name in [
            "integrated_get",
            "integrated_history",
            "integrated_send",
            "integrated_controls",
            "integrated_files_search",
            "integrated_delivery",
            "integrated_task_output",
            "integrated_queue_update",
            "integrated_new",
            "integrated_restart",
            "close_request_answer",
        ] {
            assert!(tool(name).is_some(), "{name} should be relayed");
        }
        assert!(route_for("DELETE", "/api/agents/process_7/conversation").is_none());
    }

    #[test]
    fn discord_owner_tools_use_the_typed_routes() {
        for (name, method, path) in [
            ("bot_discord_status", "GET", "/api/bots/{bot}/discord"),
            (
                "bot_discord_token_set",
                "PUT",
                "/api/bots/{bot}/discord/token",
            ),
        ] {
            let entry = tool(name).expect("the tool is relayed");
            assert!(
                matches!(entry.replacement, Replacement::Route(actual_method, actual_path)
                    if actual_method == method && actual_path == path),
                "{name}"
            );
        }
        assert!(route_for("GET", "/api/bots/assistant/discord").is_some());
        assert!(route_for("PUT", "/api/bots/assistant/discord/token").is_some());
        assert!(route_for("GET", "/api/bots/assistant/discord/token").is_none());
        assert!(route_for("POST", "/api/bots/assistant/discord/token").is_none());
    }

    #[test]
    fn notification_settings_relay_is_default_deny() {
        assert!(route_for("POST", "/api/settings/notifications").is_none());
        assert!(route_for("DELETE", "/api/settings/notifications").is_none());
        assert!(route_for("GET", "/api/notifications/test").is_none());
        assert!(tool("settings_notifications_get ").is_none());
        assert!(tool("notifications_test_extra").is_none());
    }
}
