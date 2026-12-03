//! Project context: what an agent's session works on and links to. The
//! todo, scratchpad, reference and decision tools join these in M5, and
//! `session_context` gains their sections then.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::mcp::{Call, Registry, refused};
use crate::session_worktrees::{self, ContextActor, SessionWorktree};

/// Usage notes every context tool shares.
pub const NOTES: &[&str] = &[
    "Agents infer project_id from authenticated identity; owner/UI calls require project_id. All linked records must belong to that project.",
    "List reads return {items,total}, omit note bodies, and accept limit (1–100, default 50) and offset (default 0).",
    "Edits and deletions require the current revision. On conflict, preserve your draft and fetch the latest record before retrying.",
    "Assignments persist independently of leases. Omit assignee_id to assign yourself (the owner is user). Dependencies indicate blockers without controlling processes.",
    "Lease acquisition returns a secret token; retain it to renew/release. TTL is 1–86400 seconds, default 300. Expired/replaced tokens fail. Only the owner can revoke another holder.",
    "Scratchpad reads return body, total_lines, offset, and truncated; paginate using the same revision to obtain a consistent full body. Default 200 lines, maximum 1000. Atomic append may omit revision; it appends exactly the supplied text.",
    "Titles allow 500 characters and note bodies 262144. Only requested content is loaded; terminal output is never collected automatically.",
    "Resolve PR and issue identifiers with your provider MCP or CLI first, then attach the verified URL. Patterm stores references and does not fetch or synchronise external resources.",
    "Session scratchpad and worktree attachments, session references, and session context infer the caller's session for agents; owner requests require it.",
    "After opening or finding a PR or issue for your work, attach it to your session, for example reference_attach {target_type:\"session\", url, provider:\"github\", resource_type:\"pull_request\", identifier:\"#42\"}. Providers are github, linear, and generic; resource types are pull_request, issue, preview, and generic.",
    "When you start or find a dev server, preview deploy, or other page the user will want to open, attach it with resource_type preview, for example reference_attach {target_type:\"session\", url:\"http://localhost:5173\", resource_type:\"preview\", title:\"Vite dev server\"}. Local URLs need no provider check.",
];

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "session_context",
            "session",
            "Read an agent session's worktrees (its own working directory first, then up to 10 linked worktrees, unpaginated), plus paginated assigned todos, attached scratchpads, and external references.",
        )
        .usage(NOTES)
        .reads()
        .handle(session_context);
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SessionContextArgs {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    session_id: Option<String>,
    // Pages the M5 sections.
    #[serde(default = "fifty")]
    #[schemars(range(min = 1, max = 100))]
    #[allow(dead_code)]
    limit: u32,
    #[serde(default)]
    #[schemars(range(min = 0))]
    #[allow(dead_code)]
    offset: u32,
}

fn fifty() -> u32 {
    50
}

#[derive(Serialize)]
struct SessionContext {
    session_id: String,
    worktrees: Items<SessionWorktree>,
}

#[derive(Serialize)]
struct Items<T> {
    items: Vec<T>,
    total: usize,
}

async fn session_context(call: Call, args: SessionContextArgs) -> laravel::Result<SessionContext> {
    let actor = ContextActor::of(&call.caller, args.project_id.as_deref()).await?;
    let Some(session_id) = args.session_id.or_else(|| actor.session_id.clone()) else {
        return Err(refused("session_id is required for owner requests"));
    };
    session_worktrees::require_session(&actor, &session_id).await?;
    let items = session_worktrees::list(&session_id).await?;
    Ok(SessionContext {
        session_id,
        worktrees: Items {
            total: items.len(),
            items,
        },
    })
}
