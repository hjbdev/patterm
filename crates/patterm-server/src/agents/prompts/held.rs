use patterm_protocol::agents::{AgentSent, DeliveryState};
use patterm_protocol::conversation::{QueueDelivery, QueuedMessage};
use patterm_protocol::harness_host::Command;

use super::store::{
    Held, claim_held, held, held_select, next_held, record, release_held, remove_submission,
};
use super::{Agents, Failed, Resolved, accepted, held_result, lock};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::time::now_iso;

impl Agents {
    /// Stores a prompt the agent can't take yet. It was definitively not
    /// sent, so sending it later can't run it twice.
    pub(super) async fn hold(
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

    pub(super) async fn deliver_held(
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
                    release_held(
                        &app.db,
                        process_id,
                        &row,
                        &hash,
                        Some(&error),
                        "unconfirmed",
                    )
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

    pub(super) async fn confirm_delivery(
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
    pub async fn adopt_held(&self, app: &App, session_id: &str, process_id: &str) -> AppResult<()> {
        macro_rules! earlier {
            () => {
                "select earlier.process_id from sessions earlier
                 join sessions latest on latest.id = ? and latest.process_id = ?
                 where earlier.harness = latest.harness and earlier.resume_id = latest.resume_id
                   and earlier.project_id = latest.project_id
                   and earlier.session_role = latest.session_role
                   and earlier.bot_id is latest.bot_id
                   and earlier.process_id != latest.process_id and earlier.exited_at is not null"
            };
        }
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
        sqlx::query(concat!(
            "insert or ignore into integrated_submissions
               (process_id, message_id, payload_hash, state, result, error, created_at)
             select ?, submission.message_id, submission.payload_hash, submission.state,
               submission.result, submission.error, submission.created_at
             from integrated_submissions submission join integrated_held_prompts held
               on held.process_id = submission.process_id and held.message_id = submission.message_id
             where held.process_id in (",
            earlier!(),
            ")",
        ))
        .bind(process_id)
        .bind(session_id)
        .bind(process_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(concat!(
            "update or ignore integrated_held_prompts set process_id = ? where process_id in (",
            earlier!(),
            ")",
        ))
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
        let rows: Vec<Held> = sqlx::query_as(concat!(
            held_select!(),
            " where process_id = ? order by seq"
        ))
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
