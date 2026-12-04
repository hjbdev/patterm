//! Notifications: `GET /api/notifications/state` (unread counts),
//! `GET /api/notifications` (history), `POST /api/notifications/read` and
//! `POST /api/notifications/resolve`; and the user's answer to a close
//! request, `POST /api/processes/{id}/close-request`.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::notifications::{
    CloseRequestAnswer, CloseRequestAnswered, NotificationListQuery, NotificationPage,
    NotificationRead, NotificationResolve, NotificationState, NotificationsUpdated,
};

use super::{ApiJson, ApiQuery};
use crate::agent_messages::AgentMessages;
use crate::notifications::{self, Selection, close_requests};
use crate::terminals::Terminals;

/// The most records one read or resolve may name, as in TypeScript.
const MAX_IDS: usize = 200;

pub fn routes(route: &mut Router) {
    route.get("/notifications", list);
    route.get("/notifications/state", state);
    route.post("/notifications/read", read);
    route.post("/notifications/resolve", resolve);
    route.post("/processes/{process}/close-request", answer_close_request);
}

async fn state() -> laravel::Result<Json<NotificationState>> {
    Ok(Json(NotificationState {
        unread: notifications::unread().await?,
    }))
}

async fn list(
    ApiQuery(query): ApiQuery<NotificationListQuery>,
) -> laravel::Result<Json<NotificationPage>> {
    Ok(Json(notifications::list(&query).await?))
}

async fn read(
    ApiJson(input): ApiJson<NotificationRead>,
) -> laravel::Result<Json<NotificationsUpdated>> {
    let ids = checked_ids(input.ids.as_deref())?;
    let updated = notifications::mark_read(Selection {
        ids,
        process_id: input.process_id.as_deref(),
        session_id: input.session_id.as_deref(),
        all: input.all.unwrap_or(false),
        ..Selection::default()
    })
    .await?;
    Ok(Json(NotificationsUpdated { updated }))
}

async fn resolve(
    ApiJson(input): ApiJson<NotificationResolve>,
) -> laravel::Result<Json<NotificationsUpdated>> {
    let ids = checked_ids(input.ids.as_deref())?;
    let updated = notifications::resolve(Selection {
        ids,
        process_id: input.process_id.as_deref(),
        ..Selection::default()
    })
    .await?;
    Ok(Json(NotificationsUpdated { updated }))
}

fn checked_ids(ids: Option<&[String]>) -> laravel::Result<&[String]> {
    let ids = ids.unwrap_or_default();
    if ids.len() > MAX_IDS {
        return Err(crate::mcp::refused(format!(
            "ids: at most {MAX_IDS} notifications at a time"
        )));
    }
    if ids.iter().any(|id| id.is_empty() || id.len() > 200) {
        return Err(crate::mcp::refused("ids: each ID is 1 to 200 characters"));
    }
    Ok(ids)
}

async fn answer_close_request(
    messages: Inject<AgentMessages>,
    terminals: Inject<Terminals>,
    Params(id): Params<String>,
    ApiJson(input): ApiJson<CloseRequestAnswer>,
) -> laravel::Result<Json<CloseRequestAnswered>> {
    // Feedback is a prompt, so it needs the controlling client:
    // `patterm:agent:close-answer` on the socket.
    if input
        .feedback
        .as_deref()
        .is_some_and(|feedback| !feedback.trim().is_empty())
    {
        return Err(crate::mcp::refused(
            "Take control of this agent to keep it open with a reason",
        ));
    }
    Ok(Json(
        close_requests::answer(&messages, &terminals, &id, input).await?,
    ))
}
