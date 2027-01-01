//! What a paired host's owner UI may run on this host: the default-deny
//! tables for `client.api` and `client.socket` on peer protocol v3's owner UI
//! plane.
//!
//! They began as the TypeScript server's tables, and each entry names the
//! channel or tool there that it replaced.
//!
//! A route or operation missing from these tables is refused with 403,
//! on both hosts: the originating host doesn't send it and the executing
//! host doesn't run it.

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
    route("POST", "/api/history/handoff", "history_handoff"),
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
    route(
        "GET",
        "/api/figure-templates/example",
        "figure_template_example",
    ),
    route("GET", "/api/figures/{sha256}", "figure_get"),
    route(
        "GET",
        "/api/figures/{sha256}/document",
        "figure_document_get",
    ),
    // Read-only native PsychoScript figure routes retained so paired hosts on
    // older releases (e.g. 0.10.0-beta.2) can still read stored figures and
    // templates. Write tools and the Rune VM stay retired.
    route(
        "GET",
        "/api/settings/native-figure-templates",
        "settings_native_figure_templates",
    ),
    route(
        "GET",
        "/api/native-figure-templates/page",
        "native_figure_template_page",
    ),
    route(
        "GET",
        "/api/native-figure-templates/example",
        "native_figure_template_example",
    ),
    route("GET", "/api/native-figures/{sha256}", "native_figure_get"),
    // Sandboxed HTML MCP Apps folded into Figures, reached by `?host=` for
    // paired transcripts and pinned to the owning host's MCP server.
    route("GET", "/api/mcp-apps/{sha256}", "mcp_app_get"),
    route(
        "POST",
        "/api/mcp-apps/{sha256}/tools/call",
        "mcp_app_tool_call",
    ),
    route(
        "POST",
        "/api/mcp-apps/{sha256}/resources/read",
        "mcp_app_resource_read",
    ),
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
    route("GET", "/api/bots/{bot}/messages", "bot_messages"),
    route("POST", "/api/bots/{bot}/start", "bot_start"),
    route("PUT", "/api/bots/{bot}/focus", "bot_set_focus_mode"),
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
    route("GET", "/api/automations", "automation_list"),
    route("POST", "/api/automations", "automation_create"),
    route("GET", "/api/automations/{automation}", "automation_get"),
    route("PUT", "/api/automations/{automation}", "automation_update"),
    route(
        "DELETE",
        "/api/automations/{automation}",
        "automation_delete",
    ),
    route(
        "POST",
        "/api/automations/{automation}/run",
        "automation_run_now",
    ),
    route(
        "GET",
        "/api/automations/{automation}/runs",
        "automation_runs",
    ),
    route("GET", "/api/automation-runs", "automation_log"),
    route("GET", "/api/automation-runs/{run}", "automation_run"),
    // The feed, reached by `?host=`. It has no TypeScript counterpart.
    route("GET", "/api/feed", "feed"),
    route("POST", "/api/feed/seen", "feed"),
    route("POST", "/api/feed/{post}/dismiss", "feed"),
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
    // BROWSER_TOOLS: bot voice stop, reached by `?host=`. Voice start goes
    // over the signed-in socket (`patterm:voice:start`) with control checks.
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
    // BROWSER_TOOLS: usage and telemetry settings, reached by `?host=`.
    route("GET", "/api/usage", "usage_summary"),
    route(
        "GET",
        "/api/settings/usage-plans",
        "settings_usage_plans_get",
    ),
    route(
        "PUT",
        "/api/settings/usage-plans",
        "settings_usage_plans_update",
    ),
    route("GET", "/api/settings/telemetry", "settings_telemetry_get"),
    route(
        "PUT",
        "/api/settings/telemetry",
        "settings_telemetry_update",
    ),
    route("POST", "/api/telemetry/feedback", "telemetry_feedback"),
    // Owner-scoped Experimental › Sandboxes (Sprites) routes, reached by
    // `?host=` or host-qualified `{project}` / `{sandbox}` IDs.
    route("GET", "/api/settings/sandboxes", "settings_sandboxes_get"),
    route(
        "PUT",
        "/api/settings/sandboxes",
        "settings_sandboxes_update",
    ),
    route(
        "PUT",
        "/api/settings/sandboxes/token",
        "settings_sandboxes_token_set",
    ),
    route(
        "DELETE",
        "/api/settings/sandboxes/token",
        "settings_sandboxes_token_delete",
    ),
    route(
        "GET",
        "/api/projects/{project}/sandbox-eligibility",
        "sandbox_eligibility",
    ),
    route("POST", "/api/sandboxes/launch", "sandbox_launch"),
    route("GET", "/api/sandboxes", "sandbox_list"),
    route("GET", "/api/sandboxes/{sandbox}", "sandbox_get"),
    route("POST", "/api/sandboxes/{sandbox}/cancel", "sandbox_cancel"),
    route("POST", "/api/sandboxes/{sandbox}/resume", "sandbox_resume"),
    route(
        "POST",
        "/api/sandboxes/{sandbox}/retrieve",
        "sandbox_retrieve",
    ),
    route(
        "GET",
        "/api/sandboxes/{sandbox}/retrievals/{retrieval}/patch",
        "sandbox_retrieval_patch",
    ),
    route(
        "GET",
        "/api/sandboxes/{sandbox}/retrievals/{retrieval}/commits-patch",
        "sandbox_retrieval_commits_patch",
    ),
    route("GET", "/api/sandboxes/{sandbox}/git", "sandbox_git_status"),
    route(
        "POST",
        "/api/sandboxes/{sandbox}/retrievals/{retrieval}/import",
        "sandbox_git_import",
    ),
    route(
        "POST",
        "/api/sandboxes/{sandbox}/retrievals/{retrieval}/push",
        "sandbox_git_push",
    ),
    route(
        "POST",
        "/api/sandboxes/{sandbox}/retrievals/{retrieval}/pr",
        "sandbox_git_pr",
    ),
    route(
        "POST",
        "/api/sandboxes/{sandbox}/retrievals/{retrieval}/publish-request/dismiss",
        "sandbox_git_publish_request_dismiss",
    ),
    route(
        "POST",
        "/api/sandboxes/{sandbox}/destroy",
        "sandbox_destroy",
    ),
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
    // It has no TypeScript counterpart.
    operation("patterm:feed:reply", "feed"),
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
    operation("patterm:agent:handoff", "integrated_handoff"),
    operation("patterm:agent:new", "integrated_new"),
    operation("patterm:agent:close-answer", "close_request_answer"),
    // allowedTools extras: bots restart over the socket under control.
    operation("patterm:bot:restart", "bot_restart"),
    operation("patterm:bot:send", "bot_send"),
    // allowedTools extras: SECRET_CONTROL_TOOLS.
    operation("patterm:secrets:save", "secret_save"),
    operation("patterm:secrets:remove", "secret_remove"),
    // Shell voice, from the controlling browser's signed-in socket.
    operation("patterm:voice:start", "bot_voice_start"),
    operation("patterm:voice:audio", "bot_voice_audio"),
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
            ("PUT", "/api/bots/assistant/focus"),
        ] {
            assert!(
                route_for(method, path).is_some(),
                "{method} {path} should be relayed"
            );
        }
        assert!(operation_allowed("patterm:bot:restart"));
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
    }

    #[test]
    fn history_picker_relay_is_list_search_and_resume_only() {
        for (method, path) in [
            ("GET", "/api/projects/project_a/history"),
            ("GET", "/api/projects/project_a/history/search"),
            ("POST", "/api/history/resume"),
            ("POST", "/api/history/handoff"),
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
            ("GET", "/api/history/import-status"),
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
            "patterm:agent:handoff",
            "patterm:agent:new",
            "patterm:agent:close-answer",
        ] {
            assert!(operation_allowed(channel), "{channel} should be relayed");
        }
        assert!(route_for("DELETE", "/api/agents/process_7/conversation").is_none());
    }

    #[test]
    fn discord_owner_tools_use_the_typed_routes() {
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
    }
}
