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
    route("PUT", "/api/processes/{process}", "process_restart (edit and restart)"),
    route("PUT", "/api/processes/{process}/name", "rename_process"),
    route("POST", "/api/processes/{process}/restart", "process_restart"),
    route("POST", "/api/processes/{process}/stop", "stop_process"),
    route("POST", "/api/processes/{process}/close", "close_process"),
    route("PUT", "/api/processes/{process}/status-label", "process_status_set"),
    // BROWSER_TOOLS: SECRET_VIEW_TOOLS and BROWSER_VIEW_TOOLS.
    route("GET", "/api/processes/{process}/secrets", "secret_session_list"),
    route("GET", "/api/browser/{process}/state", "browser_state"),
    route("GET", "/api/browser/{process}/frame", "browser_frame"),
    // BROWSER_TOOLS: projects.
    route("GET", "/api/projects", "project_list"),
    route("POST", "/api/projects", "project_create"),
    route("PUT", "/api/projects/{project}/name", "project_rename"),
    route("GET", "/api/projects/{project}/logo-candidates", "project_logo_candidates"),
    route("PUT", "/api/projects/{project}/logo", "project_set_logo"),
    route("DELETE", "/api/projects/{project}", "project_remove"),
    route("GET", "/api/directories", "fs_directories"),
    // BROWSER_TOOLS: contextSchemas, the project context tools. The
    // executing host checks `{operation}` against its own list.
    route("POST", "/api/projects/{project}/context/{operation}", "contextSchemas (todo_*, scratchpad_*, reference_*, worktree_attach/detach, session_context, store_decision, list_decisions)"),
    // BROWSER_TOOLS: worktrees and diffs.
    route("GET", "/api/projects/{project}/worktrees", "worktree_list"),
    route("POST", "/api/projects/{project}/worktrees", "worktree_create"),
    route("POST", "/api/projects/{project}/worktrees/link", "worktree_link"),
    route("DELETE", "/api/worktrees/{worktree}", "worktree_abandon"),
    route("GET", "/api/worktrees/{worktree}/diff", "diff_current"),
    route("GET", "/api/worktrees/{worktree}/diff/file", "diff_file"),
    // BROWSER_TOOLS: search.
    route("GET", "/api/search", "search"),
    // BROWSER_TOOLS: figures.
    route("GET", "/api/settings/figures", "settings_figures_get"),
    route("PUT", "/api/settings/figures", "settings_figures_update"),
    route("GET", "/api/settings/figure-templates", "settings_figure_templates"),
    route("GET", "/api/figure-templates/page", "figure_template_page"),
    route("GET", "/api/figures/{sha256}", "figure_get"),
    // BROWSER_TOOLS: status labels.
    route("GET", "/api/settings/status-labels", "settings_status_labels_get"),
    route("POST", "/api/settings/status-labels", "settings_status_label_save"),
    route("DELETE", "/api/settings/status-labels/{label}", "settings_status_label_delete"),
    // BROWSER_TOOLS: MCP_SERVER_TOOLS. Configuration reaches paired hosts as
    // it did on a TypeScript server (PEER-V3: excluding it would be a
    // product change).
    route("GET", "/api/mcp-servers", "mcp_servers_list"),
    route("POST", "/api/mcp-servers", "mcp_servers_save"),
    route("POST", "/api/mcp-servers/import", "mcp_servers_import"),
    route("DELETE", "/api/mcp-servers/{server}", "mcp_servers_delete"),
    route("POST", "/api/mcp-servers/{server}/test", "mcp_servers_test"),
    route("POST", "/api/mcp-servers/{server}/sign-in", "mcp_servers_signin_start"),
    route("DELETE", "/api/mcp-servers/{server}/sign-in", "mcp_servers_signin_cancel"),
    route("POST", "/api/mcp-servers/{server}/sign-out", "mcp_servers_signout"),
    route("GET", "/api/mcp-servers/{server}/tools", "mcp_tool_permissions_list"),
    route("PUT", "/api/mcp-servers/{server}/tools", "mcp_tool_permissions_set"),
    route("POST", "/api/mcp-sign-in/complete", "mcp_servers_signin_complete"),
    route("POST", "/api/mcp-sign-in/paste", "mcp_callback_paste"),
    // BROWSER_TOOLS: UPDATE_TOOLS. The server applies updates the way a
    // TypeScript server did (the desktop exception left with Electron).
    route("GET", "/api/settings/updates", "settings_updates_get"),
    route("PUT", "/api/settings/updates", "settings_updates_update"),
    route("POST", "/api/updates/check", "settings_updates_check"),
    route("POST", "/api/updates/apply", "settings_updates_apply"),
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
    operation("patterm:terminal:take-control", "patterm:terminal:take-control"),
    operation("patterm:terminal:input", "patterm:terminal:input"),
    operation("patterm:terminal:resize", "patterm:terminal:resize"),
    operation("patterm:terminal:configure", "patterm:terminal:configure"),
    operation("patterm:terminal:refresh", "patterm:terminal:refresh"),
    operation("patterm:terminal:output", "patterm:terminal:output"),
    operation("patterm:terminal:status", "patterm:terminal:status"),
    operation("patterm:terminal:focus", "patterm:terminal:focus"),
    operation("patterm:terminal:stop", "patterm:terminal:stop"),
    operation("patterm:terminal:select", "patterm:terminal:select"),
    operation("patterm:terminal:selection-text", "patterm:terminal:selection-text"),
    operation("patterm:terminal:search", "patterm:terminal:search"),
    operation("patterm:terminal:scroll", "patterm:terminal:scroll"),
    operation("patterm:terminal:wheel", "patterm:terminal:wheel"),
    operation("patterm:terminal:mouse", "patterm:terminal:mouse"),
    // allowedTools extras: SECRET_CONTROL_TOOLS.
    operation("patterm:secrets:save", "secret_save"),
    operation("patterm:secrets:remove", "secret_remove"),
];

/// Socket operations that are in the tables but wait for M4 part 2, and
/// answer 503 "Not available yet" (PEER-V3, "Seams after M4 part 2").
pub const SEAMS: &[Operation] = &[
    operation("patterm:conversation:subscribe", "client.conversation"),
    operation("patterm:integrated:call", "INTEGRATED_CONTROL_TOOLS"),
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
    later("project_get", "M4"),
    api("project_logo_candidates", "GET", "/api/projects/{project}/logo-candidates"),
    api("project_set_logo", "PUT", "/api/projects/{project}/logo"),
    later("project_snooze", "M4"),
    later("project_wake", "M4"),
    api("project_rename", "PUT", "/api/projects/{project}/name"),
    api("project_remove", "DELETE", "/api/projects/{project}"),
    // BROWSER_TOOLS: harnesses.
    later("harness_launch", "M4"),
    later("harness_list", "M4"),
    later("harness_discover", "M4"),
    later("harness_presets", "M4"),
    later("harness_models", "M4"),
    later("harness_models_refresh", "M4"),
    later("settings_harness_presets_get", "M4"),
    later("settings_harness_presets_update", "M4"),
    later("opencode_service_restart", "M4"),
    // BROWSER_TOOLS: Integrated agents (the M4 part 2 seam).
    later("integrated_get", "M4 part 2"),
    later("integrated_history", "M4 part 2"),
    later("integrated_image", "M4 part 2"),
    later("integrated_send", "M4 part 2"),
    later("integrated_controls", "M4 part 2"),
    later("integrated_files_search", "M4 part 2"),
    later("integrated_delivery", "M4 part 2"),
    later("integrated_configure", "M4 part 2"),
    later("integrated_command", "M4 part 2"),
    later("integrated_goal", "M4 part 2"),
    later("integrated_interrupt", "M4 part 2"),
    later("integrated_permission_reply", "M4 part 2"),
    later("integrated_question_reply", "M4 part 2"),
    later("integrated_form_reply", "M4 part 2"),
    later("integrated_task_stop", "M4 part 2"),
    later("integrated_task_output", "M4 part 2"),
    later("integrated_queue_update", "M4 part 2"),
    later("integrated_new", "M4 part 2"),
    // BROWSER_TOOLS: figures.
    api("settings_figures_get", "GET", "/api/settings/figures"),
    api("settings_figures_update", "PUT", "/api/settings/figures"),
    api("settings_figure_templates", "GET", "/api/settings/figure-templates"),
    api("figure_template_page", "GET", "/api/figure-templates/page"),
    api("figure_get", "GET", "/api/figures/{sha256}"),
    // BROWSER_TOOLS: routines.
    later("routine_list", "M4"),
    later("routine_get", "M4"),
    later("routine_create", "M4"),
    later("routine_update", "M4"),
    later("routine_delete", "M4"),
    later("routine_run_now", "M4"),
    later("routine_run", "M4"),
    later("routine_runs", "M4"),
    later("routine_log", "M4"),
    // BROWSER_TOOLS: usage and summaries.
    later("usage_summary", "M4"),
    later("auto_summary_control", "M4"),
    later("settings_summaries_get", "M4"),
    later("settings_summaries_update", "M4"),
    later("settings_summaries_test", "M4"),
    // BROWSER_TOOLS: notifications (the M4 part 2 seam).
    later("settings_notifications_get", "M4 part 2"),
    later("settings_notifications_update", "M4 part 2"),
    later("notifications_test", "M4 part 2"),
    // BROWSER_TOOLS: compaction, plans and onboarding.
    later("settings_idle_compaction_get", "M4"),
    later("settings_idle_compaction_update", "M4"),
    later("settings_usage_plans_get", "M4"),
    later("settings_usage_plans_update", "M4"),
    later("onboarding_status", "M4"),
    later("onboarding_update", "M4"),
    // BROWSER_TOOLS: status labels.
    api("settings_status_labels_get", "GET", "/api/settings/status-labels"),
    api("settings_status_label_save", "POST", "/api/settings/status-labels"),
    api("settings_status_label_delete", "DELETE", "/api/settings/status-labels/{label}"),
    api("process_status_set", "PUT", "/api/processes/{process}/status-label"),
    // BROWSER_TOOLS: bots.
    later("settings_bots_get", "M4"),
    later("settings_bots_update", "M4"),
    later("bot_start", "M4"),
    later("bot_state", "M4"),
    later("bot_voice_start", "M4"),
    later("bot_voice_stop", "M4"),
    later("bot_set_focus_mode", "M4"),
    // BROWSER_TOOLS: MCP_SERVER_TOOLS.
    api("mcp_servers_list", "GET", "/api/mcp-servers"),
    api("mcp_servers_save", "POST", "/api/mcp-servers"),
    api("mcp_servers_delete", "DELETE", "/api/mcp-servers/{server}"),
    api("mcp_servers_import", "POST", "/api/mcp-servers/import"),
    api("mcp_servers_test", "POST", "/api/mcp-servers/{server}/test"),
    api("mcp_servers_signin_start", "POST", "/api/mcp-servers/{server}/sign-in"),
    api("mcp_servers_signin_complete", "POST", "/api/mcp-sign-in/complete"),
    api("mcp_servers_signin_cancel", "DELETE", "/api/mcp-servers/{server}/sign-in"),
    api("mcp_servers_signout", "POST", "/api/mcp-servers/{server}/sign-out"),
    api("mcp_callback_paste", "POST", "/api/mcp-sign-in/paste"),
    api("mcp_tool_permissions_list", "GET", "/api/mcp-servers/{server}/tools"),
    api("mcp_tool_permissions_set", "PUT", "/api/mcp-servers/{server}/tools"),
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
    api("secret_session_list", "GET", "/api/processes/{process}/secrets"),
    // BROWSER_TOOLS: DISCORD_TOOLS.
    later("bot_discord_status", "M4"),
    later("bot_discord_token_set", "M4"),
    // BROWSER_TOOLS: processes.
    api("process_create", "POST", "/api/processes"),
    api("process_restart", "POST", "/api/processes/{process}/restart"),
    api("stop_process", "POST", "/api/processes/{process}/stop"),
    api("close_process", "POST", "/api/processes/{process}/close"),
    later("close_request_answer", "M4"),
    api("rename_process", "PUT", "/api/processes/{process}/name"),
    later("agent_snooze", "M4"),
    later("agent_unsnooze", "M4"),
    later("agent_snooze_reminder_dismiss", "M4"),
    // BROWSER_TOOLS: history and media.
    later("history_import", "M5"),
    later("history_import_status", "M5"),
    later("history_reset_imports", "M5"),
    later("history_list", "M5"),
    later("history_families", "M5"),
    later("history_get", "M5"),
    later("history_search", "M5"),
    later("history_delete", "M5"),
    later("history_resume", "M5"),
    later("media_list", "M5"),
    later("media_get", "M5"),
    // BROWSER_TOOLS: search, worktrees and diffs.
    api("search", "GET", "/api/search"),
    api("worktree_create", "POST", "/api/projects/{project}/worktrees"),
    api("worktree_link", "POST", "/api/projects/{project}/worktrees/link"),
    api("worktree_list", "GET", "/api/projects/{project}/worktrees"),
    api("worktree_abandon", "DELETE", "/api/worktrees/{worktree}"),
    api("diff_current", "GET", "/api/worktrees/{worktree}/diff"),
    api("diff_file", "GET", "/api/worktrees/{worktree}/diff/file"),
    // allowedTools extras: the command palette's timer controls, which have
    // no owner route on the Rust server yet.
    later("timer_cancel", "M4"),
    later("timer_pause", "M4"),
    later("timer_resume", "M4"),
    // allowedTools extras: socket-only for browsers.
    later("integrated_restart", "M4 part 2"),
    later("bot_restart", "M4"),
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
        "/api/figure-images/{sha256}, /api/figure-video/{sha256}",
        "Binary replies; client.api carries JSON.",
    ),
    (
        "patterm:browser:* (BROWSER_CONTROL_TOOLS)",
        "Not in TS's peer allowedTools: an agent's browser is driven from its own host.",
    ),
    (
        "patterm:presence:update",
        "Presence is this host's.",
    ),
    (
        "Agent secret tools (secret_request, secret_list, secret_run, secret_write, browser_fill_secret)",
        "Not browser tools, so the plane can't reach them; they also refuse remote callers.",
    ),
];

/// The allowed route for a request, and the values of its `{name}`
/// segments in order, with their names.
pub fn route_for<'p>(method: &str, path: &'p str) -> Option<(&'static Route, Vec<(&'static str, &'p str)>)> {
    ROUTES.iter().find_map(|route| {
        (route.method == method)
            .then(|| matches(route.path, path))
            .flatten()
            .map(|params| (route, params))
    })
}

pub fn operation_allowed(channel: &str) -> bool {
    OPERATIONS.iter().any(|operation| operation.channel == channel)
}

pub fn operation_seam(channel: &str) -> bool {
    SEAMS.iter().any(|operation| operation.channel == channel)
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
        match segment.strip_prefix('{').and_then(|rest| rest.strip_suffix('}')) {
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
