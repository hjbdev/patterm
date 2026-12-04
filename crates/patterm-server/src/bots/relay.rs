//! What reaches a bot's thread besides the user: for now, `send_message`
//! from another agent to the assistant. The TypeScript `BotRelay` also
//! carries Focus digests, notification digests, routine reports and voice;
//! those arrive with their own cohort.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use laravel::db;
use laravel::http::StatusCode;
use patterm_protocol::bots::ASSISTANT_BOT_ID;
use serde_json::json;

use super::Bots;
use crate::agent_messages::{Typed, type_into};
use crate::database::APP_READ;
use crate::mcp::Caller;
use crate::mcp::refused;
use crate::timeline::{Actor, ActorKind, TimelineEvent};
use crate::timers::{Message, Timers};

/// Messages to the assistant are bounded per sender.
const BOT_MESSAGE_WINDOW: Duration = Duration::from_secs(60);
const BOT_MESSAGES_PER_WINDOW: usize = 6;
/// Messages to the assistant are bounded; the direct-hold action checks the
/// same limit, and the ordinary path keeps its existing rate window.
pub const BOT_MESSAGE_MAX_BYTES: usize = 8 * 1024;

/// A recorded message delivery and what happened to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub event_id: String,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Delivered,
    /// Held until a compaction or review turn ends.
    Queued(String),
    /// The native call may or may not have received it.
    Uncertain,
}

/// The send_message rate limit, kept in memory as the TypeScript action's
/// were: a restart forgets it.
#[derive(Default)]
pub struct Relay {
    recent: Mutex<HashMap<String, Vec<Recent>>>,
    next: AtomicU64,
}

struct Recent {
    at: Instant,
    id: u64,
}

impl Relay {
    /// Delivers an agent message to the assistant's live session, taking the
    /// report timers the message answers along and restoring them if it may
    /// not have arrived.
    async fn deliver(
        &self,
        sender: &Caller,
        from_process_id: &str,
        message: &str,
    ) -> laravel::Result<Delivery> {
        if focus_active().await? {
            return Err(refused(
                "send_message: the assistant is in Focus mode, and held message delivery is not available yet. Turn Focus off and try again.",
            ));
        }
        let process_id = laravel::resolve::<Bots>()
            .await?
            .current_process(ASSISTANT_BOT_ID)
            .await?
            .ok_or_else(|| refused("send_message: the assistant is not running"))?;
        if process_id == from_process_id {
            return Err(refused("send_message: the assistant cannot message itself"));
        }
        // Built before the slot is taken, so a failed read has nothing to
        // refund.
        let text = format!("{}\n{message}", heading(from_process_id).await?);
        let slot = self.reserve(from_process_id)?;
        let timers = laravel::resolve::<Timers>().await?;
        let taken = match timers
            .take_report_callbacks(
                &process_id,
                Some(Message {
                    from_process_id,
                    body: message,
                }),
            )
            .await
        {
            Ok(taken) => taken,
            Err(error) => {
                self.release(from_process_id, slot);
                return Err(error);
            }
        };
        let body = if taken.texts.is_empty() {
            text
        } else {
            format!("{text}\n\n{}", taken.texts.join("\n\n"))
        };
        let outcome = match type_into(&process_id, &body, false).await {
            Ok(Typed::Sent) => Outcome::Delivered,
            Ok(Typed::Queued(detail)) => Outcome::Queued(detail),
            Ok(Typed::Uncertain) => {
                timers.restore_taken(taken).await?;
                Outcome::Uncertain
            }
            Err(error) => {
                timers.restore_taken(taken).await?;
                self.release(from_process_id, slot);
                return Err(error);
            }
        };
        let event_id = record_message_sent(
            sender,
            &process_id,
            message,
            matches!(outcome, Outcome::Uncertain),
        )
        .await?;
        Ok(Delivery { event_id, outcome })
    }

    fn reserve(&self, from_process_id: &str) -> laravel::Result<u64> {
        let now = Instant::now();
        let mut recent = lock(&self.recent);
        let entries = recent.entry(from_process_id.to_owned()).or_default();
        entries.retain(|entry| now.duration_since(entry.at) < BOT_MESSAGE_WINDOW);
        if entries.len() >= BOT_MESSAGES_PER_WINDOW {
            return Err(refused(
                "send_message: too many messages to the assistant; wait a minute",
            ));
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        entries.push(Recent { at: now, id });
        Ok(id)
    }

    fn release(&self, from_process_id: &str, id: u64) {
        let mut recent = lock(&self.recent);
        if let Some(entries) = recent.get_mut(from_process_id) {
            entries.retain(|entry| entry.id != id);
            if entries.is_empty() {
                recent.remove(from_process_id);
            }
        }
    }
}

/// Delivers the message in a task of its own: an MCP caller that
/// disconnects must not leave taken report timers unsettled or the
/// durable sent record unwritten.
pub async fn deliver_agent_message(sender: &Caller, message: &str) -> laravel::Result<Delivery> {
    let Some(from_process_id) = sender.process_id.clone() else {
        return Err(refused(
            "send_message: only agents can message the assistant",
        ));
    };
    let (sender, message) = (sender.clone(), message.to_owned());
    detached(async move {
        let bots = laravel::resolve::<Bots>().await?;
        let relay = laravel::resolve::<Relay>().await?;
        bots.serial(
            ASSISTANT_BOT_ID,
            relay.deliver(&sender, &from_process_id, &message),
        )
        .await
    })
    .await
}

/// Whether the assistant's stored Focus setting is on. The direct-hold
/// action is internal and unwired, so public send_message still refuses
/// rather than holding a message no flush can reach.
async fn focus_active() -> laravel::Result<bool> {
    #[derive(Default, serde::Deserialize)]
    struct Stored {
        #[serde(default)]
        enabled: bool,
    }
    let stored = crate::settings::read_raw(&format!("bot.focus.v1:{ASSISTANT_BOT_ID}")).await?;
    Ok(stored
        .and_then(|json| serde_json::from_str::<Stored>(&json).ok())
        .is_some_and(|focus| focus.enabled))
}

/// The message's sender, as the assistant reads it. Never phrased as the
/// user.
async fn heading(from_process_id: &str) -> laravel::Result<String> {
    #[derive(db::FromRow)]
    struct Sender {
        name: Option<String>,
        project_name: Option<String>,
    }
    let sender: Option<Sender> = db::connection(APP_READ)?
        .query(
            "select coalesce(sessions.title, processes.name) as name,
               projects.name as project_name
             from processes left join projects on projects.id = processes.project_id
             left join sessions on sessions.process_id = processes.id
             where processes.id = ? order by sessions.started_at desc limit 1",
        )
        .bind(from_process_id)
        .select_one_as()
        .await?;
    let where_text = [
        sender.as_ref().and_then(|row| row.project_name.clone()),
        sender.and_then(|row| row.name),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" / ");
    let where_text = if where_text.is_empty() {
        String::new()
    } else {
        format!(" ({where_text})")
    };
    Ok(format!(
        "[agent message from {from_process_id}{where_text}, not the user]"
    ))
}

/// Records a message an agent sent, including an uncertain delivery. Part of
/// the delivery task so a disconnected caller can't lose it.
pub async fn record_message_sent(
    sender: &Caller,
    to_process_id: &str,
    body: &str,
    uncertain: bool,
) -> laravel::Result<String> {
    TimelineEvent {
        event_type: "message.sent",
        project_id: Some(&sender.project_id),
        session_id: Some(&sender.session_id),
        process_id: sender.process_id.as_deref(),
        actor: &Actor {
            kind: ActorKind::Agent,
            id: Some(sender.session_id.clone()),
        },
        metadata: if uncertain {
            json!({ "to_process_id": to_process_id, "body": body, "delivery": "uncertain" })
        } else {
            json!({ "to_process_id": to_process_id, "body": body })
        },
    }
    .append()
    .await
}

async fn detached<T: Send + 'static>(
    work: impl Future<Output = laravel::Result<T>> + Send + 'static,
) -> laravel::Result<T> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    laravel::task::spawn(async move {
        // The caller may have gone; the work is settled either way.
        sender.send(work.await).ok();
    });
    receiver.await.map_err(|_| {
        laravel::abort_with(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the message ended before it settled",
        )
    })?
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_slots_reserve_per_sender_and_refund_a_failure() {
        let relay = Relay::default();
        let slots: Vec<u64> = (0..BOT_MESSAGES_PER_WINDOW)
            .map(|_| relay.reserve("process_1").expect("a slot"))
            .collect();
        assert!(relay.reserve("process_1").is_err());
        assert!(relay.reserve("process_2").is_ok(), "senders are separate");
        relay.release("process_1", slots[0]);
        assert!(
            relay.reserve("process_1").is_ok(),
            "a refund frees the slot"
        );
    }
}
