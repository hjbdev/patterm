use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::json;
use sqlx::SqliteConnection;
use tokio::sync::{Notify, watch};
use uuid::Uuid;

use super::remote::{peer_name, remote_project};
use super::{
    GIVE_UP_AFTER, GIVE_UP_FAILURES, MESSAGE_MAX_BYTES, MESSAGE_TIMEOUT, MessageSender,
    MessageStatus, PeerMessageBounced, QUEUE_BYTES, QUEUE_ROWS, RETRY_MS, RemoteAddress,
    SendResult, Worker,
};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::pairing::PeerError;
use crate::pairing::hosts;
use crate::time::now_iso;
use crate::timeline::{Actor, ActorKind, TimelineEvent};
use crate::util::lock;

/// Queues a message for an agent on another host and waits, within the
/// message deadline, for the worker's first try. `send_message` calls it
/// for a host:process target.
pub async fn send(
    app: &App,
    sender: &MessageSender,
    target: &RemoteAddress,
    body: &str,
) -> AppResult<SendResult> {
    let Some(from) = sender.process_id.as_deref() else {
        return Err(AppError::refused(
            "send_message: only agents can message agents on other hosts",
        ));
    };
    if body.len() > MESSAGE_MAX_BYTES {
        return Err(AppError::refused(
            "send_message: messages to other hosts are limited to 64 KB; put details in a scratchpad and point to it",
        ));
    }
    // Fails early with the usual refusal; the enqueue checks again.
    remote_project(&app.db, &target.host_id, &sender.project_id).await?;
    let message_id = format!("pmsg_{}", Uuid::new_v4());
    let stamp = now_iso();
    // The waiter is in place before the row can reach the worker, so no
    // try of it finishes unseen.
    let worker = worker(app, &target.host_id);
    let mut progress = worker.progress.subscribe();
    let waiter = Waiter::new(&worker, &message_id);
    // The link is checked in the same writer transaction as the insert, so
    // an unpair either settles this message or comes first and refuses it.
    let mut tx = app.db.begin().await?;
    let linked = sqlx::query_scalar::<_, i64>(
        "select 1 from project_links where host_id = ? and project_id = ?",
    )
    .bind(&target.host_id)
    .bind(&sender.project_id)
    .fetch_optional(&mut *tx)
    .await?
    .is_some();
    let enqueued = if !linked {
        Enqueued::Unlinked
    } else {
        #[derive(sqlx::FromRow)]
        struct Waiting {
            rows: i64,
            bytes: Option<i64>,
        }
        let waiting = sqlx::query_as::<_, Waiting>(
            "select count(*) as rows, sum(length(cast(body as blob))) as bytes
             from peer_messages where direction = 'out' and host_id = ? and status = 'queued'",
        )
        .bind(&target.host_id)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(Waiting {
            rows: 0,
            bytes: None,
        });
        if waiting.rows >= QUEUE_ROWS
            || waiting.bytes.unwrap_or(0) + body.len() as i64 > QUEUE_BYTES
        {
            Enqueued::Full
        } else {
            sqlx::query(
                "insert into peer_messages
                   (id, direction, host_id, project_id, from_process_id, to_process_id, body,
                    status, created_at, updated_at)
                 values (?, 'out', ?, ?, ?, ?, ?, 'queued', ?, ?)",
            )
            .bind(&message_id)
            .bind(&target.host_id)
            .bind(&sender.project_id)
            .bind(from)
            .bind(&target.process_id)
            .bind(body)
            .bind(&stamp)
            .bind(&stamp)
            .execute(&mut *tx)
            .await?;
            TimelineEvent {
                event_type: "message.sent",
                project_id: Some(&sender.project_id),
                session_id: Some(&sender.session_id),
                process_id: Some(from),
                actor: &Actor {
                    kind: ActorKind::Agent,
                    id: Some(sender.session_id.clone()),
                },
                metadata: json!({
                    "to_host_id": target.host_id,
                    "to_process_id": target.process_id,
                    "body": body,
                    "peer_message_id": message_id,
                }),
            }
            .append_in(&mut tx)
            .await?;
            Enqueued::Queued
        }
    };
    tx.commit().await?;
    match enqueued {
        Enqueued::Queued => {}
        Enqueued::Full => {
            return Err(AppError::refused(format!(
                "send_message: too many messages are waiting for {}; wait until it reconnects.",
                target.name
            )));
        }
        Enqueued::Unlinked => {
            return Err(AppError::refused(format!(
                "This project is not linked with {}. Link it in Settings → Hosts.",
                target.name
            )));
        }
    }
    worker.wake.notify_one();
    let deadline = tokio::time::Instant::now() + MESSAGE_TIMEOUT + Duration::from_secs(5);
    // Its first try's outcome, once that try has finished, unless it waits
    // behind a head that failed or the host is offline.
    let (status, error) = loop {
        // The marks first, then the row: a try that finished before the
        // read has committed its outcome by then.
        let tried = waiter.tried();
        let stalled = worker.stalled.load(Ordering::Relaxed);
        let (status, error, _) = out_state(&app.db, &message_id).await?;
        if status != MessageStatus::Queued
            || tried
            || stalled
            || !app.peers.connected(&target.host_id)
        {
            break (status, error);
        }
        let changed = tokio::time::timeout_at(deadline, progress.changed()).await;
        if !matches!(changed, Ok(Ok(()))) {
            let (status, error, _) = out_state(&app.db, &message_id).await?;
            break (status, error);
        }
    };
    drop(waiter);
    let detail = match status {
        MessageStatus::Queued if app.peers.connected(&target.host_id) => Some(format!(
            "{} has not taken the message yet. It is queued for retry.",
            target.name
        )),
        MessageStatus::Queued => Some(format!(
            "{} is not connected. The message will be delivered when it reconnects.",
            target.name
        )),
        MessageStatus::Uncertain => Some(
            "The agent may or may not have received this message. Do not resend it blindly."
                .to_owned(),
        ),
        MessageStatus::Bounced => {
            Some(error.unwrap_or_else(|| "The message could not be delivered.".to_owned()))
        }
        MessageStatus::Delivered => None,
    };
    Ok(SendResult {
        status,
        peer_message_id: message_id,
        detail,
    })
}

/// A sender's place in its worker's `waiting`, removed on drop.
struct Waiter<'a> {
    worker: &'a Worker,
    id: &'a str,
}

impl<'a> Waiter<'a> {
    fn new(worker: &'a Worker, id: &'a str) -> Self {
        lock(&worker.waiting).insert(id.to_owned(), false);
        Self { worker, id }
    }

    /// Whether a try of this message has finished.
    fn tried(&self) -> bool {
        lock(&self.worker.waiting)
            .get(self.id)
            .copied()
            .unwrap_or(false)
    }
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        lock(&self.worker.waiting).remove(self.id);
    }
}

enum Enqueued {
    Queued,
    Full,
    Unlinked,
}

async fn out_state(
    db: &Database,
    message_id: &str,
) -> AppResult<(MessageStatus, Option<String>, i64)> {
    #[derive(sqlx::FromRow)]
    struct Row {
        status: String,
        error: Option<String>,
        attempts: i64,
    }
    let row = sqlx::query_as::<_, Row>(
        "select status, error, attempts from peer_messages where id = ? and direction = 'out'",
    )
    .bind(message_id)
    .fetch_optional(db.write())
    .await?
    .ok_or_else(|| AppError::status(StatusCode::INTERNAL_SERVER_ERROR))?;
    Ok((MessageStatus::parse(&row.status), row.error, row.attempts))
}

/// Starts the workers of hosts with messages waiting.
pub async fn start(app: &App) -> AppResult<()> {
    let hosts: Vec<String> = sqlx::query_scalar(
        "select distinct host_id from peer_messages where direction = 'out' and status = 'queued'",
    )
    .fetch_all(app.db.read())
    .await?;
    for host_id in hosts {
        wake(app, &host_id);
    }
    Ok(())
}

/// Wakes the host's worker, on connect or a new message.
pub fn wake(app: &App, host_id: &str) {
    let worker = worker(app, host_id);
    worker.reconnected.notify_waiters();
    worker.wake.notify_one();
}

/// The host's worker, started on first use.
fn worker(app: &App, host_id: &str) -> Arc<Worker> {
    let mut workers = lock(&app.peers.messaging().workers);
    if let Some(worker) = workers.get(host_id) {
        return Arc::clone(worker);
    }
    let worker = Arc::new(Worker {
        wake: Notify::new(),
        reconnected: Notify::new(),
        progress: watch::channel(0).0,
        waiting: Mutex::new(HashMap::new()),
        stalled: AtomicBool::new(false),
    });
    workers.insert(host_id.to_owned(), Arc::clone(&worker));
    let work_app = app.clone();
    let host_id = host_id.to_owned();
    let running = Arc::clone(&worker);
    tokio::spawn(async move { work(work_app, host_id, running).await });
    worker
}

#[derive(Clone, sqlx::FromRow)]
struct OutRow {
    pub(super) id: String,
    pub(super) host_id: String,
    pub(super) project_id: Option<String>,
    pub(super) from_process_id: String,
    pub(super) to_process_id: String,
    pub(super) body: String,
    pub(super) attempts: i64,
}

/// Sends the host's queue in order, one request at a time. A head that
/// fails on the link stays queued and is retried with the same ID.
async fn work(app: App, host_id: String, worker: Arc<Worker>) {
    let mut failures = 0usize;
    // The head the other host keeps failing: its ID, how often and since.
    let mut failing: Option<(String, u32, tokio::time::Instant)> = None;
    loop {
        if app.peers.is_stopping() {
            return;
        }
        let head = match head(&app.db, &host_id).await {
            Ok(head) => head,
            Err(error) => {
                tracing::error!(%error, "reading peer message queue failed");
                tokio::time::sleep(Duration::from_millis(RETRY_MS[2])).await;
                continue;
            }
        };
        let Some(row) = head else {
            failures = 0;
            worker.stalled.store(false, Ordering::Relaxed);
            if matches!(hosts::peer(&app.db, &host_id).await, Ok(None)) {
                lock(&app.peers.messaging().workers).remove(&host_id);
                return;
            }
            worker.wake.notified().await;
            continue;
        };
        if !app.peers.connected(&host_id) {
            worker.wake.notified().await;
            continue;
        }
        let outcome = match attempt(&app, &row).await {
            Ok(outcome) => outcome,
            Err(error) => {
                tracing::error!(%error, "peer message delivery attempt failed");
                Try::Again
            }
        };
        let settled = match outcome {
            Try::Settled => true,
            Try::Again => false,
            Try::Failed { status, message } => {
                let (count, since) = match &mut failing {
                    Some((id, count, since)) if *id == row.id => {
                        *count += 1;
                        (*count, *since)
                    }
                    _ => {
                        let now = tokio::time::Instant::now();
                        failing = Some((row.id.clone(), 1, now));
                        (1, now)
                    }
                };
                if count >= GIVE_UP_FAILURES || since.elapsed() >= GIVE_UP_AFTER {
                    give_up(&app, &row, status, &message).await
                } else {
                    false
                }
            }
        };
        worker.stalled.store(!settled, Ordering::Relaxed);
        if let Some(tried) = lock(&worker.waiting).get_mut(&row.id) {
            *tried = true;
        }
        worker.progress.send_modify(|count| *count += 1);
        if settled {
            failures = 0;
            continue;
        }
        // Nothing cuts the floor short; a new link may cut the rest.
        let delay = Duration::from_millis(RETRY_MS[failures.min(RETRY_MS.len() - 1)]);
        let floor = Duration::from_millis(RETRY_MS[0]);
        failures += 1;
        tokio::time::sleep(floor).await;
        tokio::select! {
            () = tokio::time::sleep(delay.saturating_sub(floor)) => {}
            () = worker.reconnected.notified() => {}
        }
    }
}

/// What one try of the head came to.
enum Try {
    /// It settled, or changed under the try.
    Settled,
    /// The link failed, or the other host was busy or unavailable: send it
    /// again with the same ID.
    Again,
    /// The other host failed with a 5xx other than 503.
    Failed { status: u16, message: String },
}

/// Settles a head the other host kept failing as `uncertain`, so the
/// queue moves on. True if it settled.
async fn give_up(app: &App, row: &OutRow, status: u16, message: &str) -> bool {
    let settled = async {
        let name = peer_name(&app.db, &row.host_id).await?;
        let message: String = message.chars().take(500).collect();
        let reason = format!(
            "{name} kept failing to take the message (HTTP {status}: {message}). It may or may not have arrived."
        );
        settle(
            app,
            row,
            MessageStatus::Uncertain,
            Some(&reason),
            Some(&name),
        )
        .await
    };
    match settled.await {
        Ok(()) => true,
        Err(error) => {
            tracing::error!(%error, "settling failed peer message failed");
            false
        }
    }
}

async fn head(db: &Database, host_id: &str) -> AppResult<Option<OutRow>> {
    Ok(sqlx::query_as::<_, OutRow>(
        "select id, host_id, project_id, from_process_id, to_process_id, body, attempts
         from peer_messages where direction = 'out' and host_id = ? and status = 'queued'
         order by created_at, rowid limit 1",
    )
    .bind(host_id)
    .fetch_optional(db.write())
    .await?)
}

#[derive(Deserialize)]
struct MessageReply {
    status: MessageStatus,
    #[serde(default)]
    error: Option<String>,
}

/// One try of the head.
async fn attempt(app: &App, row: &OutRow) -> AppResult<Try> {
    let earlier = row.attempts;
    // The try goes out on this generation or not at all, so a message an
    // unpair settled never reaches the pairing that replaced it.
    let Some(generation) = app.peers.generation(&row.host_id) else {
        return Ok(Try::Again);
    };
    // Counted only while it is still queued and linked, and the project it
    // goes to is read by that same statement: an unpair settles queued
    // messages and deletes the links in one transaction.
    let remote: Option<String> = sqlx::query_scalar(
        "update peer_messages set attempts = attempts + 1, updated_at = ?1
         where id = ?2 and direction = 'out' and status = 'queued'
           and exists (select 1 from project_links where host_id = ?3 and project_id = ?4)
         returning (select remote_project_id from project_links
                    where host_id = ?3 and project_id = ?4)",
    )
    .bind(now_iso())
    .bind(&row.id)
    .bind(&row.host_id)
    .bind(row.project_id.as_deref())
    .fetch_optional(app.db.write())
    .await?;
    let Some(remote) = remote else {
        // Settled meanwhile, or no longer linked: bounced then, unless an
        // earlier try may have delivered it. The settle is guarded on the
        // link still being gone, so one made meanwhile is left alone; the
        // next look at the head sees what changed.
        let reason = "The project is no longer linked with that host.";
        let status = if earlier == 0 {
            MessageStatus::Bounced
        } else {
            MessageStatus::Uncertain
        };
        settle_unlinked(app, row, status, reason).await?;
        return Ok(Try::Settled);
    };
    let reply = app
        .peers
        .request_via(
            &row.host_id,
            generation,
            "agents.message",
            Some(json!({
                "peer_message_id": row.id,
                "project_id": remote,
                "from_process_id": row.from_process_id,
                "to_process_id": row.to_process_id,
                "body": row.body,
            })),
            MESSAGE_TIMEOUT,
        )
        .await;
    match reply {
        Ok(value) => match serde_json::from_value::<MessageReply>(value) {
            Ok(reply) if reply.status != MessageStatus::Queued => {
                let error = reply
                    .error
                    .map(|error| error.chars().take(1000).collect::<String>());
                settle(app, row, reply.status, error.as_deref(), None).await?;
            }
            _ => {
                settle(
                    app,
                    row,
                    MessageStatus::Uncertain,
                    Some("The other host's answer could not be read."),
                    None,
                )
                .await?;
            }
        },
        // The link failed, or the other host was busy or never started the
        // request: the message may be sent again, with the same ID.
        Err(PeerError::Closed | PeerError::Timeout | PeerError::NotConnected | PeerError::Busy) => {
            return Ok(Try::Again);
        }
        // Unavailable, timed out or rate-limited there: it may be sent
        // again, with the same ID, for as long as that lasts.
        Err(PeerError::Remote {
            status: 503 | 408 | 429,
            ..
        }) => return Ok(Try::Again),
        Err(PeerError::Remote { status, message }) if status >= 500 => {
            return Ok(Try::Failed { status, message });
        }
        // Any other refusal (validation, permission, a missing target or
        // an ID conflict) is final: bounced when no earlier try could have
        // delivered it, uncertain when one might have.
        Err(PeerError::Remote { message, .. }) => {
            let status = if earlier == 0 {
                MessageStatus::Bounced
            } else {
                MessageStatus::Uncertain
            };
            settle(app, row, status, Some(&message), None).await?;
        }
    }
    Ok(Try::Settled)
}

/// Records an outcome, guarded on the message still being queued so a
/// reply and an unpair settle it once, whichever lands first. A bounce is
/// recorded on the timeline in the same transaction, then the sender and
/// the owner are told.
async fn settle(
    app: &App,
    row: &OutRow,
    status: MessageStatus,
    error: Option<&str>,
    host_name: Option<&str>,
) -> AppResult<()> {
    let name = match host_name {
        Some(name) => name.to_owned(),
        None => peer_name(&app.db, &row.host_id).await?,
    };
    settle_guarded(app, row, status, error, &name, false).await
}

/// [`settle`], only while the message's project is still not linked with
/// its host.
async fn settle_unlinked(
    app: &App,
    row: &OutRow,
    status: MessageStatus,
    reason: &str,
) -> AppResult<()> {
    let name = peer_name(&app.db, &row.host_id).await?;
    settle_guarded(app, row, status, Some(reason), &name, true).await
}

async fn settle_guarded(
    app: &App,
    row: &OutRow,
    status: MessageStatus,
    error: Option<&str>,
    name: &str,
    unlinked: bool,
) -> AppResult<()> {
    let reason = error.unwrap_or("The message could not be delivered.");
    let mut tx = app.db.begin().await?;
    let changed = sqlx::query(
        "update peer_messages set status = ?1, error = ?2, updated_at = ?3
         where id = ?4 and direction = 'out' and status = 'queued'
           and (not ?5 or not exists (select 1 from project_links
                                      where host_id = ?6 and project_id = ?7))",
    )
    .bind(status.as_str())
    .bind(error)
    .bind(now_iso())
    .bind(&row.id)
    .bind(i64::from(unlinked))
    .bind(&row.host_id)
    .bind(row.project_id.as_deref())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed == 1 {
        record_outcome_in(&mut tx, row, status, reason).await?;
    }
    tx.commit().await?;
    let settled = changed == 1;
    if settled && status == MessageStatus::Bounced {
        tell_bounced(app, row, name, reason).await;
    }
    Ok(())
}

/// The timeline row for a message that settled without being delivered:
/// `message.bounced`, or `message.uncertain` saying why it may not have
/// arrived. Run in the transaction that settled it.
async fn record_outcome_in(
    tx: &mut SqliteConnection,
    row: &OutRow,
    status: MessageStatus,
    reason: &str,
) -> AppResult<()> {
    let event_type = match status {
        MessageStatus::Bounced => "message.bounced",
        MessageStatus::Uncertain => "message.uncertain",
        MessageStatus::Queued | MessageStatus::Delivered => return Ok(()),
    };
    let Some(project_id) = row.project_id.as_deref() else {
        return Ok(());
    };
    TimelineEvent {
        event_type,
        project_id: Some(project_id),
        session_id: None,
        process_id: Some(&row.from_process_id),
        actor: &Actor {
            kind: ActorKind::System,
            id: None,
        },
        metadata: json!({
            "to_host_id": row.host_id,
            "to_process_id": row.to_process_id,
            "peer_message_id": row.id,
            "reason": reason,
        }),
    }
    .append_in(tx)
    .await
    .map(drop)
}

/// Tells the sender and the owner a message bounced, after the bounce
/// committed.
async fn tell_bounced(app: &App, row: &OutRow, name: &str, reason: &str) {
    let address = format!("{name}:{}", row.to_process_id);
    if let Some(deliver) = app.peers.messaging().deliver.get() {
        let text = format!("[delivery failed: your message to {address} bounced]\n{reason}");
        let _ = deliver(row.from_process_id.clone(), text).await;
    }
    events::dispatch(
        app,
        PeerMessageBounced {
            process_id: row.from_process_id.clone(),
            title: format!("Message to {address} bounced"),
            body: reason.to_owned(),
        },
    )
    .await;
}

/// Messages an unpair settled, to tell their senders once it commits.
pub struct Unpaired {
    name: String,
    reason: String,
    bounced: Vec<OutRow>,
}

/// Messages an unpair settled, to tell their senders once it commits.
pub(crate) async fn settle_unpaired_in(
    tx: &mut SqliteConnection,
    host_id: &str,
    name: &str,
) -> AppResult<Unpaired> {
    let reason = format!("{name} was unpaired before the message was delivered.");
    #[derive(sqlx::FromRow)]
    struct Settled {
        id: String,
        host_id: String,
        project_id: Option<String>,
        from_process_id: String,
        to_process_id: String,
        body: String,
        attempts: i64,
        status: String,
    }
    let settled = sqlx::query_as::<_, Settled>(
        "update peer_messages
           set status = case when attempts = 0 then 'bounced' else 'uncertain' end,
               error = ?, updated_at = ?
         where direction = 'out' and host_id = ? and status = 'queued'
         returning id, host_id, project_id, from_process_id, to_process_id, body, attempts,
                   status",
    )
    .bind(&reason)
    .bind(now_iso())
    .bind(host_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut bounced = Vec::new();
    for settled in settled {
        let status = MessageStatus::parse(&settled.status);
        let row = OutRow {
            id: settled.id,
            host_id: settled.host_id,
            project_id: settled.project_id,
            from_process_id: settled.from_process_id,
            to_process_id: settled.to_process_id,
            body: settled.body,
            attempts: settled.attempts,
        };
        record_outcome_in(tx, &row, status, &reason).await?;
        if status == MessageStatus::Bounced {
            bounced.push(row);
        }
    }
    Ok(Unpaired {
        name: name.to_owned(),
        reason,
        bounced,
    })
}

/// Tells the senders of the messages an unpair bounced.
pub async fn tell_unpaired(app: &App, unpaired: Unpaired) {
    for row in &unpaired.bounced {
        tell_bounced(app, row, &unpaired.name, &unpaired.reason).await;
    }
}

