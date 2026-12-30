//! The prompt ledger (TypeScript `IntegratedAgentService` submissions and
//! held prompts).
//!
//! - A prompt with a client message ID is reserved as `uncertain` before
//!   the native call and becomes `accepted` once the agent takes it, so a
//!   retry is answered, never sent twice, even across a restart.
//! - A prompt the agent can't take yet, because a turn that accepts no
//!   input is running, is held and sent once that turn ends. Prompts behind
//!   a held one wait their turn, so the agent reads them in order.
//! - A prompt that may have reached the agent is never sent again: it shows
//!   as unconfirmed until the transcript proves it arrived.
//!
//! One send runs per agent at a time. Bots' scoped prompts also go through
//! this path.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use patterm_protocol::agents::{AgentSent, DeliveryOutcome, DeliveryState};
use patterm_protocol::harness_host::{
    Command, GoalAction, Prompt, PromptAttachment, PromptOutcome, PromptReference,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use super::compaction::{self, Signal};
use super::{Agents, host_error, lock};
use crate::app::App;
use crate::bots::finished;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::hosts::HostError;
use crate::mentions::Granted;

mod focus;
#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test fixtures must succeed")]
mod focus_tests;
mod held;
mod store;

pub(super) use store::expose_interrupted;
use store::{conflict, held, next_held, record, remove_submission, submission};

/// Outcomes kept in full per agent; older ones keep only the id and hash.
pub(super) const SUBMISSION_WINDOW: i64 = 500;
/// A Focus digest names at most this many items; the rest are counted.
pub(super) const FOCUS_DIGEST_LIMIT: usize = 12;
/// One rendered Focus line's bound.
pub(super) const FOCUS_LINE_LIMIT: usize = 240;
/// When to ask the agent for its conversation's title after a prompt.
const TITLE_RETRY_DELAYS: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(45),
    Duration::from_secs(120),
];

/// A prompt as the server resolved it, stored as the TypeScript server
/// stored held prompts.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resolved {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default)]
    pub references: Vec<ResolvedReference>,
    #[serde(default)]
    pub attachments: Vec<ResolvedAttachment>,
    /// From someone other than the user or the agent's parent: the turn it
    /// starts leaves the agent's open notices alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preserve_attention: bool,
    /// A bot-bound prompt's immutable source scope, rechecked after wake
    /// and on held-queue replay. `source_scope` is the older
    /// single-scope form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_scope: Option<String>,
    /// Every project the prompt draws from, for multi-project timer and
    /// notification digests.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_scopes: Vec<String>,
    /// A routine report's user fallback if its project is revoked before
    /// native acceptance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_fallback: Option<crate::routines::launch::Fallback>,
    /// Distinguishes user chat / Discord turns from silent background wakeups
    /// on bots (`BotPresence` typing indicator).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_turn_origin: Option<crate::bots::presence::TurnOrigin>,
    /// Automatic 1-shot nudge sent when a bot turn ends without calling
    /// `send_chat_message`, `discord_reply`, or `stay_quiet`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_bot_nudge: bool,
    /// The owner wrote it to an agent on this host, so the threads of other projects it
    /// names open to that agent (`crate::mentions`). Kept while the prompt
    /// is held; never set for text from an agent, bot, timer or routine, or
    /// relayed from a paired host, whose IDs may name its own threads.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_owner: bool,
    /// Prompt originated from an untrusted external MCP event; persisted while
    /// held so replay still marks the bot session as acting on untrusted
    /// external context before native handoff.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub external_event: bool,
}

impl Resolved {
    /// Every source scope this prompt must still satisfy, primary first.
    pub(crate) fn scope_set(&self) -> Vec<&str> {
        let mut scopes: Vec<&str> = self.source_scopes.iter().map(String::as_str).collect();
        if let Some(scope) = self.source_scope.as_deref()
            && !scopes.contains(&scope)
        {
            scopes.push(scope);
        }
        scopes
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedReference {
    pub path: String,
    pub name: String,
    pub relative_path: String,
    #[serde(default)]
    pub directory: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedAttachment {
    pub path: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
}

impl Resolved {
    pub(crate) fn payload_hash(&self) -> String {
        self.hash()
    }

    /// The payload's identity: the same text and files hash the same.
    pub(super) fn hash(&self) -> String {
        let canonical = json!([
            self.text,
            self.references
                .iter()
                .map(|reference| json!([reference.relative_path, reference.path]))
                .collect::<Vec<_>>(),
            self.attachments
                .iter()
                .map(|attachment| json!([attachment.path, attachment.mime, attachment.size]))
                .collect::<Vec<_>>(),
        ]);
        hex::encode(Sha256::digest(canonical.to_string().as_bytes()))
    }

    /// Rows written before hashes were cryptographic stored this.
    pub(super) fn legacy_hash(&self) -> String {
        json!([
            self.text,
            self.references
                .iter()
                .map(|reference| reference.path.clone())
                .collect::<Vec<_>>(),
            self.attachments
                .iter()
                .map(|attachment| format!(
                    "{}:{}:{}",
                    attachment.path, attachment.mime, attachment.size
                ))
                .collect::<Vec<_>>(),
        ])
        .to_string()
    }

    fn files(&self) -> u32 {
        u32::try_from(self.references.len() + self.attachments.len()).unwrap_or(u32::MAX)
    }

    pub(super) fn prompt(&self, message_id: &str) -> Prompt {
        // A running harness can predate the server update. Only give it
        // attachments it already understands, so it cannot inline an archive.
        // Video already has its own path handling in all four adapters.
        let mut text = self.text.clone();
        let mut attachments = Vec::new();
        for file in &self.attachments {
            if !file.mime.starts_with("video/")
                && (file.size > crate::uploads::MAX_INLINE_BYTES as u64
                    || !crate::uploads::is_inline_attachment_mime(&file.mime))
            {
                let size = if file.size < 1024 * 1024 {
                    format!("{} KiB", file.size.div_ceil(1024))
                } else {
                    format!("{:.1} MiB", file.size as f64 / (1024.0 * 1024.0))
                };
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(&format!(
                    "[Attached file \"{}\" ({}, {}) is saved at {}. Patterm can't pass this file to you directly, so open that file with your own tools.]",
                    file.name, file.mime, size, file.path,
                ));
            } else {
                attachments.push(PromptAttachment {
                    path: file.path.clone().into(),
                    name: file.name.clone(),
                    mime: file.mime.clone(),
                    size: file.size,
                    data: None,
                });
            }
        }
        Prompt {
            client_message_id: message_id.to_owned(),
            text,
            references: self
                .references
                .iter()
                .map(|reference| PromptReference {
                    path: reference.path.clone().into(),
                    name: reference.name.clone(),
                    relative_path: reference.relative_path.clone(),
                    directory: reference.directory,
                })
                .collect(),
            attachments,
        }
    }
}

/// Why a send didn't end with the agent taking the prompt.
pub(super) enum Failed {
    Uncertain(String),
    Busy(String),
    Rejected(AppError),
    /// The source scope or bot purview was revoked before native handoff.
    Dropped,
}

/// The outcome of handing a Focus digest to the native host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FocusOutcome {
    /// An ordinary held prompt waits first, so the digest did not start.
    Backlog,
    /// The writer refused the digest: stale route, revoked scope, or Focus
    /// on. Nothing was sent and the claim stays unstarted.
    NotAdmitted,
    Accepted,
    Busy(String),
    /// The host refused before reaching the agent; the digest is released
    /// and may be attempted later.
    Rejected(String),
    /// It may have reached the agent; the digest is terminal and never sent
    /// again.
    Uncertain(String),
}

/// Dispatch and lifecycle transitions take the write lock. The single held
/// queue worker shares a read lock with composers, whose inserts are serialised
/// by the inner mutex so concurrent retries cannot both reserve an id.
type SendChain = tokio::sync::RwLock<tokio::sync::Mutex<()>>;

#[derive(Debug, Default)]
pub struct Ledger {
    chains: Mutex<HashMap<String, Arc<SendChain>>>,
    flushing: Mutex<HashMap<String, bool>>,
}

impl Ledger {
    fn chain(&self, process_id: &str) -> Arc<SendChain> {
        lock(&self.chains)
            .entry(process_id.to_owned())
            .or_default()
            .clone()
    }
}

impl Agents {
    /// The agent's send chain: prompts and turn commands go one at a time.
    pub(super) fn send_chain(&self, process_id: &str) -> Arc<SendChain> {
        self.ledger.chain(process_id)
    }

    /// Acquires the agent's send chain across a readiness transition (such as
    /// sandbox provisioning -> ready) so concurrent prompts serialize cleanly.
    pub(crate) async fn hold_send_chain(
        &self,
        process_id: &str,
    ) -> tokio::sync::OwnedRwLockWriteGuard<tokio::sync::Mutex<()>> {
        self.ledger.chain(process_id).write_owned().await
    }

    /// Whether a prompt waits to go to the agent: held, or being flushed.
    pub(super) async fn prompt_pending(&self, db: &Database, process_id: &str) -> AppResult<bool> {
        if lock(&self.ledger.flushing).contains_key(process_id) {
            return Ok(true);
        }
        Ok(next_held(db, process_id).await?.is_some())
    }

    /// A new prompt ID: a bare UUID, the key Patterm stores, as the
    /// TypeScript server did. Each harness adapter puts it in its native
    /// form (OpenCode adds `msg_`).
    fn new_message_id() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    /// Queues a prompt while a sandboxed agent is still provisioning, or
    /// refuses prompts once provisioning is cancelling/failed/destroyed.
    async fn send_during_sandbox_lifecycle(
        &self,
        app: &App,
        process_id: &str,
        sandbox_state: &str,
        resolved: Resolved,
    ) -> AppResult<AgentSent> {
        if sandbox_state != "provisioning" {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                format!(
                    "Sandbox process {process_id} is {sandbox_state} and cannot accept prompts"
                ),
            ));
        }
        let chain = self.ledger.chain(process_id);
        let _sending = chain.write().await;
        // Provisioning may have finished while waiting for the send lock.
        if self.session_of(process_id).is_some() {
            drop(_sending);
            return Box::pin(self.send(app, process_id, resolved)).await;
        }
        // Recheck persisted sandbox state INSIDE the send lock so a concurrent
        // failure, cancellation, or destroy that closed admission can never race
        // with enqueuing a new held prompt.
        let current_state = crate::sandboxes::store::find_row_by_process(&app.db, process_id)
            .await?
            .map(|row| row.state);
        if current_state.as_deref() != Some("provisioning") {
            let state_label = current_state.as_deref().unwrap_or("ended");
            return Err(AppError::http(
                StatusCode::CONFLICT,
                format!("Sandbox process {process_id} is {state_label} and cannot accept prompts"),
            ));
        }
        let hash = resolved.hash();
        let message_id = resolved
            .message_id
            .clone()
            .unwrap_or_else(Self::new_message_id);
        if let Some(existing) = held(&app.db, process_id, &message_id).await? {
            if existing.payload_hash.as_deref() != Some(hash.as_str()) {
                return Err(conflict(
                    "This message id was already used with a different payload",
                ));
            }
            return Ok(held_result(&message_id, &existing.turn_kind));
        }
        if let Some(known) = submission(&app.db, process_id, &message_id).await? {
            if known.payload_hash != hash && known.payload_hash != resolved.legacy_hash() {
                return Err(conflict(
                    "This message id was already used with a different payload",
                ));
            }
            if known.state == "accepted" {
                return Ok(known
                    .result
                    .as_deref()
                    .and_then(|result| serde_json::from_str(result).ok())
                    .unwrap_or(AgentSent {
                        delivery: DeliveryOutcome::Accepted,
                        message_id: Some(message_id),
                        error: None,
                    }));
            }
            return Ok(AgentSent {
                delivery: DeliveryOutcome::Uncertain,
                message_id: Some(message_id),
                error: Some(
                    known
                        .error
                        .unwrap_or_else(|| "Delivery could not be confirmed.".to_owned()),
                ),
            });
        }
        let sent = self
            .hold(
                app,
                process_id,
                &message_id,
                &resolved,
                &hash,
                Some("provisioning"),
            )
            .await?;
        app.sockets.send_to_subscribers(
            process_id,
            &patterm_protocol::socket::ServerEvent::ConversationEvents(
                patterm_protocol::agents::ConversationEvents {
                    process_id: process_id.to_owned(),
                    epoch: "sandbox:provisioning".to_owned(),
                    resync: true,
                    events: Vec::new(),
                },
            ),
        );
        Ok(sent)
    }

    /// Sends a prompt, or answers a retry of one already sent.
    ///
    /// For a sandboxed agent still provisioning asynchronously, prompts are
    /// accepted immediately into the held-prompt ledger (`DeliveryOutcome::Held`)
    /// with full `message_id` idempotency and delivered FIFO once after ready.
    pub async fn send(
        &self,
        app: &App,
        process_id: &str,
        resolved: Resolved,
    ) -> AppResult<AgentSent> {
        self.submit(app, process_id, resolved, false).await
    }

    pub(super) async fn submit(
        &self,
        app: &App,
        process_id: &str,
        resolved: Resolved,
        enqueue: bool,
    ) -> AppResult<AgentSent> {
        if resolved.text.trim().is_empty() && resolved.files() == 0 {
            return Err(AppError::refused("Message is empty"));
        }
        if self.session_of(process_id).is_none()
            && let Some(sandbox) =
                crate::sandboxes::store::find_row_by_process(&app.db, process_id).await?
        {
            return self
                .send_during_sandbox_lifecycle(app, process_id, &sandbox.state, resolved)
                .await;
        }
        self.live(process_id)?;
        let chain = self.ledger.chain(process_id);
        let (_exclusive, shared);
        let _admission;
        if enqueue {
            shared = chain.read().await;
            _admission = shared.lock().await;
            self.live(process_id)?;
        } else {
            _exclusive = chain.write().await;
        }
        let hash = resolved.hash();
        let Some(message_id) = resolved.message_id.clone() else {
            // Patterm's own IDs take the harness's native form: Claude and
            // Antigravity want a bare UUID, OpenCode `msg_…`.
            let message_id = Self::new_message_id();
            if next_held(&app.db, process_id).await?.is_some() {
                return self
                    .hold(app, process_id, &message_id, &resolved, &hash, None)
                    .await;
            }
            return self
                .dispatch(app, process_id, &message_id, &resolved, None)
                .await;
        };
        if let Some(held) = held(&app.db, process_id, &message_id).await? {
            if held.payload_hash.as_deref() != Some(hash.as_str()) {
                return Err(conflict(
                    "This message id was already used with a different payload",
                ));
            }
            return Ok(if held.state == "unconfirmed" {
                AgentSent {
                    delivery: DeliveryOutcome::Uncertain,
                    message_id: Some(message_id),
                    error: Some(
                        held.error
                            .unwrap_or_else(|| "Delivery could not be confirmed.".to_owned()),
                    ),
                }
            } else {
                held_result(&message_id, &held.turn_kind)
            });
        }
        if let Some(known) = submission(&app.db, process_id, &message_id).await? {
            if known.payload_hash != hash && known.payload_hash != resolved.legacy_hash() {
                return Err(conflict(
                    "This message id was already used with a different payload",
                ));
            }
            if known.state == "accepted" {
                return Ok(known
                    .result
                    .as_deref()
                    .and_then(|result| serde_json::from_str(result).ok())
                    .unwrap_or(AgentSent {
                        delivery: DeliveryOutcome::Accepted,
                        message_id: Some(message_id),
                        error: None,
                    }));
            }
            // Uncertain or forgotten: only the agent's own record settles it.
            if self.confirm_delivery(app, process_id, &message_id).await == DeliveryState::Accepted
            {
                let sent = accepted(&message_id);
                record(
                    &app.db,
                    process_id,
                    &message_id,
                    &hash,
                    "accepted",
                    Some(&sent),
                    None,
                )
                .await?;
                return Ok(sent);
            }
            let forgotten = known.state == "forgotten";
            return Ok(AgentSent {
                delivery: DeliveryOutcome::Uncertain,
                message_id: Some(message_id),
                error: Some(known.error.unwrap_or_else(|| {
                    if forgotten {
                        "This message id was used before and cannot be retried safely; check delivery or send again as a new message.".to_owned()
                    } else {
                        "Delivery could not be confirmed.".to_owned()
                    }
                })),
            });
        }
        if let Some(backlog) = next_held(&app.db, process_id).await? {
            return self
                .hold(
                    app,
                    process_id,
                    &message_id,
                    &resolved,
                    &hash,
                    Some(&backlog.turn_kind),
                )
                .await;
        }
        if enqueue {
            return self
                .hold(app, process_id, &message_id, &resolved, &hash, Some("send"))
                .await;
        }
        record(
            &app.db,
            process_id,
            &message_id,
            &hash,
            "uncertain",
            None,
            None,
        )
        .await?;
        self.dispatch(app, process_id, &message_id, &resolved, Some(&hash))
            .await
    }

    /// One native send, with its outcome recorded when `hash` names a
    /// reservation.
    async fn dispatch(
        &self,
        app: &App,
        process_id: &str,
        message_id: &str,
        resolved: &Resolved,
        hash: Option<&str>,
    ) -> AppResult<AgentSent> {
        match self
            .native_send(app, process_id, message_id, resolved)
            .await
        {
            Ok(was_active) => {
                let sent = accepted(message_id);
                self.admitted(app, process_id, resolved, was_active).await;
                if let Some(hash) = hash
                    && let Err(error) = record(
                        &app.db,
                        process_id,
                        message_id,
                        hash,
                        "accepted",
                        Some(&sent),
                        None,
                    )
                    .await
                {
                    // The agent has it; a later check confirms it.
                    tracing::warn!(%error, "a prompt's outcome could not be recorded");
                }
                Ok(sent)
            }
            Err(Failed::Uncertain(error)) => {
                if let Some(hash) = hash {
                    record(
                        &app.db,
                        process_id,
                        message_id,
                        hash,
                        "uncertain",
                        None,
                        Some(&error),
                    )
                    .await?;
                }
                Ok(AgentSent {
                    delivery: DeliveryOutcome::Uncertain,
                    message_id: Some(message_id.to_owned()),
                    error: Some(error),
                })
            }
            Err(Failed::Busy(turn_kind)) => {
                if hash.is_some() {
                    remove_submission(&app.db, process_id, message_id).await?;
                }
                let hash = resolved.hash();
                self.hold(
                    app,
                    process_id,
                    message_id,
                    resolved,
                    &hash,
                    Some(&turn_kind),
                )
                .await
            }
            Err(Failed::Rejected(error)) => {
                if hash.is_some() {
                    remove_submission(&app.db, process_id, message_id).await?;
                }
                Err(error)
            }
            Err(Failed::Dropped) => {
                if hash.is_some() {
                    remove_submission(&app.db, process_id, message_id).await?;
                }
                Ok(AgentSent {
                    delivery: DeliveryOutcome::Dropped,
                    message_id: Some(message_id.to_owned()),
                    error: Some(
                        "The source project is no longer in this bot's purview.".to_owned(),
                    ),
                })
            }
        }
    }

    async fn native_send(
        &self,
        app: &App,
        process_id: &str,
        message_id: &str,
        resolved: &Resolved,
    ) -> Result<bool, Failed> {
        // Before the harness can stream a status for this turn.
        {
            let mut preserved = lock(&self.preserved_attention);
            if resolved.preserve_attention {
                preserved.insert(process_id.to_owned());
            } else {
                preserved.remove(process_id);
            }
        }
        // A hibernated agent wakes first; one that can't never got the
        // prompt, and the caller hears why.
        if let Err(error) = self.ensure_awake(app, process_id).await {
            lock(&self.preserved_attention).remove(process_id);
            return Err(Failed::Rejected(error));
        }
        let was_active: bool = sqlx::query_scalar(
            "select activity not in ('idle', 'error') from processes where id = ?",
        )
        .bind(process_id)
        .fetch_optional(app.db.read())
        .await
        .ok()
        .flatten()
        .unwrap_or(false);
        let mut granted = Granted::default();
        let mut finished = None;
        let mut marked_external: Option<(String, bool)> = None;
        let result = match self.session_of(process_id) {
            Some(session_id) => {
                // The source scope is checked again after waking,
                // immediately before the native handoff.
                if !resolved.scope_set().is_empty()
                    && !crate::bots::relay::Relay::allow_held_prompt(app, process_id, resolved)
                        .await
                        .map_err(Failed::Rejected)?
                {
                    return Err(Failed::Dropped);
                }
                if !resolved.is_bot_nudge
                    && resolved.bot_turn_origin == Some(crate::bots::presence::TurnOrigin::User)
                    && let Ok(Some(bot_id)) = app.bots.bot_for(&app.db, process_id).await
                {
                    app.bots.mark_user_turn(app, &bot_id, process_id);
                }
                if resolved.external_event
                    && let Ok(Some(bot_id)) = app.bots.bot_for(&app.db, process_id).await
                {
                    let was_external = app
                        .bots
                        .has_external_context(&app.db, Some(&bot_id), process_id)
                        .await;
                    app.bots
                        .mark_external_context(&app.db, &bot_id, process_id)
                        .await;
                    app.auto_permissions.broker.on_turn_boundary(&session_id);
                    marked_external = Some((bot_id, was_external));
                }
                if resolved.from_owner {
                    granted = open_mentions(&app.db, process_id, &resolved.text).await;
                }
                let mut prompt = resolved.prompt(message_id);
                // A nudge only settles the last turn, and a slash command
                // would take the lines as its arguments.
                if !resolved.is_bot_nudge && !is_slash_command(&resolved.text) {
                    finished = take_finished(app, process_id).await;
                }
                if let Some(finished) = &finished {
                    finished.append_to(&mut prompt.text);
                }
                app.harnesses
                    .command(&session_id, Command::Prompt(prompt))
                    .await
            }
            None => {
                return Err(Failed::Rejected(
                    self.live(process_id)
                        .err()
                        .unwrap_or_else(|| conflict("The agent is not running")),
                ));
            }
        };
        let sent = match result {
            Ok(value) => outcome(value).map(drop),
            Err(HostError::Refused(message)) => Err(Failed::Rejected(conflict(message))),
            Err(error) => Err(Failed::Uncertain(error.to_string())),
        };
        if let Some((bot_id, was_external)) = marked_external
            && !was_external
            && matches!(
                &sent,
                Err(Failed::Busy(_) | Failed::Rejected(_) | Failed::Dropped)
            )
        {
            app.bots
                .clear_external_context(&app.db, Some(&bot_id), process_id)
                .await;
        }
        close_unsent_mentions(&app.db, &granted, &sent).await;
        if let Err(Failed::Busy(_) | Failed::Rejected(_)) = &sent
            && let Some(finished) = finished
        {
            finished.put_back(&app.db).await;
        }
        // No turn follows a refused prompt.
        if let Err(Failed::Rejected(_)) = &sent {
            lock(&self.preserved_attention).remove(process_id);
        }
        sent.map(|()| was_active)
    }

    /// Text typed to an agent by Patterm on someone's behalf: a message,
    /// a timer's callback, a parent's reply.
    pub async fn input(
        &self,
        app: &App,
        process_id: &str,
        text: &str,
        preserve_attention: bool,
    ) -> AppResult<AgentSent> {
        self.send(
            app,
            process_id,
            Resolved {
                text: text.to_owned(),
                preserve_attention,
                bot_turn_origin: Some(crate::bots::presence::TurnOrigin::Background),
                ..Resolved::default()
            },
        )
        .await
    }

    /// Direct user message to a bot (e.g., mirrored Discord DM/mention) that
    /// enables live user-turn typing presence and resets auto-nudge state.
    pub async fn send_bot_user_text(
        &self,
        app: &App,
        process_id: &str,
        text: &str,
    ) -> AppResult<AgentSent> {
        self.send(
            app,
            process_id,
            Resolved {
                text: text.to_owned(),
                bot_turn_origin: Some(crate::bots::presence::TurnOrigin::User),
                ..Resolved::default()
            },
        )
        .await
    }

    /// One-shot automatic nudge asking a bot to either call `send_chat_message`
    /// (`discord_reply` for Discord) or `stay_quiet` without resetting the nudge guard.
    pub async fn send_bot_nudge(
        &self,
        app: &App,
        process_id: &str,
        text: &str,
    ) -> AppResult<AgentSent> {
        self.send(
            app,
            process_id,
            Resolved {
                text: text.to_owned(),
                preserve_attention: true,
                is_bot_nudge: true,
                ..Resolved::default()
            },
        )
        .await
    }

    /// A bot-bound prompt with its immutable source scopes and, for a routine
    /// report, the user fallback a revoked project needs.
    pub async fn send_scoped(
        &self,
        app: &App,
        process_id: &str,
        text: &str,
        source_scopes: Vec<String>,
        routine_fallback: Option<crate::routines::launch::Fallback>,
    ) -> AppResult<AgentSent> {
        self.send(
            app,
            process_id,
            Resolved {
                text: text.to_owned(),
                source_scopes,
                routine_fallback,
                bot_turn_origin: Some(crate::bots::presence::TurnOrigin::Background),
                ..Resolved::default()
            },
        )
        .await
    }

    /// A parent's review of a child's request. Offers expire, so one is
    /// never held: it goes now, or the request moves on.
    pub async fn review_prompt(
        &self,
        app: &App,
        process_id: &str,
        text: &str,
        offer_id: &str,
    ) -> AppResult<()> {
        self.live(process_id)?;
        let chain = self.ledger.chain(process_id);
        let _sending = chain.write().await;
        let activity: Option<String> =
            sqlx::query_scalar("select activity from processes where id = ?")
                .bind(process_id)
                .fetch_optional(app.db.read())
                .await?;
        if !app.parent_requests.is_current(&app.db, offer_id).await?
            || next_held(&app.db, process_id).await?.is_some()
            || matches!(activity.as_deref(), Some("permission" | "question"))
        {
            return Err(conflict("Parent cannot review this offer now"));
        }
        let resolved = Resolved {
            text: text.to_owned(),
            ..Resolved::default()
        };
        // Offer IDs are UUIDs, so one offer always sends the same prompt ID.
        let message_id = offer_id.to_owned();
        match self
            .native_send(app, process_id, &message_id, &resolved)
            .await
        {
            Ok(was_active) => {
                self.admitted(app, process_id, &resolved, was_active).await;
                Ok(())
            }
            // The parent may have it: keep the offer's deadline rather than
            // escalate now or risk a second prompt.
            Err(Failed::Uncertain(_)) => Ok(()),
            Err(Failed::Busy(turn_kind)) => Err(conflict(format!(
                "Parent cannot review this offer now: it is running a {turn_kind} turn"
            ))),
            Err(Failed::Rejected(error)) => Err(error),
            Err(Failed::Dropped) => Err(conflict("Parent cannot review this offer now")),
        }
    }

    /// A command that starts a turn: a native slash command or a goal, which
    /// only the owner sends, or a compaction. It waits its place behind prompts, and a busy agent or
    /// an uncertain send is reported rather than retried. `opens_mentions`
    /// is `Resolved::from_owner` for its text.
    pub async fn turn_command(
        &self,
        app: &App,
        process_id: &str,
        command: Command,
        opens_mentions: bool,
    ) -> AppResult<serde_json::Value> {
        let session_id = self.live(process_id)?;
        let chain = self.ledger.chain(process_id);
        let _sending = chain.write().await;
        self.ensure_awake(app, process_id).await?;
        let compacting = matches!(&command, Command::Compact)
            || matches!(&command, Command::Command { name, .. } if name == "compact");
        // A goal that starts work counts as a turn, as a prompt does.
        let turn = matches!(&command, Command::Command { .. })
            || matches!(
                &command,
                Command::Goal {
                    action: GoalAction::Set | GoalAction::Resume,
                    ..
                }
            );
        if compacting {
            compaction::signal(app, process_id, Signal::Compact).await;
        }
        let slash = matches!(&command, Command::Command { .. });
        let granted = match &command {
            _ if !opens_mentions => Granted::default(),
            Command::Command { text, .. } => open_mentions(&app.db, process_id, text).await,
            Command::Goal {
                objective: Some(objective),
                ..
            } => open_mentions(&app.db, process_id, objective).await,
            _ => Granted::default(),
        };
        let result = match app.harnesses.command(&session_id, command).await {
            Ok(value) => outcome(value),
            Err(HostError::Refused(message)) => Err(Failed::Rejected(conflict(message))),
            Err(error) => Err(Failed::Uncertain(error.to_string())),
        };
        close_unsent_mentions(&app.db, &granted, &result).await;
        if compacting && result.is_err() {
            compaction::signal(app, process_id, Signal::CompactRejected).await;
        }
        // Some slash commands start no turn, such as a rename or a local
        // setting, so their activity comes from the native state.
        let reread = slash && !compacting;
        match result {
            Ok(value) => {
                let marked = if reread {
                    match app.harnesses.snapshot(&session_id).await {
                        Ok(subscribed) => {
                            self.mark_snapshot(app, process_id, &session_id, &subscribed.snapshot)
                                .await
                        }
                        Err(error) => Err(host_error(error)),
                    }
                } else {
                    self.mark_activity(app, process_id, "working", false).await
                };
                if let Err(error) = marked {
                    tracing::debug!(%error, "an agent's activity could not be marked");
                }
                if turn && !compacting {
                    compaction::signal(app, process_id, Signal::Turn).await;
                }
                Ok(value)
            }
            Err(Failed::Uncertain(error)) => Err(AppError::http(
                StatusCode::BAD_GATEWAY,
                format!(
                    "The agent may have received this; check the conversation before trying again. {error}"
                ),
            )),
            Err(Failed::Busy(turn_kind)) => Err(conflict(format!(
                "The agent is running a {turn_kind} turn and cannot take this yet; try again when it ends."
            ))),
            Err(Failed::Rejected(error)) => Err(error),
            Err(Failed::Dropped) => Err(conflict("The agent is no longer accepting this prompt")),
        }
    }

    /// The agent took a prompt: it's working unless a prompt still waits on
    /// the user, and its title may follow.
    async fn admitted(&self, app: &App, process_id: &str, resolved: &Resolved, was_active: bool) {
        self.admitted_inner(
            app,
            process_id,
            Some(&resolved.text),
            resolved.preserve_attention,
            resolved.bot_turn_origin,
            resolved.is_bot_nudge,
            resolved.from_owner,
            resolved.external_event,
            was_active,
        )
        .await;
    }

    /// The agent took an internal Focus digest. It starts work like any
    /// prompt, but never schedules a title refresh with rendered digest
    /// text: that would outlive the admission and could carry revoked
    /// content into a later native command.
    async fn focus_admitted(&self, app: &App, process_id: &str) {
        self.admitted_inner(
            app,
            process_id,
            None,
            false,
            Some(crate::bots::presence::TurnOrigin::Background),
            false,
            false,
            false,
            false,
        )
        .await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn admitted_inner(
        &self,
        app: &App,
        process_id: &str,
        title_prompt: Option<&str>,
        preserve_attention: bool,
        bot_turn_origin: Option<crate::bots::presence::TurnOrigin>,
        is_bot_nudge: bool,
        from_owner: bool,
        external_event: bool,
        was_active: bool,
    ) {
        if !is_bot_nudge {
            match bot_turn_origin {
                Some(crate::bots::presence::TurnOrigin::User) => {
                    if let Ok(Some(bot_id)) = app.bots.bot_for(&app.db, process_id).await {
                        app.bots.mark_user_turn(app, &bot_id, process_id);
                        if !external_event {
                            if was_active {
                                app.bots.defer_clear_external_context(process_id);
                            } else {
                                app.bots
                                    .clear_external_context(&app.db, Some(&bot_id), process_id)
                                    .await;
                            }
                        }
                    } else {
                        app.bots.clear_turn_nudge(process_id);
                    }
                }
                Some(crate::bots::presence::TurnOrigin::Background) => {
                    if let Ok(Some(bot_id)) = app.bots.bot_for(&app.db, process_id).await {
                        app.bots.mark_background_turn(app, &bot_id, process_id);
                    } else {
                        app.bots.clear_turn_nudge(process_id);
                    }
                }
                None => {
                    app.bots.clear_turn_nudge(process_id);
                    if from_owner
                        && !external_event
                        && let Ok(Some(bot_id)) = app.bots.bot_for(&app.db, process_id).await
                    {
                        if was_active {
                            app.bots.defer_clear_external_context(process_id);
                        } else {
                            app.bots
                                .clear_external_context(&app.db, Some(&bot_id), process_id)
                                .await;
                        }
                    }
                }
            }
        }
        // New work starts a new failure episode.
        if let Err(error) = crate::notifications::activity::prompt_dispatched(app, process_id).await
        {
            tracing::debug!(%error, "an agent's failure notice could not be resolved");
        }
        let waiting: Option<String> =
            sqlx::query_scalar("select activity from processes where id = ?")
                .bind(process_id)
                .fetch_optional(app.db.read())
                .await
                .ok()
                .flatten();
        if !matches!(waiting.as_deref(), Some("permission" | "question"))
            && let Err(error) = self
                .set_activity(app, process_id, "working", false, preserve_attention)
                .await
        {
            tracing::debug!(%error, "an agent's activity could not be marked");
        }
        compaction::signal(app, process_id, Signal::Turn).await;
        if let Some(prompt) = title_prompt {
            self.refresh_title(app, process_id, prompt);
        }
    }

    /// Asks the agent for its conversation's title a few times after a
    /// prompt, until it has one.
    fn refresh_title(&self, app: &App, process_id: &str, prompt: &str) {
        let app = app.clone();
        let process_id = process_id.to_owned();
        let prompt = prompt.to_owned();
        tokio::spawn(async move {
            for delay in TITLE_RETRY_DELAYS {
                tokio::time::sleep(delay).await;
                let Ok(title) = app
                    .agents
                    .command(
                        &app,
                        &process_id,
                        Command::Title {
                            prompt: prompt.clone(),
                        },
                    )
                    .await
                else {
                    return;
                };
                let Some(title) = title
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| title.as_str())
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                else {
                    continue;
                };
                let title: String = title.chars().take(500).collect();
                let updated = sqlx::query(
                    "update sessions set last_title = ? where process_id = ? and exited_at is null
                       and coalesce(last_title, '') != ?",
                )
                .bind(&title)
                .bind(&process_id)
                .bind(&title)
                .execute(app.db.write())
                .await;
                if let Ok(updated) = updated
                    && updated.rows_affected() > 0
                {
                    if let Some(session_id) = app.agents.session_of(&process_id) {
                        crate::search::reindex_session(&app.db, &session_id).await;
                    }
                    crate::events::data_changed(
                        &app,
                        &[patterm_protocol::changes::ChangeTopic::Workbench],
                    )
                    .await;
                }
                return;
            }
        });
    }
}

/// Whether `text` starts with a slash command, such as `/review`, rather than
/// an absolute path.
fn is_slash_command(text: &str) -> bool {
    let word = text.split_whitespace().next().unwrap_or_default();
    word.strip_prefix('/')
        .is_some_and(|name| !name.contains('/'))
}

/// Finished turns waiting for the bot in `process_id`, for a prompt about to
/// go to it. A failure costs only those lines, never the prompt.
async fn take_finished(app: &App, process_id: &str) -> Option<finished::Taken> {
    let taken = match app.bots.bot_for(&app.db, process_id).await {
        Ok(Some(bot_id)) => finished::take(&app.db, &bot_id).await,
        Ok(None) => return None,
        Err(error) => Err(error),
    };
    taken.unwrap_or_else(|error| {
        tracing::warn!(%error, process = process_id, "finished turns could not be read");
        None
    })
}

/// Opens the threads the owner's `text` names before the agent reads it. A
/// failure costs only that access, never the prompt.
async fn open_mentions(db: &Database, process_id: &str, text: &str) -> Granted {
    crate::mentions::grant(db, process_id, text)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, process = process_id, "mentioned threads could not be opened");
            Granted::default()
        })
}

/// Takes those grants back when the text definitely didn't reach the agent.
/// A held prompt makes them again when it is sent.
async fn close_unsent_mentions<T>(db: &Database, granted: &Granted, sent: &Result<T, Failed>) {
    if let Err(Failed::Busy(_) | Failed::Rejected(_) | Failed::Dropped) = sent
        && let Err(error) = crate::mentions::revoke(db, granted).await
    {
        tracing::warn!(%error, "an unsent prompt's mentions could not be closed");
    }
}

/// A command's result: a prompt outcome where the command reports one,
/// otherwise the driver's own answer.
pub(super) fn outcome(value: serde_json::Value) -> Result<serde_json::Value, Failed> {
    match serde_json::from_value::<PromptOutcome>(value.clone()) {
        Ok(PromptOutcome::Accepted { .. }) => Ok(value),
        Ok(PromptOutcome::Uncertain { error }) => Err(Failed::Uncertain(error)),
        Ok(PromptOutcome::Busy { turn_kind, .. }) => Err(Failed::Busy(turn_kind)),
        Err(error) => Err(Failed::Uncertain(format!(
            "unrecognised native acknowledgement: {error}"
        ))),
    }
}

pub(super) fn accepted(message_id: &str) -> AgentSent {
    AgentSent {
        delivery: DeliveryOutcome::Accepted,
        message_id: Some(message_id.to_owned()),
        error: None,
    }
}

pub(super) fn held_result(message_id: &str, turn_kind: &str) -> AgentSent {
    if turn_kind == "send" {
        return AgentSent {
            delivery: DeliveryOutcome::Held,
            message_id: Some(message_id.to_owned()),
            error: None,
        };
    }
    let turn = match turn_kind {
        "review" => "review".to_owned(),
        "compact" => "compaction".to_owned(),
        other => format!("{other} turn"),
    };
    AgentSent {
        delivery: DeliveryOutcome::Held,
        message_id: Some(message_id.to_owned()),
        error: Some(format!(
            "The agent is running a {turn} and cannot take messages yet. Patterm queued this one and sends it when the {turn} ends; do not resend it."
        )),
    }
}
