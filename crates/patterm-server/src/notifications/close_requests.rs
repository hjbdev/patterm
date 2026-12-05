//! An agent that thinks its work is done asks to be closed, from the
//! TypeScript `CloseRequestActions`. Root agents wait for the user; children
//! ask their parent, which already decides when to close them.

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::notifications::{
    CloseRequestAnswer, CloseRequestAnswered, CloseRequestDecision, NotificationKind,
    NotificationSource,
};
use serde::Serialize;
use serde_json::json;

use super::text::{BODY_LIMIT, clean, display_name};
use super::{Dedupe, ProcessLookup, Raise, Selection, process_context, process_context_in};
use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::events::{self, DataChanged};
use crate::time::now_iso;
use crate::timeline::{Actor, ActorKind, TimelineEvent};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RequestClose {
    Requested,
    RoutedToParent { parent_process_id: String },
}

/// `request_close` from the agent running as `process_id`. `summary` is
/// what it finished, already checked to be 1 to 1,000 characters.
pub async fn request(app: &App, process_id: &str, summary: &str) -> AppResult<RequestClose> {
    let process = process_context(&app.db, process_id, ProcessLookup::Id)
        .await?
        .filter(|process| process.status == "running")
        .ok_or_else(|| crate::mcp::refused("request_close: your process is not running"))?;
    let summary = clean(Some(summary.trim()), BODY_LIMIT);
    let agent = Actor {
        kind: ActorKind::Agent,
        id: None,
    };

    if let Some(parent) = process
        .parent_process_id
        .as_deref()
        .filter(|_| process.parent_running != 0)
    {
        TimelineEvent {
            event_type: "agent.close_requested",
            project_id: Some(&process.project_id),
            session_id: process.session_id.as_deref(),
            process_id: Some(&process.id),
            actor: &agent,
            metadata: json!({ "routed_to_process_id": parent, "summary": summary }),
        }
        .append(&app.db)
        .await?;
        let text = [
            format!(
                "[Close requested by {} ({})]",
                process.id,
                display_name(&process.name)
            ),
            summary,
            "Close it with close_process once its work is settled, or send it follow-ups with send_message."
                .to_owned(),
        ]
        .join("\n");
        app.agent_messages
            .deliver(app, parent, &text, &process.id)
            .await
            .map_err(|error| error.into_http())?;
        return Ok(RequestClose::RoutedToParent {
            parent_process_id: parent.to_owned(),
        });
    }

    let mut tx = app.db.begin().await?;
    sqlx::query("update processes set close_requested_at = ?, close_request_summary = ? where id = ?")
        .bind(now_iso())
        .bind(&summary)
        .bind(&process.id)
        .execute(&mut *tx)
        .await?;
    TimelineEvent {
        event_type: "agent.close_requested",
        project_id: Some(&process.project_id),
        session_id: process.session_id.as_deref(),
        process_id: Some(&process.id),
        actor: &agent,
        metadata: json!({ "summary": summary }),
    }
    .append_in(&mut tx)
    .await?;
    tx.commit().await?;
    changed(app).await;
    // Agents call request_close mid-turn; the request is announced when the
    // turn ends, in place of the turn-finished notice.
    Ok(RequestClose::Requested)
}

/// Whether the agent has asked to be closed and is waiting for the user.
pub async fn pending(db: &Database, process_id: &str) -> AppResult<bool> {
    Ok(process_context(db, process_id, ProcessLookup::Id)
        .await?
        .is_some_and(|process| process.close_requested_at.is_some()))
}

/// Announces a pending request when the agent's turn ends.
pub async fn announce(app: &App, process_id: &str) -> AppResult<()> {
    let Some(process) = process_context(&app.db, process_id, ProcessLookup::Id)
        .await?
        .filter(|process| process.close_requested_at.is_some())
    else {
        return Ok(());
    };
    super::raise(
        app,
        Raise {
            process_id: Some(&process.id),
            title: Some("Ready to close"),
            body: Some(process.close_request_summary.as_deref().unwrap_or_default()),
            dedupe: Dedupe::Key("close_request".to_owned()),
            ..Raise::new(NotificationSource::Mcp, NotificationKind::Attention)
        },
    )
    .await?;
    Ok(())
}

/// The user talked to the agent again, or it started new work, so the
/// request is stale. Returns whether there was one.
pub async fn clear(app: &App, process_id: &str) -> AppResult<bool> {
    let cleared = sqlx::query(
        "update processes set close_requested_at = null, close_request_summary = null
         where id = ? and close_requested_at is not null",
    )
    .bind(process_id)
    .execute(app.db.write())
    .await?
    .rows_affected();
    if cleared == 0 {
        return Ok(false);
    }
    changed(app).await;
    Ok(true)
}

/// The user's answer: close the agent, or keep it open, optionally telling
/// it why.
pub async fn answer(
    app: &App,
    process_id: &str,
    answer: CloseRequestAnswer,
) -> AppResult<CloseRequestAnswered> {
    let feedback = answer
        .feedback
        .as_deref()
        .map(str::trim)
        .filter(|feedback| !feedback.is_empty());
    if feedback.is_some_and(|feedback| feedback.encode_utf16().count() > BODY_LIMIT) {
        return Err(crate::mcp::refused(format!(
            "feedback must be at most {BODY_LIMIT} characters"
        )));
    }
    let decision = match answer.decision {
        CloseRequestDecision::Close => "close",
        CloseRequestDecision::KeepOpen => "keep_open",
    };
    let mut tx = app.db.begin().await?;
    let process = process_context_in(&mut tx, process_id, ProcessLookup::Id)
        .await?
        .filter(|process| process.close_requested_at.is_some())
        .ok_or_else(|| crate::mcp::refused("This agent has no pending close request"))?;
    let claimed = sqlx::query(
        "update processes set close_requested_at = null, close_request_summary = null
         where id = ? and close_requested_at is not null",
    )
    .bind(&process.id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if claimed == 0 {
        return Err(crate::mcp::refused(
            "This agent has no pending close request",
        ));
    }
    TimelineEvent {
        event_type: "agent.close_answered",
        project_id: Some(&process.project_id),
        session_id: process.session_id.as_deref(),
        process_id: Some(&process.id),
        actor: &Actor::user(),
        metadata: json!({ "decision": decision, "feedback": feedback }),
    }
    .append_in(&mut tx)
    .await?;
    tx.commit().await?;

    changed(app).await;
    if answer.decision == CloseRequestDecision::Close {
        let closed = crate::processes::close(app, &process.id).await?;
        return Ok(CloseRequestAnswered::Closed {
            closed: closed.closed,
        });
    }

    super::resolve(
        app,
        Selection {
            process_id: Some(&process.id),
            kinds: &[NotificationKind::Attention, NotificationKind::TurnFinished],
            ..Selection::default()
        },
    )
    .await?;
    // Without a reason the agent is left idle rather than handed a new turn.
    if let Some(feedback) = feedback {
        app.agent_messages
            .deliver(
                app,
                &process.id,
                &format!("[Close request declined by the user]\n{feedback}"),
                &process.id,
            )
            .await
            .map_err(|error| error.into_http())?;
    }
    Ok(CloseRequestAnswered::KeptOpen { kept_open: true })
}

async fn changed(app: &App) {
    events::dispatch(
        app,
        DataChanged {
            topics: vec![ChangeTopic::Workbench],
        },
    )
    .await;
}
