//! Notifications: `GET /api/notifications/state` (unread counts),
//! `GET /api/notifications` (history), `POST /api/notifications/read` and
//! `POST /api/notifications/resolve`, and `POST /api/notifications/test`;
//! the user's answer to a close request,
//! `POST /api/processes/{id}/close-request`; and Web Push devices:
//! `GET /api/push/key`, and `GET`, `POST` and `DELETE /api/push/subscriptions`.

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use patterm_protocol::notifications::{
    CloseRequestAnswer, CloseRequestAnswered, NotificationListQuery, NotificationPage,
    NotificationRead, NotificationResolve, NotificationState, NotificationTested,
    NotificationsUpdated,
};
use patterm_protocol::push::{
    PushPublicKey, PushSubscribe, PushSubscriptionSummary, PushUnsubscribe, PushUnsubscribed,
};

use super::{ApiJson, ApiQuery, PeerRelayed};
use crate::app::App;
use crate::error::AppResult;
use crate::notifications::{self, Selection, close_requests};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/notifications", get(list))
        .route("/api/notifications/state", get(state))
        .route("/api/notifications/read", post(read))
        .route("/api/notifications/resolve", post(resolve))
        .route("/api/notifications/test", post(test))
        .route("/api/push/key", get(push_key))
        .route(
            "/api/push/subscriptions",
            get(push_subscriptions)
                .post(push_subscribe)
                .delete(push_unsubscribe),
        )
        .route(
            "/api/processes/{process}/close-request",
            post(answer_close_request),
        )
}

async fn test(State(app): State<App>) -> AppResult<Json<NotificationTested>> {
    Ok(Json(NotificationTested {
        raised: notifications::test(&app).await?,
    }))
}

async fn push_key(State(app): State<App>) -> AppResult<Json<PushPublicKey>> {
    Ok(Json(PushPublicKey {
        public_key: app.push.public_key()?,
    }))
}

async fn push_subscriptions(
    State(app): State<App>,
) -> AppResult<Json<Vec<PushSubscriptionSummary>>> {
    Ok(Json(app.push.list(&app.db).await?))
}

async fn push_subscribe(
    State(app): State<App>,
    ApiJson(input): ApiJson<PushSubscribe>,
) -> AppResult<Json<PushSubscriptionSummary>> {
    Ok(Json(app.push.subscribe(&app, input).await?))
}

/// By endpoint or ID, in the body: an endpoint is a URL, too long and too
/// private for a path.
async fn push_unsubscribe(
    State(app): State<App>,
    ApiJson(input): ApiJson<PushUnsubscribe>,
) -> AppResult<Json<PushUnsubscribed>> {
    Ok(Json(PushUnsubscribed {
        removed: app.push.unsubscribe(&app.db, &input.endpoint).await?,
    }))
}

async fn state(
    State(app): State<App>,
    PeerRelayed(relayed): PeerRelayed,
) -> AppResult<Json<NotificationState>> {
    let unread = if relayed {
        notifications::unread(&app.db).await?
    } else {
        crate::relay::notifications::unread(&app).await?
    };
    Ok(Json(NotificationState { unread }))
}

async fn list(
    State(app): State<App>,
    PeerRelayed(relayed): PeerRelayed,
    ApiQuery(query): ApiQuery<NotificationListQuery>,
) -> AppResult<Json<NotificationPage>> {
    let page = if relayed {
        notifications::list(&app.db, &query).await?
    } else {
        crate::relay::notifications::list(&app, &query).await?
    };
    Ok(Json(page))
}

async fn read(
    State(app): State<App>,
    PeerRelayed(relayed): PeerRelayed,
    ApiJson(input): ApiJson<NotificationRead>,
) -> AppResult<Json<NotificationsUpdated>> {
    notifications::checked_ids(input.ids.as_deref())?;
    let updated = if relayed {
        notifications::mark_read(
            &app,
            Selection {
                ids: input.ids.as_deref().unwrap_or_default(),
                process_id: input.process_id.as_deref(),
                session_id: input.session_id.as_deref(),
                all: input.all.unwrap_or(false),
                ..Selection::default()
            },
        )
        .await?
    } else {
        crate::relay::notifications::read(&app, &input).await?
    };
    Ok(Json(NotificationsUpdated { updated }))
}

async fn resolve(
    State(app): State<App>,
    PeerRelayed(relayed): PeerRelayed,
    ApiJson(input): ApiJson<NotificationResolve>,
) -> AppResult<Json<NotificationsUpdated>> {
    notifications::checked_ids(input.ids.as_deref())?;
    let updated = if relayed {
        notifications::resolve(
            &app,
            Selection {
                ids: input.ids.as_deref().unwrap_or_default(),
                process_id: input.process_id.as_deref(),
                ..Selection::default()
            },
        )
        .await?
    } else {
        crate::relay::notifications::resolve(&app, &input).await?
    };
    Ok(Json(NotificationsUpdated { updated }))
}

async fn answer_close_request(
    State(app): State<App>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<CloseRequestAnswer>,
) -> AppResult<Json<CloseRequestAnswered>> {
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
    Ok(Json(close_requests::answer(&app, &id, input).await?))
}
