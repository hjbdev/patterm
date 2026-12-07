//! What Patterm's MCP helper and server agree on.

/// The tools a harness without its own code mode (Antigravity, Codex,
/// Claude) declares directly, beside `help` and `execute`, which reach the
/// rest. The TypeScript helper, `mcp/shim.ts`, keeps its own copy in step.
pub const CORE_TOOLS: &[&str] = &[
    "help",
    "execute",
    "whoami",
    "get_project_status",
    "session_context",
    "list_processes",
    "spawn_agent",
    "spawn_process",
    "send_message",
    "report_to_parent",
    "notify_user",
    "request_close",
    "close_process",
    "get_conversation_output",
    "get_process_output",
    "timer_fire_when_reported_any",
    "timer_fire_when_reported_all",
    "status_set",
    "reference_attach",
    "worktree_create",
    "assistant_memory_search",
    "stay_quiet",
    "send_chat_message",
    "parent_request_reply",
    "agent_request_reply",
    "discord_reply",
    "assistant_overview",
    "assistant_memory_read",
    "assistant_memory_write",
];

/// One request's bearer, for the 401 retry the MCP proxy and the OpenCode
/// bridge share. Each sends its own requests; this decides only whether a
/// 401 earns one retry and where that retry may go. Only a bearer is
/// refreshed and retried; any other scheme, such as Basic, never is.
pub struct BearerAttempt<'a> {
    /// Where the request went. A retry goes there too, never to an address
    /// looked up after the 401, which a settings change may have moved.
    pub url: &'a str,
    /// The request's `Authorization` value.
    pub authorization: Option<&'a str>,
}

impl<'a> BearerAttempt<'a> {
    /// The token to hand Patterm as refused, so it refreshes: only after a
    /// 401 to a request that carried a bearer.
    pub fn refused(&self, status: u16) -> Option<&'a str> {
        self.authorization
            .and_then(bearer)
            .filter(|_| status == 401)
    }

    /// Whether to resend with an endpoint looked up after the 401: only to
    /// the same address, and only with a different bearer token.
    pub fn retries_with(&self, url: &str, authorization: Option<&str>) -> bool {
        let sent = self.authorization.and_then(bearer);
        let next = authorization.and_then(bearer);
        url == self.url && sent.is_some() && next.is_some() && next != sent
    }
}

/// The token in a `Bearer <token>` value, the scheme in any case.
fn bearer(authorization: &str) -> Option<&str> {
    let (scheme, token) = authorization.trim_start().split_once(char::is_whitespace)?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}
