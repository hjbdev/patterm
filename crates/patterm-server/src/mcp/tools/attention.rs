//! Asking for the user's attention: `notify_user`, `notification_list` and
//! `request_close`. A child agent's requests go to its parent instead.
//!
//! Field comments here are `//`, not `///`: the TypeScript schemas had no
//! field descriptions, and doc comments would become them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agent_messages::AgentMessages;
use crate::mcp::{Call, Registry, refused};
use crate::notifications::{self, Dedupe, Raise, Raised, close_requests};
use patterm_protocol::notifications::{
    NotificationKind, NotificationListQuery, NotificationSource, NotificationUrgency,
};

pub fn register(registry: &mut Registry) {
    registry
        .tool(
            "notify_user",
            "cli.coordination",
            "Ask the user for attention when you are blocked on a human decision. Root agents reach the user in the app, on the desktop, and on subscribed phones; child agents are routed to their parent agent.",
        )
        .usage(&[
            "Use only when you need the user: a decision, credentials, approval, or a blocker you cannot resolve. Do not use it for routine progress updates.",
            "The notification belongs to your own process and clears when the user answers you.",
            "Child agents: the request goes to your parent as a message and the result has status routed_to_parent. Report final results with report_to_parent as usual.",
            "Agents without a parent, including detached agents, reach the user directly.",
            "Requests are rate-limited per process. Keep title short and put details in message.",
        ])
        .changes(&[])
        .handle(notify_user);

    registry
        .tool(
            "request_close",
            "cli.coordination",
            "Ask to be closed because your task is fully complete. Root agents wait for the user to allow it; child agents are routed to their parent agent.",
        )
        .usage(&[
            "Call it only when nothing is left to do: the work is finished, verified, and handed off (for example a PR is opened or merged), and you are not waiting on anything. Do not call it to end a turn or when you have open questions.",
            "Root agents: the user sees the request and chooses Close or Keep open. Keep open may arrive as a message with their reason; otherwise you simply stay open. A new message from the user withdraws the request.",
            "Child agents: the request goes to your parent as a message and the result has status routed_to_parent. Report results with report_to_parent first.",
        ])
        .handle(request_close);

    registry
        .tool(
            "notification_list",
            "notification",
            "List notifications for your project, open ones by default, to check whether a request is still waiting for the user.",
        )
        .usage(&["Read-only. Agents cannot mark notifications read or resolved; the user does that."])
        .reads()
        .handle(notification_list);
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Urgency {
    Low,
    #[default]
    Normal,
    High,
}

impl From<Urgency> for NotificationUrgency {
    fn from(urgency: Urgency) -> Self {
        match urgency {
            Urgency::Low => Self::Low,
            Urgency::Normal => Self::Normal,
            Urgency::High => Self::High,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NotifyUser {
    #[schemars(length(min = 1, max = 120))]
    title: String,
    #[serde(default)]
    #[schemars(length(max = 1000))]
    message: String,
    #[serde(default)]
    urgency: Urgency,
}

/// Agents notify only as themselves.
async fn notify_user(call: Call, args: NotifyUser) -> laravel::Result<Value> {
    let process_id = call
        .caller
        .process_id
        .as_deref()
        .ok_or_else(|| refused("notify_user requires an authenticated agent process"))?;
    let title = args.title.trim();
    if title.is_empty() {
        return Err(refused(
            "invalid arguments for notify_user: title must not be blank",
        ));
    }
    let messages = laravel::resolve::<AgentMessages>().await?;
    let raised = notifications::raise(
        &messages,
        Raise {
            process_id: Some(process_id),
            urgency: Some(args.urgency.into()),
            title: Some(title),
            body: Some(&args.message),
            dedupe: Dedupe::Off,
            ..Raise::new(NotificationSource::Mcp, NotificationKind::Attention)
        },
    )
    .await?;
    Ok(match raised {
        Raised::Raised { notification } => {
            json!({ "status": "raised", "notification_id": notification.id })
        }
        Raised::Updated { notification } => {
            json!({ "status": "updated", "notification_id": notification.id })
        }
        Raised::RateLimited { notification } => {
            json!({ "status": "rate_limited", "notification_id": notification.id })
        }
        other => serde_json::to_value(other)?,
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RequestClose {
    #[schemars(length(min = 1, max = 1000))]
    summary: String,
}

async fn request_close(
    call: Call,
    args: RequestClose,
) -> laravel::Result<close_requests::RequestClose> {
    let process_id = call
        .caller
        .process_id
        .as_deref()
        .ok_or_else(|| refused("request_close requires an authenticated agent process"))?;
    if args.summary.trim().is_empty() {
        return Err(refused(
            "invalid arguments for request_close: summary must not be blank",
        ));
    }
    let messages = laravel::resolve::<AgentMessages>().await?;
    close_requests::request(&messages, process_id, &args.summary).await
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NotificationList {
    #[schemars(length(min = 1, max = 200))]
    project_id: Option<String>,
    #[schemars(length(min = 1, max = 200))]
    process_id: Option<String>,
    #[serde(default)]
    include_resolved: bool,
    #[serde(default)]
    unread_only: bool,
    #[serde(default = "fifty")]
    #[schemars(range(min = 1, max = 200))]
    limit: u32,
    #[serde(default)]
    offset: u32,
    #[schemars(length(min = 3, max = 200))]
    cursor: Option<String>,
}

fn fifty() -> u32 {
    50
}

/// The caller's project's notifications; every project's for a workspace
/// caller that names none.
async fn notification_list(
    call: Call,
    args: NotificationList,
) -> laravel::Result<patterm_protocol::notifications::NotificationPage> {
    let project_id = call.caller.project_for(args.project_id.as_deref()).await?;
    notifications::list(&NotificationListQuery {
        project_id,
        process_id: args.process_id,
        include_resolved: Some(args.include_resolved),
        unread_only: Some(args.unread_only),
        limit: Some(args.limit),
        offset: Some(args.offset),
        cursor: args.cursor,
    })
    .await
}
