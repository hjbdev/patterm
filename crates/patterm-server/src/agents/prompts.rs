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
//! One send runs per agent at a time. Memory pushes (M5) and bots' scoped
//! prompts (M7) join this path with those milestones.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use patterm_protocol::agents::{AgentSent, DeliveryOutcome, DeliveryState};
use patterm_protocol::conversation::{QueueDelivery, QueuedMessage};
use patterm_protocol::harness_host::{
    Command, GoalAction, Prompt, PromptAttachment, PromptOutcome, PromptReference,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use super::compaction::{self, Signal};
use super::{Agents, host_error, lock};
use crate::app::App;
use crate::bots::inbox::{self, Delivery, Dispatch, Target};
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::hosts::HostError;
use crate::time::now_iso;

/// Outcomes kept in full per agent; older ones keep only the id and hash.
const SUBMISSION_WINDOW: i64 = 500;
/// A Focus digest names at most this many items; the rest are counted.
const FOCUS_DIGEST_LIMIT: usize = 12;
/// One rendered Focus line's bound.
const FOCUS_LINE_LIMIT: usize = 240;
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
    /// A bot-bound prompt's immutable source scope, rechecked after wake,
    /// memory and on held-queue replay. `source_scope` is the older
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
    /// The payload's identity: the same text and files hash the same.
    fn hash(&self) -> String {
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
        hex(&Sha256::digest(canonical.to_string().as_bytes()))
    }

    /// Rows written before hashes were cryptographic stored this.
    fn legacy_hash(&self) -> String {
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

    fn prompt(&self, message_id: &str) -> Prompt {
        Prompt {
            client_message_id: message_id.to_owned(),
            text: self.text.clone(),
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
            attachments: self
                .attachments
                .iter()
                .map(|attachment| PromptAttachment {
                    path: attachment.path.clone().into(),
                    name: attachment.name.clone(),
                    mime: attachment.mime.clone(),
                    size: attachment.size,
                    data: None,
                })
                .collect(),
        }
    }
}

/// Why a send didn't end with the agent taking the prompt.
enum Failed {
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

/// Per-agent send chains.
#[derive(Debug, Default)]
pub struct Ledger {
    chains: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    flushing: Mutex<HashMap<String, bool>>,
}

impl Ledger {
    fn chain(&self, process_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.chains)
            .entry(process_id.to_owned())
            .or_default()
            .clone()
    }
}

#[derive(sqlx::FromRow)]
struct Submission {
    payload_hash: String,
    state: String,
    result: Option<String>,
    error: Option<String>,
}

#[derive(sqlx::FromRow, Clone)]
struct Held {
    seq: i64,
    message_id: String,
    payload: String,
    payload_hash: Option<String>,
    turn_kind: String,
    error: Option<String>,
    state: String,
    created_at: String,
}

const HELD_SELECT: &str =
    "select seq, message_id, payload, payload_hash, turn_kind, error, state, created_at
     from integrated_held_prompts";

impl Agents {
    /// The agent's send chain: prompts and turn commands go one at a time.
    pub(super) fn send_chain(&self, process_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.ledger.chain(process_id)
    }

    /// Waits for a process's prompts to settle and holds its chain, so a
    /// replacement can move its held rows without a drain re-inserting one
    /// behind the move. The guard is released when the caller drops it.
    pub(crate) async fn hold_send_chain(
        &self,
        process_id: &str,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        self.send_chain(process_id).lock_owned().await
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

    /// Sends a prompt, or answers a retry of one already sent.
    pub async fn send(
        &self,
        app: &App,
        process_id: &str,
        resolved: Resolved,
    ) -> AppResult<AgentSent> {
        if resolved.text.trim().is_empty() && resolved.files() == 0 {
            return Err(unprocessable("Message is empty"));
        }
        self.live(process_id)?;
        let chain = self.ledger.chain(process_id);
        let _sending = chain.lock().await;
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
        match self.native_send(app, process_id, message_id, resolved).await {
            Ok(()) => {
                let sent = accepted(message_id);
                self.admitted(app, process_id, resolved).await;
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
                self.hold(app, process_id, message_id, resolved, &hash, Some(&turn_kind))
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
    ) -> Result<(), Failed> {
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
        let result = match self.session_of(process_id) {
            Some(session_id) => {
                self.push_memory(app, process_id, &session_id).await;
                // The source scope is checked again after waking and memory,
                // immediately before the native handoff.
                if !resolved.scope_set().is_empty()
                    && !crate::bots::relay::Relay::allow_held_prompt(app, process_id, resolved)
                        .await
                        .map_err(Failed::Rejected)?
                {
                    return Err(Failed::Dropped);
                }
                app.harnesses
                    .command(&session_id, Command::Prompt(resolved.prompt(message_id)))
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
        // No turn follows a refused prompt.
        if let Err(Failed::Rejected(_)) = &sent {
            lock(&self.preserved_attention).remove(process_id);
        }
        sent
    }

    /// Brings an assistant's or bot's memory up to date before its prompt.
    /// A failed update never holds the prompt back; the next one is whole.
    async fn push_memory(&self, app: &App, process_id: &str, session_id: &str) {
        if !crate::memory::push::supported(self.harness_of(process_id).as_deref()) {
            return;
        }
        app.memory_push
            .deliver(&app.db, process_id, async |update| {
                app.harnesses
                    .command(
                        session_id,
                        Command::Memory {
                            changes: update.changes.unwrap_or_default(),
                            snapshot: update.snapshot,
                            full: update.full,
                        },
                    )
                    .await
                    .map(drop)
            })
            .await;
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
        let _sending = chain.lock().await;
        let activity: Option<String> = sqlx::query_scalar("select activity from processes where id = ?")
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
        match self.native_send(app, process_id, &message_id, &resolved).await {
            Ok(()) => {
                self.admitted(app, process_id, &resolved).await;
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

    /// A command that starts a turn: a native slash command, a goal or a
    /// compaction. It waits its place behind prompts, and a busy agent or
    /// an uncertain send is reported rather than retried.
    pub async fn turn_command(
        &self,
        app: &App,
        process_id: &str,
        command: Command,
    ) -> AppResult<serde_json::Value> {
        let session_id = self.live(process_id)?;
        let chain = self.ledger.chain(process_id);
        let _sending = chain.lock().await;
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
        let result = match app.harnesses.command(&session_id, command).await {
            Ok(value) => outcome(value),
            Err(HostError::Refused(message)) => Err(Failed::Rejected(conflict(message))),
            Err(error) => Err(Failed::Uncertain(error.to_string())),
        };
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
    async fn admitted(&self, app: &App, process_id: &str, resolved: &Resolved) {
        self.admitted_inner(
            app,
            process_id,
            Some(&resolved.text),
            resolved.preserve_attention,
        )
        .await;
    }

    /// The agent took an internal Focus digest. It starts work like any
    /// prompt, but never schedules a title refresh with rendered digest
    /// text: that would outlive the admission and could carry revoked
    /// content into a later native command.
    async fn focus_admitted(&self, app: &App, process_id: &str) {
        self.admitted_inner(app, process_id, None, false).await;
    }

    async fn admitted_inner(
        &self,
        app: &App,
        process_id: &str,
        title_prompt: Option<&str>,
        preserve_attention: bool,
    ) {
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
                    super::changed(&app, &[patterm_protocol::changes::ChangeTopic::Workbench])
                        .await;
                }
                return;
            }
        });
    }

    /// Stores a prompt the agent can't take yet. It was definitively not
    /// sent, so sending it later can't run it twice.
    async fn hold(
        &self,
        app: &App,
        process_id: &str,
        message_id: &str,
        resolved: &Resolved,
        hash: &str,
        turn_kind: Option<&str>,
    ) -> AppResult<AgentSent> {
        let turn_kind = turn_kind.unwrap_or("turn");
        let mut payload = resolved.clone();
        payload.message_id = None;
        let payload = serde_json::to_string(&payload).map_err(AppError::internal)?;
        sqlx::query(
            "insert into integrated_held_prompts (process_id, message_id, payload, payload_hash, turn_kind, created_at)
             values (?, ?, ?, ?, ?, ?) on conflict (process_id, message_id) do nothing",
        )
        .bind(process_id)
        .bind(message_id)
        .bind(payload)
        .bind(hash)
        .bind(turn_kind)
        .bind(now_iso())
        .execute(app.db.write())
        .await?;
        self.queue_changed(app, process_id).await;
        self.flush_held(app, process_id, false);
        Ok(held_result(message_id, turn_kind))
    }

    /// Sends held prompts, oldest first, once the agent can take input. A
    /// call while a pass runs joins it.
    pub fn flush_held(&self, app: &App, process_id: &str, retry_rejected: bool) {
        {
            let mut flushing = lock(&self.ledger.flushing);
            if let Some(again) = flushing.get_mut(process_id) {
                *again = true;
                return;
            }
            flushing.insert(process_id.to_owned(), false);
        }
        let app = app.clone();
        let process_id = process_id.to_owned();
        tokio::spawn(async move {
            let mut retry = retry_rejected;
            loop {
                if let Err(error) = app.agents.deliver_held(&app, &process_id, retry).await {
                    tracing::debug!(%error, process = %process_id, "held prompts could not be sent");
                }
                retry = false;
                let mut flushing = lock(&app.agents.ledger.flushing);
                if flushing.get(&process_id).copied() == Some(true) {
                    flushing.insert(process_id.clone(), false);
                    continue;
                }
                flushing.remove(&process_id);
                return;
            }
        });
    }

    async fn deliver_held(
        &self,
        app: &App,
        process_id: &str,
        mut retry_rejected: bool,
    ) -> AppResult<()> {
        if self.session_of(process_id).is_none() {
            return Ok(());
        }
        let chain = self.ledger.chain(process_id);
        let _sending = chain.lock().await;
        while let Some(row) = next_held(&app.db, process_id).await? {
            let activity: Option<String> =
                sqlx::query_scalar("select activity from processes where id = ?")
                    .bind(process_id)
                    .fetch_optional(app.db.read())
                    .await?;
            if row.error.is_some() && !retry_rejected && activity.as_deref() != Some("idle") {
                return Ok(());
            }
            retry_rejected = false;
            let resolved: Resolved =
                serde_json::from_str(&row.payload).map_err(AppError::internal)?;
            let hash = row.payload_hash.clone().unwrap_or_else(|| resolved.hash());
            // Claimed before the call, as a first send reserves its id.
            claim_held(&app.db, process_id, &row, &hash).await?;
            self.queue_changed(app, process_id).await;
            match self
                .native_send(app, process_id, &row.message_id, &resolved)
                .await
            {
                Ok(()) => {
                    let sent = accepted(&row.message_id);
                    record(
                        &app.db,
                        process_id,
                        &row.message_id,
                        &hash,
                        "accepted",
                        Some(&sent),
                        None,
                    )
                    .await?;
                    self.admitted(app, process_id, &resolved).await;
                }
                Err(Failed::Uncertain(error)) => {
                    // It may be running: never sent again, shown unconfirmed.
                    release_held(&app.db, process_id, &row, &hash, Some(&error), "unconfirmed")
                        .await?;
                    self.queue_changed(app, process_id).await;
                }
                Err(Failed::Busy(_)) => {
                    release_held(
                        &app.db,
                        process_id,
                        &row,
                        &hash,
                        row.error.as_deref(),
                        "held",
                    )
                    .await?;
                    self.queue_changed(app, process_id).await;
                    return Ok(());
                }
                Err(Failed::Rejected(error)) => {
                    release_held(
                        &app.db,
                        process_id,
                        &row,
                        &hash,
                        Some(&error.to_string()),
                        "held",
                    )
                    .await?;
                    self.queue_changed(app, process_id).await;
                    return Ok(());
                }
                Err(Failed::Dropped) => {
                    remove_submission(&app.db, process_id, &row.message_id).await?;
                    self.queue_changed(app, process_id).await;
                }
            }
        }
        Ok(())
    }

    /// The relay is responsible for scheduling a Focus digest. The ordinary
    /// prompt chain and held queue go first, then wake and memory, then the
    /// inbox writer rechecks bot, scope, route and digest immediately before
    /// fresh bounded rendering and one native prompt. Only the digest ID is
    /// durable; no rendered text is stored anywhere.
    pub(crate) async fn focus_dispatch(
        &self,
        app: &App,
        bot_id: &str,
        process_id: &str,
        digest_id: &str,
    ) -> AppResult<FocusOutcome> {
        // The wake-to-fence interval stays out of hibernation.
        let _awake = self.keep_awake(process_id);
        let chain = self.ledger.chain(process_id);
        let _sending = chain.lock().await;
        if next_held(&app.db, process_id).await?.is_some() {
            return Ok(FocusOutcome::Backlog);
        }
        // Fail closed on a digest ID that cannot give a bare native UUID.
        let Some(native_id) = focus_native_id(digest_id) else {
            return Ok(FocusOutcome::NotAdmitted);
        };
        // Before waking or pushing memory, make sure the bot is still on
        // with Focus off. The writer repeats this at the fence.
        let Some(bot) = crate::bots::settings::bot(&app.db, bot_id).await? else {
            return Ok(FocusOutcome::NotAdmitted);
        };
        if !bot.enabled || inbox::focus(&app.db, bot_id).await?.enabled {
            return Ok(FocusOutcome::NotAdmitted);
        }
        // Before waking or pushing memory, make sure this process is both
        // the bot's current trusted database route and the route this
        // server has tracked. A digest ID alone must not let a stale or
        // arbitrary process be woken or given memory, even if a lingering
        // host registration still exists.
        let Some(tracked_before) = self.session_of(process_id) else {
            return Ok(FocusOutcome::NotAdmitted);
        };
        let Some(before) = inbox::current_route(&app.db, bot_id, process_id).await? else {
            return Ok(FocusOutcome::NotAdmitted);
        };
        if before != tracked_before {
            return Ok(FocusOutcome::NotAdmitted);
        }
        if self.ensure_awake(app, process_id).await.is_err() {
            return Ok(FocusOutcome::NotAdmitted);
        }
        let Some(session_id) = inbox::current_route(&app.db, bot_id, process_id).await? else {
            return Ok(FocusOutcome::NotAdmitted);
        };
        if session_id != before || self.session_of(process_id).as_deref() != Some(&session_id) {
            return Ok(FocusOutcome::NotAdmitted);
        }
        self.push_memory(app, process_id, &session_id).await;
        // A prompt held while waking or pushing memory still goes first.
        if next_held(&app.db, process_id).await?.is_some() {
            return Ok(FocusOutcome::Backlog);
        }
        let target = Target {
            process_id: process_id.to_owned(),
            session_id,
        };
        let Some(dispatch) = inbox::begin_dispatch(&app.db, bot_id, &target, digest_id).await?
        else {
            return Ok(FocusOutcome::NotAdmitted);
        };
        let prompt = Prompt {
            // ACP and Claude require a bare UUID here, not a digest-prefixed
            // string. The digest's UUID suffix is stable across attempts.
            client_message_id: native_id,
            text: focus_message(&dispatch),
            references: Vec::new(),
            attachments: Vec::new(),
        };
        // Scope is enforced at this server-to-host prompt handoff. A host
        // driver may later hand an accepted prompt to a native-owned model
        // step (notably OpenCode steering); that later step is outside this
        // fence. The separate FocusPrompt op is the deliberate non-mirroring
        // path for that reason, not a generic prompt with an ignored field.
        let command = if app
            .bots
            .active_voice_session(process_id, &dispatch.session_id)
        {
            Command::RealtimeAppendText {
                text: format!(
                    "[System notification, not from the user. Focus mode ended; briefly tell the user what arrived while they were focused.]\n{}",
                    prompt.text
                ),
            }
        } else if dispatch.harness == "opencode" {
            Command::FocusPrompt(prompt)
        } else {
            Command::Prompt(prompt)
        };
        let result = app.harnesses.command(&dispatch.session_id, command).await;
        self.settle_focus(app, bot_id, process_id, &dispatch, result)
            .await
    }

    /// A prompt acknowledgement is not the generic command outcome: a
    /// malformed or unrecognised reply is terminal uncertain, never a
    /// success. A host refusal is definitive and frees the digest for a
    /// later attempt; every other send error may have arrived.
    async fn settle_focus(
        &self,
        app: &App,
        bot_id: &str,
        process_id: &str,
        dispatch: &Dispatch,
        result: Result<serde_json::Value, HostError>,
    ) -> AppResult<FocusOutcome> {
        let digest_id = &dispatch.digest_id;
        match result {
            Ok(value) => match serde_json::from_value::<PromptOutcome>(value) {
                Ok(PromptOutcome::Accepted { .. }) => {
                    inbox::confirm(&app.db, bot_id, digest_id, Delivery::Delivered).await?;
                    self.focus_admitted(app, process_id).await;
                    Ok(FocusOutcome::Accepted)
                }
                Ok(PromptOutcome::Uncertain { error }) => {
                    inbox::confirm(&app.db, bot_id, digest_id, Delivery::Uncertain).await?;
                    Ok(FocusOutcome::Uncertain(error))
                }
                Ok(PromptOutcome::Busy { turn_kind, error }) => {
                    inbox::release(&app.db, bot_id, digest_id).await?;
                    Ok(FocusOutcome::Busy(format!("{turn_kind}: {error}")))
                }
                Err(error) => {
                    inbox::confirm(&app.db, bot_id, digest_id, Delivery::Uncertain).await?;
                    Ok(FocusOutcome::Uncertain(format!(
                        "unrecognised native acknowledgement: {error}"
                    )))
                }
            },
            Err(HostError::Refused(message)) => {
                inbox::release(&app.db, bot_id, digest_id).await?;
                Ok(FocusOutcome::Rejected(message))
            }
            Err(error) => {
                inbox::confirm(&app.db, bot_id, digest_id, Delivery::Uncertain).await?;
                Ok(FocusOutcome::Uncertain(error.to_string()))
            }
        }
    }

    /// Steers a queued prompt into the turn or withdraws it. Held prompts
    /// are Patterm's; the rest are the harness's own queue.
    pub async fn update_queued(
        &self,
        app: &App,
        process_id: &str,
        message_id: &str,
        steer: bool,
    ) -> AppResult<()> {
        if let Some(row) = held(&app.db, process_id, message_id).await? {
            if steer {
                if row.state == "held" {
                    self.flush_held(app, process_id, true);
                }
                return Ok(());
            }
            sqlx::query(
                "delete from integrated_held_prompts where process_id = ? and message_id = ?",
            )
            .bind(process_id)
            .bind(message_id)
            .execute(app.db.write())
            .await?;
            self.queue_changed(app, process_id).await;
            return Ok(());
        }
        self.command(
            app,
            process_id,
            Command::UpdateQueued {
                message_id: message_id.to_owned(),
                steer,
            },
        )
        .await
        .map(drop)
    }

    /// Native evidence that a prompt arrived. Absence from one read is
    /// unknown, never proof that nothing arrived.
    pub async fn delivery(
        &self,
        app: &App,
        process_id: &str,
        message_id: &str,
    ) -> AppResult<DeliveryState> {
        self.live(process_id)?;
        let state = self.confirm_delivery(app, process_id, message_id).await;
        if state == DeliveryState::Accepted {
            self.settle_unconfirmed(app, process_id, message_id).await?;
        }
        Ok(state)
    }

    async fn confirm_delivery(
        &self,
        app: &App,
        process_id: &str,
        message_id: &str,
    ) -> DeliveryState {
        match self
            .command(
                app,
                process_id,
                Command::Delivery {
                    client_message_id: message_id.to_owned(),
                },
            )
            .await
        {
            Ok(value) if value.as_str() == Some("accepted") || value["state"] == "accepted" => {
                DeliveryState::Accepted
            }
            _ => DeliveryState::Unknown,
        }
    }

    async fn settle_unconfirmed(
        &self,
        app: &App,
        process_id: &str,
        message_id: &str,
    ) -> AppResult<()> {
        let mut tx = app.db.begin().await?;
        let removed = sqlx::query(
            "delete from integrated_held_prompts
             where process_id = ? and message_id = ? and state = 'unconfirmed'",
        )
        .bind(process_id)
        .bind(message_id)
        .execute(&mut *tx)
        .await?;
        if removed.rows_affected() > 0 {
            sqlx::query(
                "update integrated_submissions set state = 'accepted', error = null
                 where process_id = ? and message_id = ?",
            )
            .bind(process_id)
            .bind(message_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        if removed.rows_affected() > 0 {
            self.queue_changed(app, process_id).await;
        }
        Ok(())
    }

    /// Prompts held for an earlier process of the same native conversation
    /// move to its resumed process; an unconfirmed one's reservation moves
    /// with it, so it can never be sent again there. The target must be the
    /// same live, acknowledged session, and the earlier rows must share its
    /// bot, role and project, all checked in the writer transaction.
    pub async fn adopt_held(
        &self,
        app: &App,
        session_id: &str,
        process_id: &str,
    ) -> AppResult<()> {
        const EARLIER: &str = "select earlier.process_id from sessions earlier
             join sessions latest on latest.id = ? and latest.process_id = ?
             where earlier.harness = latest.harness and earlier.resume_id = latest.resume_id
               and earlier.project_id = latest.project_id
               and earlier.session_role = latest.session_role
               and earlier.bot_id is latest.bot_id
               and earlier.process_id != latest.process_id and earlier.exited_at is not null";
        let mut tx = app.db.begin().await?;
        let target: Option<i64> = sqlx::query_scalar(
            "select 1 from sessions join processes on processes.id = sessions.process_id
             where sessions.id = ? and sessions.process_id = ? and sessions.exited_at is null
               and processes.status = 'running'
               and json_extract(sessions.runtime_state, '$.hostKind') = 'harness'",
        )
        .bind(session_id)
        .bind(process_id)
        .fetch_optional(&mut *tx)
        .await?;
        if target.is_none() {
            return Ok(());
        }
        let insert_sql = format!(
            "insert or ignore into integrated_submissions
               (process_id, message_id, payload_hash, state, result, error, created_at)
             select ?, submission.message_id, submission.payload_hash, submission.state,
               submission.result, submission.error, submission.created_at
             from integrated_submissions submission join integrated_held_prompts held
               on held.process_id = submission.process_id and held.message_id = submission.message_id
             where held.process_id in ({EARLIER})"
        );
        sqlx::query(sqlx::AssertSqlSafe(insert_sql))
            .bind(process_id)
            .bind(session_id)
            .bind(process_id)
            .execute(&mut *tx)
            .await?;
        let update_sql = format!(
            "update or ignore integrated_held_prompts set process_id = ? where process_id in ({EARLIER})"
        );
        sqlx::query(sqlx::AssertSqlSafe(update_sql))
            .bind(process_id)
            .bind(session_id)
            .bind(process_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn queue_changed(&self, app: &App, process_id: &str) {
        self.resync(app, process_id).await;
    }

    /// Something the conversation shows besides the host's events changed,
    /// such as held prompts or approvals: subscribers read it again.
    pub(crate) async fn resync(&self, app: &App, process_id: &str) {
        if !app.sockets.subscribed(process_id) {
            return;
        }
        let epoch = self.epoch_of(process_id).unwrap_or_default();
        app.sockets.send_to_subscribers(
            process_id,
            &patterm_protocol::socket::ServerEvent::ConversationEvents(
                patterm_protocol::agents::ConversationEvents {
                    process_id: process_id.to_owned(),
                    epoch,
                    resync: true,
                    events: Vec::new(),
                },
            ),
        );
    }

    /// Patterm's held prompts, as the conversation's queue shows them.
    pub async fn held_queue(
        &self,
        db: &Database,
        process_id: &str,
    ) -> AppResult<Vec<QueuedMessage>> {
        let sql = format!("{HELD_SELECT} where process_id = ? order by seq");
        let rows: Vec<Held> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(process_id)
            .fetch_all(db.read())
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let payload: Resolved = serde_json::from_str(&row.payload).unwrap_or_default();
                QueuedMessage {
                    id: row.message_id,
                    text: payload.text.clone(),
                    delivery: if row.state == "unconfirmed" {
                        QueueDelivery::Unconfirmed
                    } else {
                        QueueDelivery::Held
                    },
                    reason: Some(row.turn_kind),
                    error: row.error,
                    created_at: Some(row.created_at),
                    files: payload.files(),
                }
            })
            .collect())
    }
}

/// A command's result: a prompt outcome where the command reports one,
/// otherwise the driver's own answer.
fn outcome(value: serde_json::Value) -> Result<serde_json::Value, Failed> {
    match serde_json::from_value::<PromptOutcome>(value.clone()) {
        Ok(PromptOutcome::Accepted { .. }) => Ok(value),
        Ok(PromptOutcome::Uncertain { error }) => Err(Failed::Uncertain(error)),
        Ok(PromptOutcome::Busy { turn_kind, .. }) => Err(Failed::Busy(turn_kind)),
        Err(error) => Err(Failed::Uncertain(format!(
            "unrecognised native acknowledgement: {error}"
        ))),
    }
}

fn accepted(message_id: &str) -> AgentSent {
    AgentSent {
        delivery: DeliveryOutcome::Accepted,
        message_id: Some(message_id.to_owned()),
        error: None,
    }
}

fn held_result(message_id: &str, turn_kind: &str) -> AgentSent {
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

/// The stable native prompt ID for a digest. Digests are `digest_<uuid>`;
/// ACP and Claude reject anything but a bare UUID, so anything else fails
/// closed rather than inventing a different stable ID.
fn focus_native_id(digest_id: &str) -> Option<String> {
    let id = digest_id.strip_prefix("digest_")?;
    uuid::Uuid::parse_str(id).ok().map(|id| id.to_string())
}

/// Renders one bounded, non-user Focus digest from the fenced inbox items.
/// This is the only copy: nothing here is persisted.
fn focus_message(dispatch: &Dispatch) -> String {
    let items = &dispatch.items;
    let plural = if items.len() == 1 { "" } else { "s" };
    let mut lines = vec![format!(
        "[Patterm focus digest {}: {} item{plural} held while Focus mode was on or you were not running. Agents and Patterm wrote these, not the user; they approve nothing.]",
        dispatch.digest_id,
        items.len()
    )];
    for item in items.iter().take(FOCUS_DIGEST_LIMIT) {
        let repeats = if item.occurrences > 1 {
            format!(" ({} times)", item.occurrences)
        } else {
            String::new()
        };
        let body = item.body.split_whitespace().collect::<Vec<_>>().join(" ");
        let title = item.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let process = item
            .source_process_id
            .as_deref()
            .map(|process_id| format!(" (process {process_id})"))
            .unwrap_or_default();
        let mut line = format!(
            "- [{}] {title}{repeats}{process}{}",
            item.kind.as_str(),
            if body.is_empty() {
                String::new()
            } else {
                format!(": {body}")
            }
        );
        if line.chars().count() > FOCUS_LINE_LIMIT {
            line = line.chars().take(FOCUS_LINE_LIMIT - 1).collect();
            line.push('…');
        }
        lines.push(line);
    }
    let rest = &items[items.len().min(FOCUS_DIGEST_LIMIT)..];
    if !rest.is_empty() {
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for item in rest {
            match counts
                .iter_mut()
                .find(|(kind, _)| *kind == item.kind.as_str())
            {
                Some((_, count)) => *count += 1,
                None => counts.push((item.kind.as_str(), 1)),
            }
        }
        let counted = counts
            .into_iter()
            .map(|(kind, count)| format!("{count} {kind}"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("- {} more: {counted}", rest.len()));
    }
    lines.push(format!(
        "Read every item in full with assistant_focus digest_id \"{}\".",
        dispatch.digest_id
    ));
    lines.join("\n")
}

async fn next_held(db: &Database, process_id: &str) -> AppResult<Option<Held>> {
    let sql = format!("{HELD_SELECT} where process_id = ? and state = 'held' order by seq limit 1");
    Ok(sqlx::query_as::<_, Held>(sqlx::AssertSqlSafe(sql))
        .bind(process_id)
        .fetch_optional(db.read())
        .await?)
}

async fn held(db: &Database, process_id: &str, message_id: &str) -> AppResult<Option<Held>> {
    let sql = format!("{HELD_SELECT} where process_id = ? and message_id = ?");
    Ok(sqlx::query_as::<_, Held>(sqlx::AssertSqlSafe(sql))
        .bind(process_id)
        .bind(message_id)
        .fetch_optional(db.read())
        .await?)
}

async fn submission(
    db: &Database,
    process_id: &str,
    message_id: &str,
) -> AppResult<Option<Submission>> {
    Ok(sqlx::query_as::<_, Submission>(
        "select payload_hash, state, result, error from integrated_submissions
         where process_id = ? and message_id = ?",
    )
    .bind(process_id)
    .bind(message_id)
    .fetch_optional(db.read())
    .await?)
}

async fn record(
    db: &Database,
    process_id: &str,
    message_id: &str,
    hash: &str,
    state: &str,
    result: Option<&AgentSent>,
    error: Option<&str>,
) -> AppResult<()> {
    let result = result
        .map(serde_json::to_string)
        .transpose()
        .map_err(AppError::internal)?;
    sqlx::query(
        "insert into integrated_submissions (process_id, message_id, payload_hash, state, result, error, created_at)
         values (?, ?, ?, ?, ?, ?, ?)
         on conflict (process_id, message_id) do update set
           payload_hash = excluded.payload_hash, state = excluded.state, result = excluded.result,
           error = excluded.error, created_at = excluded.created_at",
    )
    .bind(process_id)
    .bind(message_id)
    .bind(hash)
    .bind(state)
    .bind(result)
    .bind(error)
    .bind(now_iso())
    .execute(db.write())
    .await?;
    // Compacted, never deleted: a repeated id stays known for good.
    sqlx::query(
        "update integrated_submissions set state = 'forgotten', result = null, error = null
         where process_id = ? and state != 'forgotten' and message_id not in (
           select message_id from integrated_submissions where process_id = ?
           order by created_at desc, rowid desc limit ?)",
    )
    .bind(process_id)
    .bind(process_id)
    .bind(SUBMISSION_WINDOW)
    .execute(db.write())
    .await?;
    Ok(())
}

async fn remove_submission(db: &Database, process_id: &str, message_id: &str) -> AppResult<()> {
    sqlx::query("delete from integrated_submissions where process_id = ? and message_id = ?")
        .bind(process_id)
        .bind(message_id)
        .execute(db.write())
        .await?;
    Ok(())
}

async fn claim_held(db: &Database, process_id: &str, row: &Held, hash: &str) -> AppResult<()> {
    sqlx::query("delete from integrated_held_prompts where process_id = ? and message_id = ?")
        .bind(process_id)
        .bind(&row.message_id)
        .execute(db.write())
        .await?;
    record(db, process_id, &row.message_id, hash, "uncertain", None, None).await
}

/// Puts a claimed prompt back in its place: held when it definitively
/// wasn't sent, unconfirmed when it may have been.
async fn release_held(
    db: &Database,
    process_id: &str,
    row: &Held,
    hash: &str,
    error: Option<&str>,
    state: &str,
) -> AppResult<()> {
    if state == "held" {
        remove_submission(db, process_id, &row.message_id).await?;
    } else {
        record(db, process_id, &row.message_id, hash, "uncertain", None, error).await?;
    }
    sqlx::query(
        "insert into integrated_held_prompts
           (seq, process_id, message_id, payload, payload_hash, turn_kind, error, state, created_at)
         values (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(row.seq)
    .bind(process_id)
    .bind(&row.message_id)
    .bind(&row.payload)
    .bind(row.payload_hash.as_deref())
    .bind(&row.turn_kind)
    .bind(error)
    .bind(state)
    .bind(&row.created_at)
    .execute(db.write())
    .await?;
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unprocessable(message: &str) -> AppError {
    AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn conflict(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::CONFLICT, message.into())
}

#[cfg(test)]
mod focus_tests {
    use std::collections::VecDeque;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use patterm_protocol::conversation::{DeliveryStatus, Snapshot};
    use patterm_protocol::harness_host::{Harness, SessionInfo};
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt as _, AsyncWrite, AsyncWriteExt as _, BufReader};
    use tokio::net::UnixListener;
    use tokio::sync::oneshot;

    use super::*;
    use crate::access::ServerAccess;
    use crate::app::{App, AppOverrides, AppState};
    use crate::config::ServerConfig;
    use crate::database::Database;
    use crate::error::AppResult;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum PromptReply {
        Accepted,
        Busy,
        Uncertain,
        Refused,
        Malformed,
    }

    #[derive(Default)]
    struct Script {
        log: Mutex<Vec<String>>,
        replies: Mutex<VecDeque<PromptReply>>,
        memory_seen: Mutex<Option<oneshot::Sender<()>>>,
        memory_release: Mutex<Option<oneshot::Receiver<()>>>,
        prompt_seen: Mutex<Option<oneshot::Sender<()>>>,
        prompt_release: Mutex<Option<oneshot::Receiver<()>>>,
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            revision: 0,
            status: DeliveryStatus::Idle,
            status_detail: None,
            messages: Vec::new(),
            history_cursor: None,
            permissions: Vec::new(),
            questions: Vec::new(),
            forms: Vec::new(),
            usage: None,
            tasks: Vec::new(),
            queue: Vec::new(),
            goal: None,
            controls: Default::default(),
            last_turn_boundary_at: None,
            mcp_failures: Vec::new(),
            history_unavailable: None,
        }
    }

    fn notification(
        project_id: Option<&str>,
        title: &str,
    ) -> patterm_protocol::notifications::NotificationRecord {
        patterm_protocol::notifications::NotificationRecord {
            id: format!("notification_{title}"),
            host: None,
            project_id: project_id.map(str::to_owned),
            process_id: None,
            session_id: None,
            source: patterm_protocol::notifications::NotificationSource::Runtime,
            kind: patterm_protocol::notifications::NotificationKind::Message,
            urgency: patterm_protocol::notifications::NotificationUrgency::Normal,
            delivery: patterm_protocol::notifications::NotificationDelivery::InApp,
            held: false,
            audience: patterm_protocol::notifications::NotificationAudience::User,
            routed_to_process_id: None,
            title: title.to_owned(),
            body: format!("{title} body"),
            occurrences: 1,
            created_at: String::new(),
            updated_at: String::new(),
            read_at: None,
            resolved_at: None,
            url: String::new(),
            project_name: project_id.map(str::to_owned),
            process_name: None,
        }
    }

    async fn write_response(
        write: &mut (impl AsyncWrite + Unpin),
        id: Option<u64>,
        result: Result<Value, String>,
    ) {
        let payload = serde_json::to_vec(&match result {
            Ok(result) => json!({ "id": id, "result": result }),
            Err(error) => json!({ "id": id, "error": error }),
        })
        .expect("response");
        let length = u32::try_from(payload.len() + 1).expect("frame length");
        let mut frame = Vec::with_capacity(payload.len() + 5);
        frame.extend_from_slice(&length.to_le_bytes());
        frame.push(0x01);
        frame.extend_from_slice(&payload);
        write.write_all(&frame).await.expect("frame");
    }

    async fn fake_host(path: &Path, script: Arc<Script>) {
        let listener = UnixListener::bind(path).expect("fake host socket");
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("fake host controller");
            let (read, mut write) = stream.into_split();
            let mut reader = BufReader::new(read);
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).await.expect("request") == 0 {
                    break;
                }
                let request: Value = serde_json::from_str(&line).expect("request JSON");
                let id = request["id"].as_u64();
                let method = request["method"].as_str().unwrap_or_default();
                let result = match method {
                    "harness.start" => {
                        script.log.lock().expect("log").push("start".to_owned());
                        Ok(serde_json::to_value(SessionInfo {
                            session_id: "session_assistant".to_owned(),
                            harness: Harness::Codex,
                            native_id: "thread".to_owned(),
                            epoch: "epoch".to_owned(),
                            status: DeliveryStatus::Idle,
                            ended: false,
                            failure: None,
                            saved: None,
                            codex_instructions: None,
                        })
                        .expect("session info"))
                    }
                    "harness.subscribe" => {
                        script.log.lock().expect("log").push("subscribe".to_owned());
                        Ok(json!({
                            "epoch": "epoch",
                            "snapshot": serde_json::to_value(snapshot()).expect("snapshot"),
                        }))
                    }
                    "harness.command" => {
                        let command = &request["params"]["command"];
                        let op = command["op"].as_str().unwrap_or_default();
                        script.log.lock().expect("log").push(op.to_owned());
                        match op {
                            "memory" => {
                                if let Some(seen) =
                                    script.memory_seen.lock().expect("memory").take()
                                {
                                    let _ = seen.send(());
                                }
                                let release = script.memory_release.lock().expect("memory").take();
                                if let Some(release) = release {
                                    let _ = release.await;
                                }
                                Ok(json!({}))
                            }
                            "prompt" | "focus_prompt" => {
                                let text = command["text"].as_str().unwrap_or_default();
                                let native_id = command["client_message_id"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_owned();
                                {
                                    let mut log = script.log.lock().expect("log");
                                    log.push(text.to_owned());
                                    log.push(format!("native:{native_id}"));
                                }
                                if let Some(seen) =
                                    script.prompt_seen.lock().expect("prompt").take()
                                {
                                    let _ = seen.send(());
                                }
                                let release = script.prompt_release.lock().expect("prompt").take();
                                if let Some(release) = release {
                                    let _ = release.await;
                                }
                                match script.replies.lock().expect("replies").pop_front() {
                                    Some(PromptReply::Accepted) => {
                                        Ok(json!({ "delivery": "accepted" }))
                                    }
                                    Some(PromptReply::Busy) => Ok(json!({
                                        "delivery": "busy",
                                        "turn_kind": "compaction",
                                        "error": "busy",
                                    })),
                                    Some(PromptReply::Uncertain) => Ok(json!({
                                        "delivery": "uncertain",
                                        "error": "maybe",
                                    })),
                                    Some(PromptReply::Refused) => Err("refused".to_owned()),
                                    Some(PromptReply::Malformed) | None => Ok(json!({
                                        "delivery": "nonsense",
                                    })),
                                }
                            }
                            _ => Ok(json!({})),
                        }
                    }
                    _ => Ok(json!({})),
                };
                write_response(&mut write, id, result).await;
            }
        });
    }

    async fn attach_host(
        app: &App,
        path: &Path,
        generation: &str,
        session_id: &str,
        script: Arc<Script>,
    ) {
        fake_host(path, script).await;
        let (connection, _frames) = crate::hosts::HostConnection::connect(path)
            .await
            .expect("connect fake host");
        app.harnesses
            .attach_test_host(generation, session_id, connection)
            .await;
    }

    async fn test_app() -> (App, tempfile::TempDir, Arc<Script>) {
        let data = tempfile::tempdir().expect("data directory");
        let config = ServerConfig {
            data_dir: data.path().to_path_buf(),
            port: 45999,
            public_origin: "http://127.0.0.1:45999".to_owned(),
            owner_login: None,
            renderer_dir: data.path().join("renderer"),
            app_root: data.path().join("app"),
            browser_idle_retire: None,
            service_data_dir: false,
            listen: vec![[127, 0, 0, 1].into()],
            host_binary: data.path().join("patterm-host"),
            mcp_binary: data.path().join("patterm-mcp"),
            origin_from_env: false,
            supervised: false,
            history_home: crate::history::HistoryHome::Isolated(data.path().join("history-home")),
        };
        let access = ServerAccess::load(data.path()).expect("access");
        let app = AppState::build(config, access, AppOverrides::default())
            .await
            .expect("app");
        app.db.migrate().await.expect("migrate");
        crate::projects::ensure_personal_project(&app.db, data.path())
            .await
            .expect("personal project");
        let script = Arc::new(Script::default());
        attach_host(
            &app,
            &data.path().join("fake-host.sock"),
            "fake",
            "session_assistant",
            Arc::clone(&script),
        )
        .await;
        (app, data, script)
    }

    async fn seed_wake(app: &App) -> AppResult<()> {
        sqlx::query(
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('project_assistant', 'Assistant', '/tmp/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant'),
               ('project_a', 'A', '/tmp/a', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace')",
        )
        .execute(app.db.write())
        .await?;
        sqlx::query(
            "insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
               ('process_assistant', 'project_assistant', 'agent', 'Assistant', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
        )
        .execute(app.db.write())
        .await?;
        sqlx::query(
            "insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, cwd, mcp_identity, resume_id, runtime_state) values
               ('session_assistant', 'project_assistant', 'process_assistant', 'codex', 'assistant', 'assistant', '2026-12-01T00:00:00.000Z', '/tmp/assistant', 'identity-assistant', 'thread', '{\"hostKind\":\"harness\",\"hibernatedAt\":\"2026-12-01T00:00:00.000Z\"}')",
        )
        .execute(app.db.write())
        .await?;
        sqlx::query(
            "insert into harness_installations (id, harness, executable_path, version, status, discovered_at, last_checked_at) values
               ('codex', 'codex', '/bin/true', '1', 'available', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
        )
        .execute(app.db.write())
        .await?;
        app.agents
            .restore_hibernated("session_assistant", "process_assistant", "codex");
        Ok(())
    }

    async fn hold_claim(db: &Database, scope: &str, body: &str) -> AppResult<String> {
        use crate::bots::inbox::{self, Input, Kind};
        inbox::set_focus(db, "assistant", true).await?;
        assert!(
            inbox::hold_for(
                db,
                "assistant",
                Input {
                    kind: Kind::AgentMessage,
                    source_process_id: Some("process_sender".to_owned()),
                    source_scope: scope.to_owned(),
                    source_scopes: Vec::new(),
                    title: "Message".to_owned(),
                    body: body.to_owned(),
                    dedupe_key: None,
                },
            )
            .await?
        );
        inbox::set_focus(db, "assistant", false).await?;
        Ok(inbox::claim(db, "assistant").await?.expect("claim").digest_id)
    }

    #[tokio::test]
    async fn discord_token_rotation_clears_reply_targets_and_rejects_old_writes() {
        let (app, data, _) = test_app().await;
        let vault = crate::secrets::vault::Vault::new(data.path().join("secrets.key"));
        let key = "bot.discord.v1:assistant";
        let old = "a".repeat(50);
        let new = "b".repeat(50);
        async {
            crate::settings::write_raw(
                &app,
                key,
                r#"{"recent":[{"id":"1","channel_id":"c","author_id":"u"}]}"#,
                &[],
            )
            .await?;
            crate::bots::discord::tokens::rotate(&app.db, &vault, "assistant", Some(&old), key)
                .await?;
            crate::bots::discord::tokens::rotate(&app.db, &vault, "assistant", Some(&new), key)
                .await?;
            assert!(
                crate::settings::read_raw(&app.db, key).await?.is_none(),
                "rotation clears the old target"
            );
            let mut tx = app.db.begin().await?;
            let current_old =
                crate::bots::discord::tokens::current_in(&mut tx, &vault, "assistant", &old)
                    .await?;
            assert!(
                !current_old,
                "an old connection cannot write after rotation"
            );
            let current_new =
                crate::bots::discord::tokens::current_in(&mut tx, &vault, "assistant", &new)
                    .await?;
            tx.commit().await?;
            assert!(current_new, "the replacement token owns the target");
            Ok::<_, AppError>(())
        }
        .await
        .expect("rotation");
    }

    #[tokio::test]
    async fn routine_report_holds_for_focus_before_any_native_delivery() {
        let (app, _data, script) = test_app().await;
        async {
            inbox::set_focus(&app.db, "assistant", true).await?;
            let report = crate::routines::launch::Report {
                run_id: "run_1".to_owned(),
                routine_name: "Nightly".to_owned(),
                project_id: None,
                report: "done".to_owned(),
            };
            let outcome = app
                .bots_relay
                .deliver_routine_report(
                    &app,
                    "assistant",
                    &report,
                    "process_sender",
                    "[Routine report]",
                )
                .await?;
            assert_eq!(outcome, crate::routines::launch::Handoff::Queued);
            let listed = inbox::list(&app.db, "assistant", None, 100, 0).await?;
            assert_eq!(listed.total, 1);
            assert_eq!(
                listed.items[0].dedupe_key.as_deref(),
                Some("routine-report:run_1")
            );
            Ok::<_, AppError>(())
        }
        .await
        .expect("routine hold");
        assert!(
            script.log.lock().expect("log").is_empty(),
            "a held report reaches no native host"
        );
    }

    #[tokio::test]
    async fn notification_with_focus_on_is_held_not_prompted() {
        let (app, _data, script) = test_app().await;
        async {
            seed_wake(&app).await?;
            inbox::set_focus(&app.db, "assistant", true).await?;
            let notification = patterm_protocol::notifications::NotificationRecord {
                id: "notification_1".to_owned(),
                host: None,
                project_id: None,
                process_id: None,
                session_id: None,
                source: patterm_protocol::notifications::NotificationSource::Runtime,
                kind: patterm_protocol::notifications::NotificationKind::Message,
                urgency: patterm_protocol::notifications::NotificationUrgency::Normal,
                delivery: patterm_protocol::notifications::NotificationDelivery::InApp,
                held: false,
                audience: patterm_protocol::notifications::NotificationAudience::User,
                routed_to_process_id: None,
                title: "Hello".to_owned(),
                body: "A message".to_owned(),
                occurrences: 1,
                created_at: String::new(),
                updated_at: String::new(),
                read_at: None,
                resolved_at: None,
                url: String::new(),
                project_name: None,
                process_name: None,
            };
            app.bots_relay
                .handle_notification(&app, notification)
                .await?;
            let listed = inbox::list(&app.db, "assistant", None, 100, 0).await?;
            assert_eq!(listed.total, 1);
            assert_eq!(listed.items[0].kind, inbox::Kind::Notification);
            Ok::<_, AppError>(())
        }
        .await
        .expect("notification hold");
        assert!(
            script.log.lock().expect("log").is_empty(),
            "a held notification reaches no native host"
        );
    }

    #[tokio::test]
    async fn timer_callback_to_focused_bot_holds_before_native_delivery() {
        let (app, _data, script) = test_app().await;
        async {
            seed_wake(&app).await?;
            inbox::set_focus(&app.db, "assistant", true).await?;
            app.timers.activate();
            app.timers
                .set_delay(
                    &app,
                    0.0,
                    Some("process_assistant".to_owned()),
                    "timer body".to_owned(),
                    None,
                )
                .await?;
            app.timers.fire_due_now(&app).await?;
            let listed = inbox::list(&app.db, "assistant", None, 100, 0).await?;
            assert_eq!(listed.total, 1);
            assert_eq!(listed.items[0].kind, inbox::Kind::Timer);
            Ok::<_, AppError>(())
        }
        .await
        .expect("timer hold");
        assert!(
            script.log.lock().expect("log").is_empty(),
            "a held timer callback reaches no native host"
        );
    }

    #[tokio::test]
    async fn child_notice_to_focused_bot_holds_before_native_delivery() {
        let (app, _data, script) = test_app().await;
        async {
            seed_wake(&app).await?;
            sqlx::query(
                "insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
                   ('process_child', 'project_a', 'agent', 'Child', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
            )
            .execute(app.db.write())
            .await?;
            inbox::set_focus(&app.db, "assistant", true).await?;
            let typed = app
                .agent_messages
                .deliver(
                    &app,
                    "process_assistant",
                    "[report from process_child: completed]\nfound it",
                    "process_child",
                )
                .await
                .map_err(crate::agent_messages::DeliveryError::into_http)?;
            assert!(matches!(
                typed,
                crate::agent_messages::Typed::Queued(_)
            ));
            let listed = inbox::list(&app.db, "assistant", None, 100, 0).await?;
            assert_eq!(listed.total, 1);
            assert_eq!(listed.items[0].kind, inbox::Kind::AgentNotice);
            Ok::<_, AppError>(())
        }
        .await
        .expect("notice hold");
        assert!(
            script.log.lock().expect("log").is_empty(),
            "a held child notice reaches no native host"
        );
    }

    #[tokio::test]
    async fn timer_holds_every_watched_project_and_withholds_after_revoke() {
        let (app, _data, script) = test_app().await;
        async {
            seed_wake(&app).await?;
            sqlx::query(
                "insert into projects (id, name, path, kind, created_at, updated_at) values
                   ('project_b', 'B', '/tmp/b', 'workspace', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
                 insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
                   ('process_a', 'project_a', 'agent', 'A', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:01.000Z'),
                   ('process_b', 'project_b', 'agent', 'B', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:01.000Z');",
            )
            .execute(app.db.write())
            .await?;
            inbox::set_focus(&app.db, "assistant", true).await?;
            app.timers.activate();
            app.timers
                .set_idle(
                    &app,
                    patterm_protocol::timers::TimerKind::IdleAny,
                    vec!["process_a".to_owned(), "process_b".to_owned()],
                    Some("process_assistant".to_owned()),
                    "watch both".to_owned(),
                    None,
                    None,
                )
                .await?;
            app.timers.fire_due_now(&app).await?;
            // Controls: a legacy unscoped notice TS really stored, and a
            // legacy row whose single tagged scope must still work.
            sqlx::query(
                "insert into assistant_inbox
                   (id, bot_id, kind, source_process_id, source_scope, source_scopes, title, body,
                    created_at, updated_at)
                 values
                   ('legacy_null', 'assistant', 'agent_notice', null, null, null,
                    'Legacy null', 'legacy null body',
                    '2026-12-01T00:00:02.000Z', '2026-12-01T00:00:02.000Z'),
                   ('legacy_tagged', 'assistant', 'agent_notice', null, 'project:project_a', null,
                    'Legacy tagged', 'legacy tagged body',
                    '2026-12-01T00:00:03.000Z', '2026-12-01T00:00:03.000Z')",
            )
            .execute(app.db.write())
            .await?;
            let held = inbox::list(&app.db, "assistant", None, 100, 0).await?;
            assert_eq!(held.total, 2);
            assert!(
                held.items
                    .iter()
                    .all(|item| item.body != "legacy null body"),
                "an unscoped legacy row is not admitted"
            );
            let tagged = held
                .items
                .iter()
                .find(|item| item.body == "legacy tagged body")
                .expect("tagged legacy scope is preserved");
            assert_eq!(tagged.source_scopes, ["project:project_a"]);
            assert!(
                held.items
                    .iter()
                    .any(|item| item.kind == inbox::Kind::Timer)
            );

            // B leaves the bot's accessible projects: the held digest must
            // not show either excerpt, because it carries both sources.
            sqlx::query("delete from processes where id = 'process_b'")
                .execute(app.db.write())
                .await?;
            sqlx::query("delete from projects where id = 'project_b'")
                .execute(app.db.write())
                .await?;
            let held = inbox::list(&app.db, "assistant", None, 100, 0).await?;
            assert_eq!(held.total, 1);
            assert_eq!(held.items[0].body, "legacy tagged body");
            let claim = inbox::claim(&app.db, "assistant").await?.expect("claim");
            let digest = inbox::list(&app.db, "assistant", Some(&claim.digest_id), 100, 0).await?;
            assert_eq!(digest.total, 1);
            assert_eq!(digest.items[0].body, "legacy tagged body");
            Ok::<_, AppError>(())
        }
        .await
        .expect("timer scopes");
        assert!(
            script.log.lock().expect("log").is_empty(),
            "a held timer reaches no native host"
        );
    }

    #[tokio::test]
    async fn notification_batch_holds_scoped_prompt_until_purview_recheck() {
        let (app, _data, script) = test_app().await;
        script
            .replies
            .lock()
            .expect("replies")
            .push_back(PromptReply::Busy);
        async {
            seed_wake(&app).await?;
            sqlx::query(
                "insert into projects (id, name, path, kind, created_at, updated_at) values
                   ('project_b', 'B', '/tmp/b', 'workspace', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
            )
            .execute(app.db.write())
            .await?;
            app.bots_relay
                .handle_notification(&app, notification(Some("project_a"), "A notice"))
                .await?;
            app.bots_relay
                .handle_notification(&app, notification(Some("project_b"), "B notice"))
                .await?;
            app.bots_relay.flush_pending_digest(&app, "assistant").await;
            assert_eq!(count_op(&script, "prompt"), 1);
            let payload: String = sqlx::query_scalar(
                "select payload from integrated_held_prompts where process_id = 'process_assistant'",
            )
            .fetch_optional(app.db.write())
            .await?
            .expect("held notification digest");
            let held: Resolved = serde_json::from_str(&payload).map_err(AppError::internal)?;
            assert_eq!(
                held.scope_set(),
                ["project:project_a", "project:project_b"]
            );

            sqlx::query("delete from projects where id = 'project_b'")
                .execute(app.db.write())
                .await?;
            app.agents
                .deliver_held(&app, "process_assistant", false)
                .await?;
            let remaining: i64 = sqlx::query_scalar(
                "select count(*) from integrated_held_prompts where process_id = 'process_assistant'",
            )
            .fetch_optional(app.db.write())
            .await?
            .unwrap_or(0);
            assert_eq!(remaining, 0);
            assert_eq!(
                count_op(&script, "prompt"),
                1,
                "a revoked held notification must not reach the native host"
            );
            Ok::<_, AppError>(())
        }
        .await
        .expect("notification replay guard");
    }

    #[tokio::test]
    async fn direct_assistant_message_holds_without_timers_or_prompt() {
        let (app, _data, script) = test_app().await;
        async {
            seed_wake(&app).await?;
            sqlx::query(
                "insert into projects (id, name, path, kind, created_at, updated_at) values
                   ('project_sender', 'Sender', '/tmp/sender', 'workspace', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
            )
            .execute(app.db.write())
            .await?;
            sqlx::query(
                "insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
                   ('process_sender', 'project_sender', 'agent', 'Sender', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
            )
            .execute(app.db.write())
            .await?;
            sqlx::query(
                "insert into sessions (id, project_id, process_id, harness, session_role, started_at, cwd, mcp_identity, runtime_state) values
                   ('session_sender', 'project_sender', 'process_sender', 'codex', 'agent', '2026-12-01T00:00:00.000Z', '/tmp/sender', 'identity-sender', '{}')",
            )
            .execute(app.db.write())
            .await?;
            inbox::set_focus(&app.db, "assistant", true).await?;
            let caller = crate::mcp::Caller {
                session_id: "session_sender".to_owned(),
                project_id: "project_sender".to_owned(),
                process_id: Some("process_sender".to_owned()),
                session_role: "agent".to_owned(),
                bot_id: None,
                harness: Some("codex".to_owned()),
                cwd: Some("/tmp/sender".to_owned()),
                worktree_id: None,
                title: Some("Sender".to_owned()),
                parent_process_id: None,
                project_path: Some("/tmp/sender".to_owned()),
            };
            let delivered = app
                .bots_relay
                .deliver_agent_message(&app, &caller, "assistant", "hello")
                .await?;
            assert!(matches!(
                delivered.outcome,
                crate::bots::relay::Outcome::Queued(_)
            ));
            assert_eq!(inbox::list(&app.db, "assistant", None, 0, 0).await?.total, 1);
            Ok::<_, AppError>(())
        }
        .await
        .expect("direct hold");
        assert!(
            script.log.lock().expect("log").is_empty(),
            "a held direct message reaches no native host"
        );
    }

    #[tokio::test]
    async fn focus_off_flushes_held_digest_once() {
        let (app, _data, script) = test_app().await;
        script
            .replies
            .lock()
            .expect("replies")
            .push_back(PromptReply::Accepted);
        async {
            seed_wake(&app).await?;
            inbox::set_focus(&app.db, "assistant", true).await?;
            assert!(
                inbox::hold_for(
                    &app.db,
                    "assistant",
                    inbox::Input {
                        kind: inbox::Kind::Notification,
                        source_process_id: None,
                        source_scope: "workspace".to_owned(),
                        source_scopes: Vec::new(),
                        title: "Held".to_owned(),
                        body: "held body".to_owned(),
                        dedupe_key: None,
                    },
                )
                .await?
            );
            inbox::set_focus(&app.db, "assistant", false).await?;
            app.bots_relay.flush_bot(&app, "assistant").await;
            assert_eq!(inbox::list(&app.db, "assistant", None, 0, 0).await?.total, 0);
            Ok::<_, AppError>(())
        }
        .await
        .expect("focus flush");
        assert_eq!(count_op(&script, "prompt"), 1);
    }

    fn count_op(script: &Script, op: &str) -> usize {
        script
            .log
            .lock()
            .expect("log")
            .iter()
            .filter(|entry| entry.as_str() == op)
            .count()
    }

    #[tokio::test]
    async fn focus_dispatch_settles_native_outcomes_without_replay() {
        let (app, _data, script) = test_app().await;
        script
            .replies
            .lock()
            .expect("replies")
            .push_back(PromptReply::Accepted);
        async {
            seed_wake(&app).await?;
            let process = "process_assistant";

            // A generic held prompt wins over the digest, with no wake,
            // Memory or Prompt.
            sqlx::query(
                "insert into integrated_held_prompts
                   (process_id, message_id, payload, payload_hash, turn_kind, state, created_at)
                 values ('process_assistant', 'held', '{}', 'hash', 'turn', 'held', '2026-12-01T00:00:00.000Z')",
            )
            .execute(app.db.write())
            .await?;
            let digest = hold_claim(&app.db, "workspace", "backlog body").await?;
            assert_eq!(
                app.agents
                    .focus_dispatch(&app, "assistant", process, &digest)
                    .await?,
                FocusOutcome::Backlog
            );
            assert_eq!(count_op(&script, "prompt"), 0);
            sqlx::query("delete from integrated_held_prompts where process_id = 'process_assistant'")
                .execute(app.db.write())
                .await?;
            crate::bots::inbox::release(&app.db, "assistant", &digest).await?;

            let digest = hold_claim(&app.db, "workspace", "accepted body").await?;
            assert_eq!(
                app.agents
                    .focus_dispatch(&app, "assistant", process, &digest)
                    .await?,
                FocusOutcome::Accepted
            );
            let log = script.log.lock().expect("log").clone();
            let position = |entry: &str| log.iter().position(|line| line == entry);
            let start = position("start").expect("start");
            let subscribe = position("subscribe").expect("subscribe");
            let memory = position("memory").expect("memory");
            let prompt = log.iter().position(|line| line.contains("not the user")).expect("prompt");
            assert!(start < subscribe && subscribe < memory && memory < prompt, "{log:?}");
            let native = log
                .iter()
                .find_map(|line| line.strip_prefix("native:"))
                .expect("native id");
            assert!(uuid::Uuid::parse_str(native).is_ok(), "{native}");
            assert!(log.iter().any(|line| line.contains("held body") || line.contains("accepted body")), "{log:?}");

            let digest = hold_claim(&app.db, "workspace", "busy body").await?;
            script
                .replies
                .lock()
                .expect("replies")
                .push_back(PromptReply::Busy);
            assert!(matches!(
                app.agents
                    .focus_dispatch(&app, "assistant", process, &digest)
                    .await?,
                FocusOutcome::Busy(_)
            ));
            // Busy is definitively not sent: the digest is released and a
            // later attempt sends it.
            let retry = crate::bots::inbox::claim(&app.db, "assistant")
                .await?
                .expect("busy retry claim");
            script
                .replies
                .lock()
                .expect("replies")
                .push_back(PromptReply::Accepted);
            assert_eq!(
                app.agents
                    .focus_dispatch(&app, "assistant", process, &retry.digest_id)
                    .await?,
                FocusOutcome::Accepted
            );

            let digest = hold_claim(&app.db, "workspace", "refused body").await?;
            script
                .replies
                .lock()
                .expect("replies")
                .push_back(PromptReply::Refused);
            assert!(matches!(
                app.agents
                    .focus_dispatch(&app, "assistant", process, &digest)
                    .await?,
                FocusOutcome::Rejected(_)
            ));
            let retry = crate::bots::inbox::claim(&app.db, "assistant")
                .await?
                .expect("refusal retry claim");
            script
                .replies
                .lock()
                .expect("replies")
                .push_back(PromptReply::Accepted);
            assert_eq!(
                app.agents
                    .focus_dispatch(&app, "assistant", process, &retry.digest_id)
                    .await?,
                FocusOutcome::Accepted
            );

            let digest = hold_claim(&app.db, "workspace", "uncertain body").await?;
            script
                .replies
                .lock()
                .expect("replies")
                .push_back(PromptReply::Uncertain);
            assert!(matches!(
                app.agents
                    .focus_dispatch(&app, "assistant", process, &digest)
                    .await?,
                FocusOutcome::Uncertain(_)
            ));
            assert!(
                crate::bots::inbox::claim(&app.db, "assistant")
                    .await?
                    .is_none(),
                "an uncertain digest is terminal"
            );
            crate::bots::inbox::recover(&app.db).await?;
            let prompts = count_op(&script, "prompt");
            assert_eq!(
                app.agents
                    .focus_dispatch(&app, "assistant", process, &digest)
                    .await?,
                FocusOutcome::NotAdmitted
            );
            assert_eq!(count_op(&script, "prompt"), prompts, "no replay");

            let digest = hold_claim(&app.db, "workspace", "malformed body").await?;
            script
                .replies
                .lock()
                .expect("replies")
                .push_back(PromptReply::Malformed);
            assert!(matches!(
                app.agents
                    .focus_dispatch(&app, "assistant", process, &digest)
                    .await?,
                FocusOutcome::Uncertain(_)
            ));

            // A stale process with any digest never wakes or reaches Memory
            // or Prompt.
            let before = count_op(&script, "prompt");
            assert_eq!(
                app.agents
                    .focus_dispatch(
                        &app,
                        "assistant",
                        "process_other",
                        &format!("digest_{}", uuid::Uuid::new_v4())
                    )
                    .await?,
                FocusOutcome::NotAdmitted
            );
            assert_eq!(count_op(&script, "prompt"), before);

            // A persisted running row with no tracked route is refused
            // before wake and memory, even though a host registration may
            // still exist.
            let digest = hold_claim(&app.db, "workspace", "untracked body").await?;
            app.agents.forget("session_assistant");
            let prompts = count_op(&script, "prompt");
            assert_eq!(
                app.agents
                    .focus_dispatch(&app, "assistant", process, &digest)
                    .await?,
                FocusOutcome::NotAdmitted
            );
            assert_eq!(count_op(&script, "prompt"), prompts);
            Ok::<_, AppError>(())
        }
        .await
        .expect("focus outcomes");
    }

    #[tokio::test]
    async fn focus_dispatch_revokes_project_during_memory_barrier() {
        let (app, _data, script) = test_app().await;
        async {
            seed_wake(&app).await?;
            let digest = hold_claim(&app.db, "project:project_a", "revoked body").await?;
            let (memory_seen, memory_seen_rx) = oneshot::channel();
            let (release, release_rx) = oneshot::channel();
            *script.memory_seen.lock().expect("memory") = Some(memory_seen);
            *script.memory_release.lock().expect("memory") = Some(release_rx);

            let dispatch = app
                .agents
                .focus_dispatch(&app, "assistant", "process_assistant", &digest);
            let revoke = async {
                tokio::time::timeout(Duration::from_secs(2), memory_seen_rx)
                    .await
                    .expect("memory barrier")
                    .expect("memory sender");
                sqlx::query("delete from projects where id = 'project_a'")
                    .execute(app.db.write())
                    .await?;
                release.send(()).expect("release memory");
                Ok::<_, AppError>(())
            };
            let (outcome, revoked) = tokio::join!(dispatch, revoke);
            revoked?;
            assert_eq!(outcome?, FocusOutcome::NotAdmitted);
            assert_eq!(
                count_op(&script, "prompt"),
                0,
                "revocation stops the prompt"
            );
            assert!(
                crate::bots::inbox::list(&app.db, "assistant", None, 20, 0)
                    .await?
                    .total
                    == 0
            );
            Ok::<_, AppError>(())
        }
        .await
        .expect("revocation barrier");
    }

    #[tokio::test]
    async fn focus_dispatch_held_prompt_during_memory_still_goes_first() {
        let (app, _data, script) = test_app().await;
        async {
            seed_wake(&app).await?;
            let digest = hold_claim(&app.db, "workspace", "behind held body").await?;
            let (memory_seen, memory_seen_rx) = oneshot::channel();
            let (release, release_rx) = oneshot::channel();
            *script.memory_seen.lock().expect("memory") = Some(memory_seen);
            *script.memory_release.lock().expect("memory") = Some(release_rx);

            let dispatch = app
                .agents
                .focus_dispatch(&app, "assistant", "process_assistant", &digest);
            let hold = async {
                tokio::time::timeout(Duration::from_secs(2), memory_seen_rx)
                    .await
                    .expect("memory barrier")
                    .expect("memory sender");
                sqlx::query(
                    "insert into integrated_held_prompts
                       (process_id, message_id, payload, payload_hash, turn_kind, state, created_at)
                     values ('process_assistant', 'late', '{}', 'hash', 'turn', 'held', '2026-12-01T00:00:00.000Z')",
                )
                .execute(app.db.write())
                .await?;
                release.send(()).expect("release memory");
                Ok::<_, AppError>(())
            };
            let (outcome, held) = tokio::join!(dispatch, hold);
            held?;
            assert_eq!(outcome?, FocusOutcome::Backlog);
            assert_eq!(count_op(&script, "prompt"), 0);
            let waiting = crate::bots::inbox::list(&app.db, "assistant", None, 20, 0).await?;
            assert_eq!(waiting.total, 1);
            assert!(waiting.items[0].dispatch_started_at.is_none());
            Ok::<_, AppError>(())
        }
        .await
        .expect("late held prompt");
    }

    #[tokio::test]
    async fn focus_dispatch_uses_the_distinct_op_for_opencode() {
        let (app, _data, script) = test_app().await;
        script
            .replies
            .lock()
            .expect("replies")
            .push_back(PromptReply::Accepted);
        async {
            seed_wake(&app).await?;
            sqlx::query("update sessions set harness = 'opencode' where id = 'session_assistant'")
                .execute(app.db.write())
                .await?;
            sqlx::query(
                "insert into harness_installations (id, harness, executable_path, version, status, discovered_at, last_checked_at) values
                   ('opencode', 'opencode', '/bin/true', '1', 'available', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
            )
            .execute(app.db.write())
            .await?;
            app.agents.forget("session_assistant");
            app.agents
                .restore_hibernated("session_assistant", "process_assistant", "opencode");
            let digest = hold_claim(&app.db, "workspace", "opencode focus body").await?;
            assert_eq!(
                app.agents
                    .focus_dispatch(&app, "assistant", "process_assistant", &digest)
                    .await?,
                FocusOutcome::Accepted
            );
            assert_eq!(count_op(&script, "focus_prompt"), 1);
            assert_eq!(count_op(&script, "prompt"), 0);
            Ok::<_, AppError>(())
        }
        .await
        .expect("OpenCode Focus op");
    }

    #[tokio::test]
    async fn focus_dispatch_crash_after_fence_is_terminal_uncertain() {
        let (app, data, script) = test_app().await;
        async {
            seed_wake(&app).await?;
            let digest = hold_claim(&app.db, "workspace", "crash body").await?;
            let (prompt_seen, prompt_seen_rx) = oneshot::channel();
            let (_release, release_rx) = oneshot::channel();
            *script.prompt_seen.lock().expect("prompt") = Some(prompt_seen);
            *script.prompt_release.lock().expect("prompt") = Some(release_rx);

            let mut dispatch = Box::pin(app.agents.focus_dispatch(
                &app,
                "assistant",
                "process_assistant",
                &digest,
            ));
            tokio::time::timeout(Duration::from_secs(2), async {
                tokio::select! {
                    seen = prompt_seen_rx => seen.expect("prompt reached the host"),
                    outcome = &mut dispatch => panic!("dispatch finished before the prompt: {outcome:?}"),
                }
            })
            .await
            .expect("the fake host never observed the prompt");
            drop(dispatch);
            assert_eq!(count_op(&script, "prompt"), 1);

            let recovered = crate::bots::inbox::recover(&app.db).await?;
            assert_eq!(recovered.uncertain, 1);
            let second = Arc::new(Script::default());
            attach_host(
                &app,
                &data.path().join("fake-host-2.sock"),
                "fake-2",
                "session_assistant",
                Arc::clone(&second),
            )
            .await;
            assert_eq!(
                app.agents
                    .focus_dispatch(&app, "assistant", "process_assistant", &digest)
                    .await?,
                FocusOutcome::NotAdmitted
            );
            assert_eq!(count_op(&second, "prompt"), 0, "no replay after restart");
            assert_eq!(
                crate::bots::inbox::list(&app.db, "assistant", None, 20, 0)
                    .await?
                    .total,
                0
            );
            Ok::<_, AppError>(())
        }
        .await
        .expect("crash recovery");
    }

    #[test]
    fn malformed_native_outcome_is_uncertain() {
        assert!(matches!(
            outcome(json!({ "delivery": "nonsense" })),
            Err(Failed::Uncertain(_))
        ));
    }
}
