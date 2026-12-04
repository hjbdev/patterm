//! Notifications: `GET /api/notifications/state` (unread counts),
//! `GET /api/notifications` (history), `POST /api/notifications/read` and
//! `POST /api/notifications/resolve`, and `POST /api/notifications/test`;
//! the user's answer to a close request,
//! `POST /api/processes/{id}/close-request`; and Web Push devices:
//! `GET /api/push/key`, and `GET`, `POST` and `DELETE /api/push/subscriptions`.

use laravel::container::Inject;
use laravel::http::Json;
use laravel::routing::{Params, Router};
use patterm_protocol::notifications::{
    CloseRequestAnswer, CloseRequestAnswered, NotificationListQuery, NotificationPage,
    NotificationRead, NotificationResolve, NotificationState, NotificationTested,
    NotificationsUpdated,
};
use patterm_protocol::push::{
    PushPublicKey, PushSubscribe, PushSubscriptionSummary, PushUnsubscribe, PushUnsubscribed,
};

use super::{ApiJson, ApiQuery, PeerRelayed};
use crate::agent_messages::AgentMessages;
use crate::notifications::{self, Selection, close_requests};
use crate::pairing::Peers;
use crate::push::Push;
use crate::terminals::Terminals;

pub fn routes(route: &mut Router) {
    route.get("/notifications", list);
    route.get("/notifications/state", state);
    route.post("/notifications/read", read);
    route.post("/notifications/resolve", resolve);
    route.post("/notifications/test", test);
    route.get("/push/key", push_key);
    route.get("/push/subscriptions", push_subscriptions);
    route.post("/push/subscriptions", push_subscribe);
    route.delete("/push/subscriptions", push_unsubscribe);
    route.post("/processes/{process}/close-request", answer_close_request);
}

async fn test(messages: Inject<AgentMessages>) -> laravel::Result<Json<NotificationTested>> {
    Ok(Json(NotificationTested {
        raised: notifications::test(&messages).await?,
    }))
}

async fn push_key(push: Inject<Push>) -> laravel::Result<Json<PushPublicKey>> {
    Ok(Json(PushPublicKey {
        public_key: push.public_key()?,
    }))
}

async fn push_subscriptions(
    push: Inject<Push>,
) -> laravel::Result<Json<Vec<PushSubscriptionSummary>>> {
    Ok(Json(push.list().await?))
}

async fn push_subscribe(
    push: Inject<Push>,
    ApiJson(input): ApiJson<PushSubscribe>,
) -> laravel::Result<Json<PushSubscriptionSummary>> {
    Ok(Json(push.subscribe(input).await?))
}

/// By endpoint or ID, in the body: an endpoint is a URL, too long and too
/// private for a path.
async fn push_unsubscribe(
    push: Inject<Push>,
    ApiJson(input): ApiJson<PushUnsubscribe>,
) -> laravel::Result<Json<PushUnsubscribed>> {
    Ok(Json(PushUnsubscribed {
        removed: push.unsubscribe(&input.endpoint).await?,
    }))
}

async fn state(
    PeerRelayed(relayed): PeerRelayed,
    peers: Inject<Peers>,
) -> laravel::Result<Json<NotificationState>> {
    let unread = if relayed {
        notifications::unread().await?
    } else {
        crate::relay::notifications::unread(&peers).await?
    };
    Ok(Json(NotificationState { unread }))
}

async fn list(
    PeerRelayed(relayed): PeerRelayed,
    peers: Inject<Peers>,
    ApiQuery(query): ApiQuery<NotificationListQuery>,
) -> laravel::Result<Json<NotificationPage>> {
    let page = if relayed {
        notifications::list(&query).await?
    } else {
        crate::relay::notifications::list(&peers, &query).await?
    };
    Ok(Json(page))
}

async fn read(
    PeerRelayed(relayed): PeerRelayed,
    peers: Inject<Peers>,
    ApiJson(input): ApiJson<NotificationRead>,
) -> laravel::Result<Json<NotificationsUpdated>> {
    notifications::checked_ids(input.ids.as_deref())?;
    let updated = if relayed {
        notifications::mark_read(Selection {
            ids: input.ids.as_deref().unwrap_or_default(),
            process_id: input.process_id.as_deref(),
            session_id: input.session_id.as_deref(),
            all: input.all.unwrap_or(false),
            ..Selection::default()
        })
        .await?
    } else {
        crate::relay::notifications::read(&peers, &input).await?
    };
    Ok(Json(NotificationsUpdated { updated }))
}

async fn resolve(
    PeerRelayed(relayed): PeerRelayed,
    peers: Inject<Peers>,
    ApiJson(input): ApiJson<NotificationResolve>,
) -> laravel::Result<Json<NotificationsUpdated>> {
    notifications::checked_ids(input.ids.as_deref())?;
    let updated = if relayed {
        notifications::resolve(Selection {
            ids: input.ids.as_deref().unwrap_or_default(),
            process_id: input.process_id.as_deref(),
            ..Selection::default()
        })
        .await?
    } else {
        crate::relay::notifications::resolve(&peers, &input).await?
    };
    Ok(Json(NotificationsUpdated { updated }))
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
