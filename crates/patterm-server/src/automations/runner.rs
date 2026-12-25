//! Scheduler, CRUD, atomic tick persistence, target dispatch, and legacy
//! routine migration for unified Psychoscript & prompt automations.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use jiff::{SignedDuration, Timestamp};
use patterm_protocol::automations::{
    AutomationAction, AutomationCreate, AutomationLogQuery, AutomationOutcome, AutomationRecord,
    AutomationRunRecord, AutomationStatus, AutomationTarget, AutomationTrigger, AutomationUpdate,
};
use patterm_protocol::bots::ASSISTANT_BOT_ID;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::HarnessId;
use patterm_protocol::notifications::{NotificationKind, NotificationSource};
use patterm_protocol::routines::{
    RoutineCreator, RoutineCreatorType, RoutineDelivery, RoutineReportStatus, RoutineRunStatus,
};
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use tokio::sync::{Notify, watch};

use super::authorize::authorize_code;
use super::code::{self, ExecutionInput, TickOutcome};
use super::schedule::{
    format_trigger, next_run_at, normalize_expires, normalize_trigger, resolve_timezone,
};
use crate::agent_messages::{self, Typed};
use crate::app::App;
use crate::bots::ASSISTANT_PROJECT_ID;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::mcp::Caller;
use crate::notifications::{self, Dedupe, Raise};
use crate::routines::launch::{self, Launch};
use crate::routines::schedule::{PromptValues, format_local, parse_iso, render_prompt};
use crate::routines::{IDLE_STOP_MS, Reported};
use crate::time::{iso, now_iso};
use crate::timeline::{Actor as TimelineActor, ActorKind, TimelineEvent};

const QUIET_RUN_RETENTION: i64 = 50;
const MAX_SCHEDULER_SLEEP: Duration = Duration::from_secs(30);
const EXCERPT_LIMIT: usize = 200;

/// Who created an automation.
#[derive(Clone, Debug)]
pub enum Creator {
    User,
    Bot {
        bot_id: String,
        process_id: Option<String>,
    },
    Agent {
        session_id: String,
        process_id: Option<String>,
    },
}

#[derive(Default)]
struct LifecycleState {
    ready: bool,
    stopping: bool,
    quit: bool,
    in_flight: usize,
    running: HashSet<String>,
}

/// Manages due automation execution, CRUD, and graceful drain on shutdown/quit.
#[derive(Clone)]
pub struct Automations {
    data_dir: PathBuf,
    state: Arc<Mutex<LifecycleState>>,
    wake: Arc<Notify>,
    drained: Arc<Notify>,
    shutdown: watch::Sender<bool>,
}

struct InFlightGuard {
    automation_id: String,
    state: Arc<Mutex<LifecycleState>>,
    drained: Arc<Notify>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let notify = {
            let mut guard = crate::util::lock(&self.state);
            guard.running.remove(&self.automation_id);
            guard.in_flight = guard.in_flight.saturating_sub(1);
            guard.in_flight == 0
        };
        if notify {
            self.drained.notify_waiters();
        }
    }
}

impl Automations {
    pub fn new(data_dir: &Path) -> Self {
        let (shutdown, _) = watch::channel(false);
        Self {
            data_dir: data_dir.to_path_buf(),
            state: Arc::new(Mutex::new(LifecycleState::default())),
            wake: Arc::new(Notify::new()),
            drained: Arc::new(Notify::new()),
            shutdown,
        }
    }

    pub fn ready(&self) {
        crate::util::lock(&self.state).ready = true;
        self.wake();
    }

    /// Has the scheduler look again, after its current pass if it's in one.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    pub fn shut_down(&self) {
        crate::util::lock(&self.state).stopping = true;
        let _ = self.shutdown.send(true);
        self.wake.notify_waiters();
    }

    pub async fn drain(&self) {
        loop {
            let notified = self.drained.notified();
            if crate::util::lock(&self.state).in_flight == 0 {
                return;
            }
            notified.await;
        }
    }

    pub async fn quit(&self) {
        {
            let mut guard = crate::util::lock(&self.state);
            guard.stopping = true;
            guard.quit = true;
        }
        let _ = self.shutdown.send(true);
        self.wake.notify_waiters();
        self.drain().await;
    }

    pub fn quit_failed(&self) {
        {
            let mut guard = crate::util::lock(&self.state);
            guard.stopping = false;
            guard.quit = false;
        }
        let _ = self.shutdown.send(false);
        self.wake.notify_waiters();
    }

    fn try_claim(&self, automation_id: &str, require_ready: bool) -> Option<InFlightGuard> {
        let mut guard = crate::util::lock(&self.state);
        if (require_ready && !guard.ready) || guard.stopping || guard.quit {
            return None;
        }
        if !guard.running.insert(automation_id.to_owned()) {
            return None;
        }
        guard.in_flight += 1;
        Some(InFlightGuard {
            automation_id: automation_id.to_owned(),
            state: Arc::clone(&self.state),
            drained: Arc::clone(&self.drained),
        })
    }

    /// IDs of the automations with a run under way, as a JSON array.
    fn running_ids(&self) -> String {
        json!(crate::util::lock(&self.state).running).to_string()
    }

    /// Background scheduler loop checking due automations until `shut_down`.
    pub async fn run(app: App) {
        let mut shutdown_rx = app.automations.shutdown.subscribe();
        let mut stopping = tokio::spawn(async {});
        loop {
            if *shutdown_rx.borrow() {
                return;
            }
            let ready = crate::util::lock(&app.automations.state).ready;
            if !ready {
                tokio::select! {
                    _ = app.automations.wake.notified() => continue,
                    _ = shutdown_rx.changed() => return,
                }
            }

            match finish_ended_runs(&app.db).await {
                Ok(0) => {}
                Ok(_) => events::data_changed(&app, &[ChangeTopic::Routines]).await,
                Err(error) => tracing::warn!(%error, "ended automation runs weren't recorded"),
            }

            // On its own, because a stuck host takes a minute to give up.
            if stopping.is_finished() {
                stopping = tokio::spawn(stop_idle_agents(app.clone()));
            }

            let delay = match next_due_and_dispatch(&app).await {
                Ok(delay) => delay,
                Err(error) => {
                    tracing::warn!(%error, "automation scheduler pass failed");
                    MAX_SCHEDULER_SLEEP
                }
            };

            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                _ = app.automations.wake.notified() => {}
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        return;
                    }
                }
            }
        }
    }

    pub async fn list(
        &self,
        db: &Database,
        project_id: Option<&str>,
    ) -> AppResult<Vec<AutomationRecord>> {
        let rows: Vec<AutomationRow> = match project_id {
            Some(project_id) => {
                sqlx::query_as(
                    "select a.*, p.name as project_name
                     from automations a
                     left join projects p on p.id = a.project_id
                     where a.project_id = ?
                     order by a.created_at desc, a.id desc",
                )
                .bind(project_id)
                .fetch_all(db.read())
                .await?
            }
            None => {
                sqlx::query_as(
                    "select a.*, p.name as project_name
                     from automations a
                     left join projects p on p.id = a.project_id
                     order by a.created_at desc, a.id desc",
                )
                .fetch_all(db.read())
                .await?
            }
        };
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(hydrate_record(db, row).await?);
        }
        Ok(out)
    }

    pub async fn get(&self, db: &Database, id: &str) -> AppResult<AutomationRecord> {
        let row: Option<AutomationRow> = sqlx::query_as(
            "select a.*, p.name as project_name
             from automations a
             left join projects p on p.id = a.project_id
             where a.id = ?",
        )
        .bind(id)
        .fetch_optional(db.read())
        .await?;
        let Some(row) = row else {
            return Err(AppError::http(StatusCode::NOT_FOUND, "Unknown automation"));
        };
        hydrate_record(db, row).await
    }

    pub async fn create(
        &self,
        app: &App,
        input: AutomationCreate,
        creator: Creator,
        caller: Option<&Caller>,
    ) -> AppResult<AutomationRecord> {
        let name = input.name.trim();
        if name.is_empty() || name.chars().count() > 200 {
            return Err(AppError::refused(
                "automation name must be 1–200 characters",
            ));
        }

        if let Some(project_id) = input.project_id.as_deref() {
            ensure_project_exists(&app.db, project_id).await?;
        }

        let now_ms = Timestamp::now().as_millisecond();
        let timezone = resolve_timezone(&input.trigger, input.timezone.as_deref())?;
        let trigger = normalize_trigger(&input.trigger, &timezone, now_ms)?;
        let expires_at = normalize_expires(input.expires.as_deref(), &timezone)?;

        let target = match input.target {
            Some(target) => target,
            None => default_target(&creator),
        };
        validate_target(app, &target, input.project_id.as_deref()).await?;

        let trigger_summary = format_trigger(&trigger, &timezone);
        let workdir = resolve_workdir(
            &app.db,
            input.project_id.as_deref(),
            &app.automations.data_dir,
        )
        .await;
        let workdir_str = workdir.to_string_lossy();
        let (action, script_hash, approved_capabilities) = match &input.action {
            AutomationAction::Code { code, args } => {
                let auth = authorize_code(
                    app,
                    &app.mcp_tools,
                    caller,
                    name,
                    &trigger_summary,
                    code,
                    args.as_ref(),
                    Some(workdir_str.as_ref()),
                )
                .await?;
                (
                    AutomationAction::Code {
                        code: code.clone(),
                        args: args.clone(),
                    },
                    Some(auth.script_hash),
                    auth.capabilities,
                )
            }
            AutomationAction::Prompt { prompt } => {
                if prompt.trim().is_empty() {
                    return Err(AppError::refused("automation prompt must not be empty"));
                }
                (
                    AutomationAction::Prompt {
                        prompt: prompt.clone(),
                    },
                    None,
                    Vec::new(),
                )
            }
        };

        let enabled = input.enabled.unwrap_or(true);
        let (status, next_run_at) = if enabled {
            match next_run_at(&trigger, &timezone, expires_at.as_deref(), now_ms)? {
                Some(next) => (AutomationStatus::Active, Some(next)),
                None => {
                    return Err(AppError::refused("trigger has no future run before expiry"));
                }
            }
        } else {
            (AutomationStatus::Paused, None)
        };

        let id = format!("auto_{}", uuid::Uuid::new_v4());
        let now = now_iso();
        let trigger_json = serde_json::to_string(&trigger)?;
        let action_type = match action {
            AutomationAction::Code { .. } => "code",
            AutomationAction::Prompt { .. } => "prompt",
        };
        let action_json = serde_json::to_string(&action)?;
        let target_json = serde_json::to_string(&target)?;
        let caps_json = serde_json::to_string(&approved_capabilities)?;
        let (created_by_type, created_by_id, created_by_process_id) = match &creator {
            Creator::User => ("user", None, None),
            Creator::Bot { bot_id, process_id } => {
                ("bot", Some(bot_id.as_str()), process_id.as_deref())
            }
            Creator::Agent {
                session_id,
                process_id,
            } => ("agent", Some(session_id.as_str()), process_id.as_deref()),
        };

        sqlx::query(
            "insert into automations (
                id, project_id, name, status, trigger_json, timezone, expires_at,
                action_type, action_json, target_json, script_hash, approved_capabilities,
                state_json, run_count, consecutive_failures, next_run_at,
                created_by_type, created_by_id, created_by_process_id, created_at, updated_at
             ) values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, null, 0, 0, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(input.project_id.as_deref())
        .bind(name)
        .bind(status.as_str())
        .bind(&trigger_json)
        .bind(&timezone)
        .bind(expires_at.as_deref())
        .bind(action_type)
        .bind(&action_json)
        .bind(&target_json)
        .bind(script_hash.as_deref())
        .bind(&caps_json)
        .bind(next_run_at.as_deref())
        .bind(created_by_type)
        .bind(created_by_id)
        .bind(created_by_process_id)
        .bind(&now)
        .bind(&now)
        .execute(app.db.write())
        .await?;

        self.wake();
        events::data_changed(app, &[ChangeTopic::Routines]).await;
        self.get(&app.db, &id).await
    }

    pub async fn update(
        &self,
        app: &App,
        id: &str,
        patch: AutomationUpdate,
    ) -> AppResult<AutomationRecord> {
        let existing = load_row(&app.db, id).await?;
        let cur_action: AutomationAction = serde_json::from_str(&existing.action_json)?;
        let cur_trigger: AutomationTrigger = serde_json::from_str(&existing.trigger_json)?;
        let cur_target: AutomationTarget = serde_json::from_str(&existing.target_json)?;

        let name = match patch.name {
            Some(ref candidate) => {
                let trimmed = candidate.trim();
                if trimmed.is_empty() || trimmed.chars().count() > 200 {
                    return Err(AppError::refused(
                        "automation name must be 1–200 characters",
                    ));
                }
                trimmed.to_owned()
            }
            None => existing.name.clone(),
        };

        let project_id = match patch.project_id {
            Some(next) => {
                if let Some(pid) = next.as_deref() {
                    ensure_project_exists(&app.db, pid).await?;
                }
                next
            }
            None => existing.project_id.clone(),
        };

        if matches!(cur_action, AutomationAction::Code { .. }) && project_id != existing.project_id
        {
            return Err(AppError::refused(
                "Automation project scope is immutable for script automations; delete and recreate the automation to change project_id",
            ));
        }

        let next_action = match patch.action {
            Some(AutomationAction::Code { code, args }) => match cur_action {
                AutomationAction::Code {
                    code: existing_code,
                    args: existing_args,
                } => {
                    if code != existing_code {
                        return Err(AppError::refused(
                            "Automation scripts are immutable; delete and recreate the automation to change code",
                        ));
                    }
                    if args_norm(args.as_ref()) != args_norm(existing_args.as_ref()) {
                        return Err(AppError::refused(
                            "Automation script args are immutable; delete and recreate the automation to change args",
                        ));
                    }
                    AutomationAction::Code { code, args }
                }
                AutomationAction::Prompt { .. } => {
                    return Err(AppError::refused(
                        "Cannot convert a prompt automation into a script automation in place; delete and recreate it",
                    ));
                }
            },
            Some(AutomationAction::Prompt { prompt }) => {
                if matches!(cur_action, AutomationAction::Code { .. }) {
                    return Err(AppError::refused(
                        "Cannot change a script automation's action type in place",
                    ));
                }
                if prompt.trim().is_empty() {
                    return Err(AppError::refused("automation prompt must not be empty"));
                }
                AutomationAction::Prompt { prompt }
            }
            None => cur_action,
        };

        let now_ms = Timestamp::now().as_millisecond();
        let next_trigger_raw = patch.trigger.unwrap_or(cur_trigger);
        let next_tz = resolve_timezone(
            &next_trigger_raw,
            patch.timezone.as_deref().or(Some(&existing.timezone)),
        )?;
        let next_trigger = normalize_trigger(&next_trigger_raw, &next_tz, now_ms)?;
        let next_expires = match patch.expires {
            Some(exp) => normalize_expires(exp.as_deref(), &next_tz)?,
            None => existing.expires_at.clone(),
        };
        let next_target = patch.target.unwrap_or(cur_target);
        validate_target(app, &next_target, project_id.as_deref()).await?;

        let cur_status =
            AutomationStatus::parse(&existing.status).unwrap_or(AutomationStatus::Paused);
        let req_status = patch.status.unwrap_or(cur_status);
        let (final_status, next_run_at) = match req_status {
            AutomationStatus::Active => {
                let next = next_run_at(&next_trigger, &next_tz, next_expires.as_deref(), now_ms)?
                    .ok_or_else(|| {
                    AppError::refused("trigger has no future run before expiry")
                })?;
                (AutomationStatus::Active, Some(next))
            }
            AutomationStatus::Paused => (AutomationStatus::Paused, None),
            AutomationStatus::Done => (AutomationStatus::Done, None),
        };

        let now = now_iso();
        // Starting a run moves it on, and this edit mustn't make that run due again.
        let updated = sqlx::query(
            "update automations
             set name = ?, project_id = ?, status = ?, trigger_json = ?, timezone = ?,
                 expires_at = ?, action_json = ?, target_json = ?, next_run_at = ?, updated_at = ?
             where id = ? and status = ? and next_run_at is ?",
        )
        .bind(&name)
        .bind(project_id.as_deref())
        .bind(final_status.as_str())
        .bind(serde_json::to_string(&next_trigger)?)
        .bind(&next_tz)
        .bind(next_expires.as_deref())
        .bind(serde_json::to_string(&next_action)?)
        .bind(serde_json::to_string(&next_target)?)
        .bind(next_run_at.as_deref())
        .bind(&now)
        .bind(id)
        .bind(&existing.status)
        .bind(existing.next_run_at.as_deref())
        .execute(app.db.write())
        .await?
        .rows_affected();
        if updated == 0 {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                "This automation ran or changed while you were saving. Reload it and try again.",
            ));
        }

        self.wake();
        events::data_changed(app, &[ChangeTopic::Routines]).await;
        self.get(&app.db, id).await
    }

    pub async fn delete(&self, app: &App, id: &str) -> AppResult<()> {
        delete_automation(&app.db, id).await?;
        self.wake();
        events::data_changed(app, &[ChangeTopic::Routines]).await;
        Ok(())
    }

    pub async fn runs(
        &self,
        db: &Database,
        automation_id: &str,
        limit: i64,
    ) -> AppResult<Vec<AutomationRunRecord>> {
        let _ = load_row(db, automation_id).await?;
        let limit = limit.clamp(1, 200);
        let rows: Vec<AutomationRunRow> = sqlx::query_as(
            "select r.*, (p.status = 'running') as live
             from automation_runs r
             left join processes p on p.id = r.process_id
             where r.automation_id = ?
             order by r.scheduled_for desc, r.created_at desc
             limit ?",
        )
        .bind(automation_id)
        .bind(limit)
        .fetch_all(db.read())
        .await?;
        Ok(rows
            .into_iter()
            .map(AutomationRunRow::into_protocol)
            .collect())
    }

    pub async fn get_run(&self, db: &Database, run_id: &str) -> AppResult<AutomationRunRecord> {
        let row: Option<AutomationRunRow> = sqlx::query_as(
            "select r.*, (p.status = 'running') as live
             from automation_runs r
             left join processes p on p.id = r.process_id
             where r.id = ?",
        )
        .bind(run_id)
        .fetch_optional(db.read())
        .await?;
        row.map(AutomationRunRow::into_protocol).ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                format!("unknown automation run: {run_id}"),
            )
        })
    }

    pub async fn log(
        &self,
        db: &Database,
        query: &AutomationLogQuery,
    ) -> AppResult<Vec<AutomationRunRecord>> {
        let limit = query.limit.unwrap_or(50).clamp(1, 200);
        let offset = query.offset.unwrap_or(0).max(0);
        let rows: Vec<AutomationRunRow> = match query.automation_id.as_deref() {
            Some(automation_id) => {
                sqlx::query_as(
                    "select r.*, (p.status = 'running') as live
                     from automation_runs r
                     left join processes p on p.id = r.process_id
                     where r.automation_id = ?
                     order by r.scheduled_for desc, r.created_at desc
                     limit ? offset ?",
                )
                .bind(automation_id)
                .bind(limit)
                .bind(offset)
                .fetch_all(db.read())
                .await?
            }
            None => {
                sqlx::query_as(
                    "select r.*, (p.status = 'running') as live
                     from automation_runs r
                     left join processes p on p.id = r.process_id
                     order by r.scheduled_for desc, r.created_at desc
                     limit ? offset ?",
                )
                .bind(limit)
                .bind(offset)
                .fetch_all(db.read())
                .await?
            }
        };
        Ok(rows
            .into_iter()
            .map(AutomationRunRow::into_protocol)
            .collect())
    }

    pub async fn run_now(&self, app: &App, id: &str) -> AppResult<AutomationRunRecord> {
        let row = load_row(&app.db, id).await?;
        let Some(guard) = self.try_claim(id, false) else {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                "Automation is already running or server is stopping",
            ));
        };
        let scheduled_for = now_iso();
        let mut tx = app.db.begin().await?;
        let run_id = start_run(&mut tx, &row, &scheduled_for).await?;
        tx.commit().await?;
        let run = execute(app, row, run_id, scheduled_for, true).await;
        drop(guard);
        self.wake();
        run
    }

    /// Receives `report_to_parent` from an agent spawned by an automation's
    /// `SpawnAgent` target.
    pub async fn report(
        &self,
        app: &App,
        process_id: &str,
        status: RoutineReportStatus,
        title: Option<&str>,
        body: &str,
    ) -> AppResult<Option<Reported>> {
        #[derive(sqlx::FromRow)]
        struct Reporting {
            id: String,
            automation_id: String,
            name: String,
            target_json: String,
            project_id: Option<String>,
        }
        let Some(run) = sqlx::query_as::<_, Reporting>(
            "select r.id, r.automation_id, a.name, a.target_json, r.project_id
             from automation_runs r
             join automations a on a.id = r.automation_id
             where r.process_id = ? and r.status in ('running', 'reported')
             order by r.created_at desc limit 1",
        )
        .bind(process_id)
        .fetch_optional(app.db.read())
        .await?
        else {
            return Ok(None);
        };

        let title = title.filter(|t| !t.trim().is_empty());
        let excerpt = excerpt_of(&match title {
            Some(title) => format!("{title}: {body}"),
            None => body.to_owned(),
        });
        let report = match title {
            Some(title) => format!("{title}\n\n{body}"),
            None => body.to_owned(),
        };
        let recorded = sqlx::query(
            "update automation_runs
             set status = 'reported', report_status = ?, reported_at = ?, excerpt = ?, report = ?
             where id = ? and status in ('running', 'reported')",
        )
        .bind(status.as_str())
        .bind(now_iso())
        .bind(&excerpt)
        .bind(&report)
        .bind(&run.id)
        .execute(app.db.write())
        .await?
        .rows_affected();

        if recorded == 0 {
            return Err(AppError::refused(
                "report_to_parent: this automation run has ended or was deleted, so the report wasn't recorded",
            ));
        }

        TimelineEvent {
            event_type: "agent.reported",
            project_id: Some(run.project_id.as_deref().unwrap_or(ASSISTANT_PROJECT_ID)),
            session_id: None,
            process_id: Some(process_id),
            actor: &TimelineActor {
                kind: ActorKind::Agent,
                id: None,
            },
            metadata: json!({
                "parent_process_id": null,
                "automation_id": run.automation_id,
                "run_id": run.id,
                "status": status.as_str(),
                "title": title,
                "body": body,
            }),
        }
        .append(&app.db)
        .await?;

        let target: AutomationTarget = serde_json::from_str(&run.target_json)?;
        let (delivery, delivery_bot_id) = match target {
            AutomationTarget::SpawnAgent {
                delivery,
                delivery_bot_id,
                ..
            } => (delivery, delivery_bot_id),
            _ => (RoutineDelivery::Notification, None),
        };
        let kind = if matches!(
            status,
            RoutineReportStatus::Blocked | RoutineReportStatus::Failed
        ) {
            NotificationKind::Attention
        } else {
            NotificationKind::Message
        };
        let body_text = match title {
            Some(t) => format!("{t}\n{body}"),
            None => body.to_owned(),
        };
        let raise_notice = || async {
            let _ = notifications::raise(
                app,
                Raise {
                    process_id: Some(process_id),
                    title: Some(&format!("{}: {}", run.name, status.as_str())),
                    body: Some(&body_text),
                    dedupe: Dedupe::Key(format!("automation-report:{}", run.id)),
                    ..Raise::new(NotificationSource::Runtime, kind)
                },
            )
            .await;
        };

        match delivery {
            RoutineDelivery::Notification => raise_notice().await,
            RoutineDelivery::Assistant | RoutineDelivery::Bot => {
                if matches!(
                    status,
                    RoutineReportStatus::Blocked | RoutineReportStatus::Failed
                ) {
                    raise_notice().await;
                } else {
                    let bot_id = if delivery == RoutineDelivery::Bot {
                        delivery_bot_id.unwrap_or_else(|| ASSISTANT_BOT_ID.to_owned())
                    } else {
                        ASSISTANT_BOT_ID.to_owned()
                    };
                    let prompt = format!("[Automation \"{}\" report]\n{report}", run.name);
                    if app
                        .bots_relay
                        .deliver_automation_prompt(
                            app,
                            &bot_id,
                            &run.automation_id,
                            &run.name,
                            run.project_id.as_deref(),
                            &prompt,
                        )
                        .await
                        .is_err()
                    {
                        raise_notice().await;
                    }
                }
            }
            RoutineDelivery::None => {}
        }

        events::data_changed(app, &[ChangeTopic::Routines]).await;
        Ok(Some(Reported {
            ok: true,
            routine_run_id: run.id,
            detail: "Report saved. Patterm stops this session once it has been idle for 10 minutes; the user can still reply to you before then.",
        }))
    }
}

async fn delete_automation(db: &Database, id: &str) -> AppResult<()> {
    let mut tx = db.begin().await?;
    let deleted = sqlx::query("delete from automations where id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if deleted == 0 {
        return Err(AppError::http(StatusCode::NOT_FOUND, "Unknown automation"));
    }
    // Otherwise `migrate_legacy_routines` would bring it back at the next start.
    sqlx::query("delete from routines where id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Ends runs whose agent has stopped, and fails those it never reported on.
/// Returns how many ended.
async fn finish_ended_runs(db: &Database) -> AppResult<u64> {
    const UNREPORTED: &str = "The agent ended before it reported.";
    let ended = sqlx::query(
        "update automation_runs
         set finished_at = coalesce((select exited_at from processes where id = process_id), ?),
             excerpt = iif(status = 'running', ?, excerpt),
             output = iif(status = 'running', concat_ws(char(10, 10), ?, output), output),
             outcome = iif(status = 'running', 'failed', outcome),
             status = iif(status = 'running', 'failed', status)
         where finished_at is null and process_id is not null
           and status in ('running', 'reported')
           and not exists (
               select 1 from processes where id = process_id and status = 'running'
           )",
    )
    .bind(now_iso())
    .bind(UNREPORTED)
    .bind(UNREPORTED)
    .execute(db.write())
    .await?
    .rows_affected();
    Ok(ended)
}

/// Stops agents that reported and then stayed idle for [`IDLE_STOP_MS`], as
/// routines do. Activity changes stamp `processes.updated_at`, so a reply from
/// the user restarts the wait.
async fn stop_idle_agents(app: App) {
    let idle_since = Timestamp::now() - SignedDuration::from_millis(IDLE_STOP_MS);
    let agents: Vec<String> = match sqlx::query_scalar(
        "select p.id from automation_runs r join processes p on p.id = r.process_id
         where r.finished_at is null and r.status = 'reported'
           and p.status = 'running' and p.activity = 'idle'
           and max(r.reported_at, p.updated_at) <= ?",
    )
    .bind(iso(idle_since))
    .fetch_all(app.db.read())
    .await
    {
        Ok(agents) => agents,
        Err(error) => {
            tracing::warn!(%error, "automations' idle agents weren't read");
            return;
        }
    };
    futures_util::future::join_all(agents.iter().map(async |process_id| {
        if let Err(error) = app.agents.stop(&app, process_id).await {
            tracing::warn!(process_id, %error, "stopping an automation's agent failed");
        }
    }))
    .await;
}

async fn next_due_and_dispatch(app: &App) -> AppResult<Duration> {
    let due_rows: Vec<AutomationRow> = sqlx::query_as(
        "select a.*, p.name as project_name
         from automations a
         left join projects p on p.id = a.project_id
         where a.status = 'active' and a.next_run_at is not null and a.next_run_at <= ?
           and a.id not in (select value from json_each(?))
         order by a.next_run_at asc
         limit 16",
    )
    .bind(now_iso())
    .bind(app.automations.running_ids())
    .fetch_all(app.db.read())
    .await?;

    let mut unclaimed = false;
    for mut row in due_rows {
        let Some(guard) = app.automations.try_claim(&row.id, true) else {
            continue;
        };
        let scheduled_for = row.next_run_at.clone().unwrap_or_else(now_iso);
        let run_id = match claim_due(&app.db, &mut row, &scheduled_for).await {
            Ok(Claim::Started(run_id)) => run_id,
            Ok(Claim::NotDue) => continue,
            Ok(Claim::Paused(error)) => {
                if let Ok(target) = serde_json::from_str(&row.target_json) {
                    surface_failure(app, &row, &target, &error, false).await;
                }
                events::data_changed(app, &[ChangeTopic::Routines]).await;
                continue;
            }
            Err(error) => {
                tracing::warn!(automation = %row.id, %error, "an automation could not be started");
                unclaimed = true;
                continue;
            }
        };
        let task_app = app.clone();
        tokio::spawn(async move {
            let id = row.id.clone();
            let result = execute(&task_app, row, run_id, scheduled_for, false).await;
            drop(guard);
            if let Err(error) = result {
                tracing::warn!(automation = %id, %error, "scheduled automation tick failed");
            }
            // It may have come due again while it ran.
            task_app.automations.wake();
        });
    }
    if unclaimed {
        return Ok(MAX_SCHEDULER_SLEEP);
    }

    // A running automation isn't waited for here: it wakes the scheduler when it ends.
    let next_at: Option<String> = sqlx::query_scalar(
        "select next_run_at from automations
         where status = 'active' and next_run_at is not null
           and id not in (select value from json_each(?))
         order by next_run_at asc limit 1",
    )
    .bind(app.automations.running_ids())
    .fetch_optional(app.db.read())
    .await?
    .flatten();

    let Some(next_at) = next_at else {
        return Ok(MAX_SCHEDULER_SLEEP);
    };
    let Ok(target_ts) = next_at.parse::<Timestamp>() else {
        return Ok(MAX_SCHEDULER_SLEEP);
    };
    let diff_ms = target_ts
        .as_millisecond()
        .saturating_sub(Timestamp::now().as_millisecond())
        .max(200);
    let secs = Duration::from_millis(u64::try_from(diff_ms).unwrap_or(30_000));
    Ok(secs.min(MAX_SCHEDULER_SLEEP))
}

enum Claim {
    Started(String),
    /// It changed since it was read, or expired while Patterm wasn't running.
    NotDue,
    /// Its next time can't be worked out, for this reason.
    Paused(String),
}

/// Moves a due automation on to its next time and records the run, both before
/// anything starts, so a crash can't start the same run twice.
async fn claim_due(
    db: &Database,
    row: &mut AutomationRow,
    scheduled_for: &str,
) -> AppResult<Claim> {
    let now_ms = Timestamp::now().as_millisecond();
    // A run due right at the expiry still starts if only the scheduler was late.
    let late_ms = i64::try_from(MAX_SCHEDULER_SLEEP.as_millis()).unwrap_or(i64::MAX);
    let expired = row
        .expires_at
        .as_deref()
        .and_then(parse_iso)
        .is_some_and(|expires| now_ms > expires.saturating_add(late_ms));
    let next = if expired {
        Ok(None)
    } else {
        next_time(row, now_ms)
    };
    let (status, next, error) = match next {
        Ok(Some(next)) => (AutomationStatus::Active, Some(next), None),
        Ok(None) => (AutomationStatus::Done, None, None),
        Err(error) => (
            AutomationStatus::Paused,
            None,
            Some(format!(
                "Paused because its schedule can't be read: {error}. Edit the schedule to start it again."
            )),
        ),
    };

    let mut tx = db.begin().await?;
    let claimed = sqlx::query(
        "update automations
         set status = ?, next_run_at = ?, updated_at = ?, last_output = coalesce(?, last_output),
             last_outcome = iif(? is null, last_outcome, 'failed')
         where id = ? and status = 'active' and next_run_at = ?",
    )
    .bind(status.as_str())
    .bind(next.as_deref())
    .bind(now_iso())
    .bind(error.as_deref())
    .bind(error.as_deref())
    .bind(&row.id)
    .bind(scheduled_for)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let claim = if claimed == 0 {
        Claim::NotDue
    } else if let Some(error) = error {
        Claim::Paused(error)
    } else if expired {
        Claim::NotDue
    } else {
        Claim::Started(start_run(&mut tx, row, scheduled_for).await?)
    };
    tx.commit().await?;
    row.status = status.as_str().to_owned();
    row.next_run_at = next;
    Ok(claim)
}

fn next_time(row: &AutomationRow, after_ms: i64) -> AppResult<Option<String>> {
    next_run_at(
        &serde_json::from_str(&row.trigger_json)?,
        &row.timezone,
        row.expires_at.as_deref(),
        after_ms,
    )
}

async fn start_run(
    tx: &mut SqliteConnection,
    row: &AutomationRow,
    scheduled_for: &str,
) -> AppResult<String> {
    let run_id = format!("run_{}", uuid::Uuid::new_v4());
    let now = now_iso();
    sqlx::query(
        "insert into automation_runs (
            id, automation_id, scheduled_for, started_at, project_id, status, created_at
         ) values (?, ?, ?, ?, ?, 'running', ?)",
    )
    .bind(&run_id)
    .bind(&row.id)
    .bind(scheduled_for)
    .bind(&now)
    .bind(row.project_id.as_deref())
    .bind(&now)
    .execute(tx)
    .await?;
    Ok(run_id)
}

/// Fails runs that were cut short before their outcome was recorded: `run_id`,
/// or every one of them at startup.
pub async fn fail_unfinished_runs(
    db: &Database,
    run_id: Option<&str>,
    message: &str,
) -> AppResult<()> {
    sqlx::query(
        "update automation_runs
         set status = 'failed', outcome = 'failed', finished_at = ?, output = ?, excerpt = ?
         where status = 'running' and process_id is null and id = coalesce(?, id)",
    )
    .bind(now_iso())
    .bind(message)
    .bind(excerpt_of(message))
    .bind(run_id)
    .execute(db.write())
    .await?;
    Ok(())
}

async fn execute(
    app: &App,
    row: AutomationRow,
    run_id: String,
    scheduled_for: String,
    manual: bool,
) -> AppResult<AutomationRunRecord> {
    let result = execute_row(app, row, run_id.clone(), scheduled_for, manual).await;
    if let Err(error) = &result {
        fail_unfinished_runs(&app.db, Some(&run_id), &error.to_string()).await?;
        events::data_changed(app, &[ChangeTopic::Routines]).await;
    }
    result
}

async fn execute_row(
    app: &App,
    row: AutomationRow,
    run_id: String,
    scheduled_for: String,
    manual: bool,
) -> AppResult<AutomationRunRecord> {
    let started = Instant::now();
    let started_at = now_iso();

    let action: AutomationAction = serde_json::from_str(&row.action_json)?;
    let target: AutomationTarget = serde_json::from_str(&row.target_json)?;
    let caps: Vec<String> = serde_json::from_str(&row.approved_capabilities)?;
    let state_val: Option<Value> = row
        .state_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?;

    enum Step {
        Script(TickOutcome),
        DirectPrompt(String),
    }

    let step = if let Some(reason) = verify_bot_creator_access(&app.db, &row).await? {
        Step::Script(TickOutcome::Failed {
            error: reason,
            policy_or_config: true,
            logs: None,
        })
    } else {
        match action {
            AutomationAction::Code { ref code, ref args } => {
                let workdir = resolve_workdir(
                    &app.db,
                    row.project_id.as_deref(),
                    &app.automations.data_dir,
                )
                .await;
                let caller = build_script_caller(&app.db, &row).await;
                let outcome = code::run_script(
                    app,
                    ExecutionInput {
                        automation_id: &row.id,
                        name: &row.name,
                        code,
                        args: args.as_ref(),
                        state: state_val.as_ref(),
                        approved_capabilities: &caps,
                        run_count: row.run_count,
                        last_run_at: row.last_run_at.as_deref(),
                        workdir: &workdir,
                        caller,
                        timeout: None,
                    },
                )
                .await?;
                Step::Script(outcome)
            }
            AutomationAction::Prompt { ref prompt } => {
                let now_ms = Timestamp::now().as_millisecond();
                let (previous_at, since_at) = prompt_cursors(
                    &app.db,
                    &row.id,
                    &run_id,
                    &target,
                    row.last_run_at.as_deref(),
                )
                .await?;
                let rendered = render_prompt(
                    prompt,
                    PromptValues {
                        scheduled_for: now_ms,
                        timezone: &row.timezone,
                        last_run_at: previous_at.as_deref().and_then(parse_iso),
                        since: since_at.as_deref().and_then(parse_iso),
                    },
                );
                Step::DirectPrompt(rendered)
            }
        }
    };

    let finished_at = now_iso();
    let duration_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);

    let (
        outcome_kind,
        run_status,
        output_text,
        next_state,
        state_changed,
        script_done,
        dispatch_prompt,
        policy_or_config,
        failed_msg,
    ) = match step {
        Step::Script(TickOutcome::Quiet {
            next_state,
            state_changed,
            done,
            logs,
        }) => (
            Some(AutomationOutcome::Quiet),
            RoutineRunStatus::Reported,
            logs,
            Some(next_state),
            state_changed,
            done,
            None,
            false,
            None,
        ),
        Step::Script(TickOutcome::Fired {
            prompt,
            next_state,
            state_changed,
            done,
            logs,
        }) => {
            let output = match logs {
                Some(l) => Some(format!("{prompt}\n\n[logs]\n{l}")),
                None => Some(prompt.clone()),
            };
            (
                Some(AutomationOutcome::Fired),
                RoutineRunStatus::Reported,
                output,
                Some(next_state),
                state_changed,
                done,
                Some(prompt),
                false,
                None,
            )
        }
        Step::Script(TickOutcome::Skipped { reason, logs }) => {
            let output = match logs {
                Some(l) => Some(format!("{reason}\n\n[logs]\n{l}")),
                None => Some(reason),
            };
            (
                Some(AutomationOutcome::Skipped),
                RoutineRunStatus::Skipped,
                output,
                None,
                false,
                false,
                None,
                false,
                None,
            )
        }
        Step::Script(TickOutcome::Failed {
            error,
            policy_or_config,
            logs,
        }) => {
            let output = match logs {
                Some(l) => Some(format!("{error}\n\n[logs]\n{l}")),
                None => Some(error.clone()),
            };
            (
                Some(AutomationOutcome::Failed),
                RoutineRunStatus::Failed,
                output,
                None,
                false,
                false,
                None,
                policy_or_config,
                Some(error),
            )
        }
        Step::DirectPrompt(prompt) => (
            Some(AutomationOutcome::Fired),
            RoutineRunStatus::Reported,
            Some(prompt.clone()),
            None,
            false,
            false,
            Some(prompt),
            false,
            None,
        ),
    };

    // Execute prompt dispatch when Fired.
    let mut final_status = run_status;
    let mut final_outcome = outcome_kind;
    let mut final_output = output_text;
    let mut final_policy_err = policy_or_config;
    let mut final_failed_msg = failed_msg;
    let mut spawned_process: Option<String> = None;
    let mut spawned_session: Option<String> = None;
    let mut mark_target_gone_done = false;

    if let Some(prompt) = dispatch_prompt {
        match dispatch_target(app, &row, &target, &scheduled_for, &prompt).await {
            Ok(Some((pid, sid))) => {
                spawned_process = Some(pid);
                spawned_session = Some(sid);
                final_status = RoutineRunStatus::Running;
            }
            Ok(None) => {}
            Err(TargetDispatchError::SessionGone(msg)) => {
                final_status = RoutineRunStatus::Skipped;
                final_outcome = Some(AutomationOutcome::Skipped);
                final_output = Some(msg);
                mark_target_gone_done = true;
            }
            Err(TargetDispatchError::Failed(msg)) => {
                final_status = RoutineRunStatus::Failed;
                final_outcome = Some(AutomationOutcome::Failed);
                final_output = Some(msg.clone());
                final_policy_err = true;
                final_failed_msg = Some(msg);
            }
        }
    }

    let now_ms = Timestamp::now().as_millisecond();
    let excerpt = final_output.as_deref().map(excerpt_of);

    // Atomic live-state check + state/counters/run log commit + quiet run pruning.
    let mut tx = app.db.begin().await?;
    #[derive(sqlx::FromRow)]
    struct LiveAutomationState {
        status: String,
        trigger_json: String,
        timezone: String,
        expires_at: Option<String>,
        target_json: String,
        next_run_at: Option<String>,
        consecutive_failures: i64,
        state_json: Option<String>,
    }
    let live: Option<LiveAutomationState> = sqlx::query_as(
        "select status, trigger_json, timezone, expires_at, target_json, next_run_at,
                consecutive_failures, state_json
         from automations where id = ?",
    )
    .bind(&row.id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(live) = live else {
        tx.rollback().await?;
        events::data_changed(app, &[ChangeTopic::Routines]).await;
        return Ok(AutomationRunRecord {
            id: run_id,
            automation_id: row.id,
            scheduled_for,
            started_at: Some(started_at),
            reported_at: None,
            finished_at: if spawned_process.is_some() {
                None
            } else {
                Some(finished_at)
            },
            duration_ms: Some(duration_ms),
            status: final_status,
            outcome: final_outcome,
            output: final_output,
            state_changed,
            report_status: None,
            needs_you: false,
            excerpt,
            report: None,
            live: spawned_process.is_some(),
            session_id: spawned_session,
            process_id: spawned_process,
            project_id: row.project_id,
        });
    };

    let live_trigger: AutomationTrigger = serde_json::from_str(&live.trigger_json)?;
    let live_status = AutomationStatus::parse(&live.status).unwrap_or(AutomationStatus::Active);
    let schedule_changed = live.trigger_json != row.trigger_json
        || live.timezone != row.timezone
        || live.expires_at != row.expires_at
        || live.next_run_at != row.next_run_at;
    let target_changed = live.target_json != row.target_json;
    let started_one_shot = matches!(
        serde_json::from_str::<AutomationTrigger>(&row.trigger_json)?,
        AutomationTrigger::At { .. }
    );

    let (next_status, next_run_at) = if script_done || (mark_target_gone_done && !target_changed) {
        (AutomationStatus::Done, None)
    } else if live_status != AutomationStatus::Active {
        // Respect concurrent pauses (`Paused`) or completions (`Done`).
        (live_status, None)
    } else if schedule_changed {
        // Preserve a schedule concurrently saved while this run was in flight.
        (AutomationStatus::Active, live.next_run_at.clone())
    } else if started_one_shot && (!manual || final_outcome == Some(AutomationOutcome::Fired)) {
        (AutomationStatus::Done, None)
    } else if manual {
        (AutomationStatus::Active, live.next_run_at.clone())
    } else {
        match next_run_at(
            &live_trigger,
            &live.timezone,
            live.expires_at.as_deref(),
            now_ms,
        )? {
            Some(next) => (AutomationStatus::Active, Some(next)),
            None => (AutomationStatus::Done, None),
        }
    };

    let next_failures = match final_outcome {
        Some(AutomationOutcome::Failed) => live.consecutive_failures.saturating_add(1),
        Some(AutomationOutcome::Skipped) => live.consecutive_failures,
        _ => 0,
    };
    let next_state_json = if state_changed {
        next_state.as_ref().map(serde_json::to_string).transpose()?
    } else {
        live.state_json.clone()
    };

    sqlx::query(
        "update automations
         set status = ?, state_json = ?, run_count = run_count + 1,
             consecutive_failures = ?, next_run_at = ?, last_run_at = ?,
             last_outcome = ?, last_output = ?, updated_at = ?
         where id = ?",
    )
    .bind(next_status.as_str())
    .bind(next_state_json.as_deref())
    .bind(next_failures)
    .bind(next_run_at.as_deref())
    .bind(&started_at)
    .bind(final_outcome.map(AutomationOutcome::as_str))
    .bind(final_output.as_deref())
    .bind(&finished_at)
    .bind(&row.id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "update automation_runs
         set finished_at = ?, duration_ms = ?, session_id = ?, process_id = ?, status = ?,
             outcome = ?, output = ?, state_changed = ?, excerpt = ?
         where id = ?",
    )
    .bind(if spawned_process.is_some() {
        None
    } else {
        Some(finished_at.as_str())
    })
    .bind(duration_ms)
    .bind(spawned_session.as_deref())
    .bind(spawned_process.as_deref())
    .bind(final_status.as_str())
    .bind(final_outcome.map(AutomationOutcome::as_str))
    .bind(final_output.as_deref())
    .bind(i64::from(state_changed))
    .bind(excerpt.as_deref())
    .bind(&run_id)
    .execute(&mut *tx)
    .await?;

    if final_outcome == Some(AutomationOutcome::Quiet) {
        sqlx::query(
            "delete from automation_runs
             where automation_id = ? and outcome = 'quiet'
               and id not in (
                   select id from automation_runs
                   where automation_id = ? and outcome = 'quiet'
                   order by scheduled_for desc, created_at desc
                   limit ?
               )",
        )
        .bind(&row.id)
        .bind(&row.id)
        .bind(QUIET_RUN_RETENTION)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    if let Some(err) = final_failed_msg
        && (final_policy_err || (next_failures >= 3 && next_failures % 3 == 0))
    {
        surface_failure(app, &row, &target, &err, final_policy_err).await;
    }

    events::data_changed(app, &[ChangeTopic::Routines]).await;

    Ok(AutomationRunRecord {
        id: run_id,
        automation_id: row.id,
        scheduled_for,
        started_at: Some(started_at),
        reported_at: None,
        finished_at: if spawned_process.is_some() {
            None
        } else {
            Some(finished_at)
        },
        duration_ms: Some(duration_ms),
        status: final_status,
        outcome: final_outcome,
        output: final_output,
        state_changed,
        report_status: None,
        needs_you: false,
        excerpt,
        report: None,
        live: spawned_process.is_some(),
        session_id: spawned_session,
        process_id: spawned_process,
        project_id: row.project_id,
    })
}

enum TargetDispatchError {
    SessionGone(String),
    Failed(String),
}

async fn dispatch_target(
    app: &App,
    row: &AutomationRow,
    target: &AutomationTarget,
    scheduled_for: &str,
    prompt: &str,
) -> Result<Option<(String, String)>, TargetDispatchError> {
    match target {
        AutomationTarget::WakeBot { bot_id } => {
            app.bots_relay
                .deliver_automation_prompt(
                    app,
                    bot_id,
                    &row.id,
                    &row.name,
                    row.project_id.as_deref(),
                    prompt,
                )
                .await
                .map_err(|err| TargetDispatchError::Failed(err.to_string()))?;
            Ok(None)
        }
        AutomationTarget::WakeSession { process_id } => {
            let status: Option<String> =
                sqlx::query_scalar("select status from processes where id = ?")
                    .bind(process_id)
                    .fetch_optional(app.db.read())
                    .await
                    .map_err(|err| TargetDispatchError::Failed(err.to_string()))?;
            if status.as_deref() != Some("running") {
                return Err(TargetDispatchError::SessionGone(format!(
                    "Target session {process_id} is no longer running"
                )));
            }
            let text = format!("[Patterm automation \"{}\"]\n{prompt}", row.name);
            match agent_messages::type_into(app, process_id, &text, false).await {
                Ok(Typed::Sent | Typed::Queued(_) | Typed::Uncertain) => Ok(None),
                Ok(Typed::Dropped) => Err(TargetDispatchError::Failed(
                    "Target session refused automation delivery".to_owned(),
                )),
                Err(err) => Err(TargetDispatchError::Failed(err.to_string())),
            }
        }
        AutomationTarget::SpawnAgent {
            harness,
            preset,
            model,
            reasoning,
            service_tier,
            worktree_id,
            ..
        } => {
            let (project_id, cwd) = match &row.project_id {
                Some(pid) => (pid.clone(), None),
                None => {
                    let cwd = app
                        .routines
                        .workspace_directory(app)
                        .await
                        .map_err(|err| TargetDispatchError::Failed(err.to_string()))?;
                    (ASSISTANT_PROJECT_ID.to_owned(), Some(cwd))
                }
            };
            let started = launch::start(
                app,
                Launch {
                    harness: harness.as_str().to_owned(),
                    preset: preset.clone(),
                    model: model.clone(),
                    reasoning: reasoning.clone(),
                    service_tier: service_tier.clone(),
                    project_id,
                    cwd,
                    worktree_id: worktree_id.clone(),
                    session_role: if row.project_id.is_none() {
                        "routine"
                    } else {
                        "orchestrator"
                    },
                    name: row.name.clone(),
                    initial_prompt: agent_instructions(row, scheduled_for, prompt),
                },
            )
            .await
            .map_err(|err| TargetDispatchError::Failed(err.to_string()))?;
            Ok(Some((started.process_id, started.session_id)))
        }
    }
}

/// What a new agent is told: which automation started it, to report back, then its task.
fn agent_instructions(row: &AutomationRow, scheduled_for: &str, prompt: &str) -> String {
    let when = parse_iso(scheduled_for)
        .and_then(|at| format_local(at, &row.timezone))
        .unwrap_or_default();
    let mut lines = format!(
        "[Patterm automation \"{}\", run for {when} {}]\n\
         A Patterm automation started you. Do the task below without waiting for the user. When you finish, call report_to_parent once with a short summary of what you did and where any output is, such as file paths or URLs; use status blocked or failed if you could not finish. Patterm stops this session after it reports and goes idle.",
        row.name, row.timezone
    );
    if row.project_id.is_none() {
        lines.push_str("\nYou have no project of your own: get_project_status without project_id lists every project, and project tools need project_id.");
    }
    format!("{lines}\n\n{prompt}")
}

async fn surface_failure(
    app: &App,
    row: &AutomationRow,
    target: &AutomationTarget,
    error: &str,
    policy_or_config: bool,
) {
    let title = format!("Automation failed: {}", row.name);
    let body = if policy_or_config {
        format!("{error} Update Settings → MCP servers or recreate the automation.")
    } else {
        error.to_owned()
    };
    let _ = notifications::raise(
        app,
        Raise {
            project_id: row.project_id.as_deref(),
            title: Some(&title),
            body: Some(&body),
            dedupe: Dedupe::Key(format!("automation-fail:{}", row.id)),
            ..Raise::new(NotificationSource::Runtime, NotificationKind::Failure)
        },
    )
    .await;

    if let AutomationTarget::WakeBot { bot_id } = target {
        let note = format!(
            "Automation \"{}\" failed ({}). Tell the user what needs adjusting if action is required.",
            row.name, body
        );
        let _ = app
            .bots_relay
            .deliver_automation_prompt(
                app,
                bot_id,
                &row.id,
                &row.name,
                row.project_id.as_deref(),
                &note,
            )
            .await;
    }
}

/// Idempotently copies any legacy rows in `routines`/`routine_runs` into
/// `automations`/`automation_runs` and disables those legacy rows so M8 imports
/// never double-execute.
pub async fn migrate_legacy_routines(db: &Database) -> AppResult<()> {
    let mut tx = db.begin().await?;
    sqlx::query(
        "insert or ignore into automations (
            id, project_id, name, status, trigger_json, timezone, expires_at,
            action_type, action_json, target_json, script_hash, approved_capabilities,
            state_json, run_count, consecutive_failures, next_run_at, last_run_at,
            last_outcome, last_output, created_by_type, created_by_id,
            created_by_process_id, created_by_remote_name, created_by_remote_process_id,
            created_at, updated_at
        )
        select
            r.id,
            r.project_id,
            r.name,
            case
                when r.enabled != 0 then 'active'
                when r.run_at is not null and r.run_at != ''
                    and exists(
                        select 1 from routine_runs rr
                        where rr.routine_id = r.id and rr.status in ('reported', 'failed', 'skipped')
                    ) then 'done'
                else 'paused'
            end,
            case
                when r.run_at is not null and r.run_at != '' then
                    json_object('type', 'at', 'at', r.run_at)
                else
                    json_object(
                        'type', 'cron',
                        'cron',
                        case
                            when length(r.time) = 5 and substr(r.time, 3, 1) = ':' then
                                cast(substr(r.time, 4, 2) as integer) || ' ' ||
                                cast(substr(r.time, 1, 2) as integer) || ' * * ' ||
                                coalesce(
                                    nullif(
                                        (select group_concat(value, ',') from json_each(r.days)),
                                        ''
                                    ),
                                    '*'
                                )
                            else '0 9 * * *'
                        end
                    )
            end,
            r.timezone,
            null,
            'prompt',
            json_object('type', 'prompt', 'prompt', r.prompt),
            json_object(
                'type', 'spawn_agent',
                'harness', r.harness,
                'preset', r.preset,
                'model', r.model,
                'reasoning', r.reasoning,
                'service_tier', r.service_tier,
                'worktree_id', r.worktree_id,
                'delivery', r.delivery,
                'delivery_bot_id', r.delivery_bot_id
            ),
            null,
            '[]',
            null,
            (select count(*) from routine_runs rr where rr.routine_id = r.id),
            0,
            case when r.enabled != 0 then r.next_run_at else null end,
            (select max(coalesce(rr.started_at, rr.created_at)) from routine_runs rr where rr.routine_id = r.id),
            (
                select case rr.status
                    when 'reported' then 'fired'
                    when 'failed' then 'failed'
                    when 'skipped' then 'skipped'
                    else null
                end
                from routine_runs rr
                where rr.routine_id = r.id
                order by rr.scheduled_for desc, rr.created_at desc
                limit 1
            ),
            (
                select coalesce(rr.report, rr.excerpt)
                from routine_runs rr
                where rr.routine_id = r.id
                order by rr.scheduled_for desc, rr.created_at desc
                limit 1
            ),
            r.created_by_type,
            r.created_by_id,
            null,
            r.created_by_remote_name,
            r.created_by_remote_process_id,
            r.created_at,
            r.updated_at
        from routines r",
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "insert or ignore into automation_runs (
            id, automation_id, scheduled_for, started_at, reported_at, finished_at,
            duration_ms, project_id, session_id, process_id, status, outcome,
            output, state_changed, report_status, excerpt, report, created_at
        )
        select
            rr.id,
            rr.routine_id,
            rr.scheduled_for,
            rr.started_at,
            rr.reported_at,
            rr.finished_at,
            null,
            rr.project_id,
            rr.session_id,
            rr.process_id,
            rr.status,
            case rr.status
                when 'reported' then 'fired'
                when 'failed' then 'failed'
                when 'skipped' then 'skipped'
                else null
            end,
            coalesce(rr.report, rr.excerpt),
            0,
            rr.report_status,
            rr.excerpt,
            rr.report,
            rr.created_at
        from routine_runs rr
        where exists(select 1 from automations a where a.id = rr.routine_id)",
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "update routines set enabled = 0, next_run_at = null
         where enabled != 0 or next_run_at is not null",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

fn default_target(creator: &Creator) -> AutomationTarget {
    match creator {
        Creator::Bot { bot_id, .. } => AutomationTarget::WakeBot {
            bot_id: bot_id.clone(),
        },
        Creator::Agent {
            process_id: Some(pid),
            ..
        } => AutomationTarget::WakeSession {
            process_id: pid.clone(),
        },
        Creator::Agent { .. } | Creator::User => AutomationTarget::WakeBot {
            bot_id: ASSISTANT_BOT_ID.to_owned(),
        },
    }
}

async fn ensure_project_exists(db: &Database, project_id: &str) -> AppResult<()> {
    let exists: Option<i64> = sqlx::query_scalar(
        "select 1 from projects where id = ? and kind in ('workspace', 'personal')",
    )
    .bind(project_id)
    .fetch_optional(db.read())
    .await?;
    if exists.is_none() {
        return Err(AppError::refused(format!("unknown project: {project_id}")));
    }
    Ok(())
}

async fn validate_target(
    app: &App,
    target: &AutomationTarget,
    project_id: Option<&str>,
) -> AppResult<()> {
    match target {
        AutomationTarget::WakeBot { bot_id } => {
            let Some(bot) = crate::bots::settings::bot(&app.db, bot_id).await? else {
                return Err(AppError::refused(format!("unknown bot: {bot_id}")));
            };
            if let Some(pid) = project_id
                && !bot.purview.allows(pid)
            {
                return Err(AppError::refused(format!(
                    "bot {} cannot access project {pid}",
                    bot.name
                )));
            }
            Ok(())
        }
        AutomationTarget::WakeSession { process_id } => {
            let row: Option<(String, Option<String>)> =
                sqlx::query_as("select status, project_id from processes where id = ?")
                    .bind(process_id)
                    .fetch_optional(app.db.read())
                    .await?;
            let Some((status, proc_project)) = row else {
                return Err(AppError::refused(format!("unknown process: {process_id}")));
            };
            if status != "running" {
                return Err(AppError::refused(format!(
                    "process {process_id} is not running"
                )));
            }
            if let Some(pid) = project_id
                && proc_project.as_deref() != Some(pid)
            {
                return Err(AppError::refused(
                    "target session belongs to another project",
                ));
            }
            Ok(())
        }
        AutomationTarget::SpawnAgent {
            harness,
            preset,
            worktree_id,
            delivery,
            delivery_bot_id,
            ..
        } => {
            if HarnessId::parse(harness.as_str()).is_none() {
                return Err(AppError::refused(format!(
                    "unknown harness: {}",
                    harness.as_str()
                )));
            }
            if let Some(preset) = preset.as_deref()
                && !launch::preset_exists(&app.db, harness.as_str(), preset).await?
            {
                return Err(AppError::refused(format!("unknown preset: {preset}")));
            }
            if let Some(worktree_id) = worktree_id.as_deref() {
                let wt_project: Option<String> =
                    sqlx::query_scalar("select project_id from worktrees where id = ?")
                        .bind(worktree_id)
                        .fetch_optional(app.db.read())
                        .await?;
                match (wt_project.as_deref(), project_id) {
                    (None, _) => {
                        return Err(AppError::refused(format!(
                            "unknown worktree: {worktree_id}"
                        )));
                    }
                    (Some(_), None) => {
                        return Err(AppError::refused(
                            "worktree_id requires project_id on spawn_agent automations",
                        ));
                    }
                    (Some(owner), Some(pid)) if owner != pid => {
                        return Err(AppError::refused(
                            "worktree does not belong to this automation's project",
                        ));
                    }
                    _ => {}
                }
            }
            if *delivery == RoutineDelivery::Bot {
                let Some(bot_id) = delivery_bot_id.as_deref() else {
                    return Err(AppError::refused(
                        "delivery_bot_id is required when delivery is 'bot'",
                    ));
                };
                if crate::bots::settings::bot(&app.db, bot_id).await?.is_none() {
                    return Err(AppError::refused(format!("unknown bot: {bot_id}")));
                }
            }
            Ok(())
        }
    }
}

async fn resolve_workdir(db: &Database, project_id: Option<&str>, fallback: &Path) -> PathBuf {
    if let Some(project_id) = project_id
        && let Ok(Some(path)) =
            sqlx::query_scalar::<_, String>("select path from projects where id = ?")
                .bind(project_id)
                .fetch_optional(db.read())
                .await
    {
        let pb = PathBuf::from(&path);
        if pb.is_dir() {
            return pb;
        }
    }
    fallback.to_path_buf()
}

fn args_norm(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

async fn verify_bot_creator_access(
    db: &Database,
    row: &AutomationRow,
) -> AppResult<Option<String>> {
    if row.created_by_type != "bot" {
        return Ok(None);
    }
    let Some(bot_id) = row.created_by_id.as_deref() else {
        return Ok(Some("Automation creator bot ID is missing".to_owned()));
    };
    let Some(bot) = crate::bots::settings::bot(db, bot_id).await? else {
        return Ok(Some(format!("Bot '{bot_id}' no longer exists")));
    };
    if !bot.enabled {
        return Ok(Some(format!("Bot '{bot_id}' is disabled")));
    }
    if bot_id != ASSISTANT_BOT_ID
        && let Some(pid) = row.project_id.as_deref()
        && !bot.purview.allows(pid)
    {
        return Ok(Some(format!(
            "Bot '{bot_id}' no longer has access to project '{pid}'"
        )));
    }
    Ok(None)
}

async fn prompt_cursors(
    db: &Database,
    automation_id: &str,
    run_id: &str,
    target: &AutomationTarget,
    fallback_last: Option<&str>,
) -> AppResult<(Option<String>, Option<String>)> {
    let previous: Option<String> = sqlx::query_scalar::<_, Option<String>>(
        "select started_at from automation_runs
         where automation_id = ? and id != ? and started_at is not null
         order by started_at desc limit 1",
    )
    .bind(automation_id)
    .bind(run_id)
    .fetch_optional(db.read())
    .await?
    .flatten()
    .or_else(|| fallback_last.map(str::to_owned));

    let since: Option<String> = match target {
        AutomationTarget::SpawnAgent { .. } => sqlx::query_scalar::<_, Option<String>>(
            "select reported_at from automation_runs
             where automation_id = ? and status = 'reported'
               and report_status in ('completed', 'no_findings')
               and reported_at is not null
             order by reported_at desc limit 1",
        )
        .bind(automation_id)
        .fetch_optional(db.read())
        .await?
        .flatten(),
        _ => sqlx::query_scalar::<_, Option<String>>(
            "select coalesce(reported_at, finished_at) from automation_runs
             where automation_id = ? and status = 'reported' and outcome = 'fired'
               and coalesce(reported_at, finished_at) is not null
             order by coalesce(reported_at, finished_at) desc limit 1",
        )
        .bind(automation_id)
        .fetch_optional(db.read())
        .await?
        .flatten(),
    };
    Ok((previous, since))
}

async fn build_script_caller(db: &Database, row: &AutomationRow) -> Caller {
    if row.created_by_type == "bot"
        && let Some(bot_id) = row.created_by_id.as_deref()
    {
        let is_assistant = bot_id == ASSISTANT_BOT_ID;
        // Keep the bot's own hidden project so ContextActor/project_for always
        // enforce live bot.purview rather than implicitly trusting row.project_id.
        let project_id = crate::bots::project_id(bot_id);
        let path: Option<String> = sqlx::query_scalar("select path from projects where id = ?")
            .bind(&project_id)
            .fetch_optional(db.read())
            .await
            .ok()
            .flatten();
        return Caller {
            session_id: String::new(),
            project_id,
            process_id: None,
            session_role: if is_assistant {
                "assistant".to_owned()
            } else {
                "bot".to_owned()
            },
            bot_id: Some(bot_id.to_owned()),
            harness: None,
            cwd: path.clone(),
            worktree_id: None,
            title: None,
            parent_process_id: None,
            project_path: path,
        };
    }

    if let Some(pid) = row.project_id.as_deref() {
        let path: Option<String> = sqlx::query_scalar("select path from projects where id = ?")
            .bind(pid)
            .fetch_optional(db.read())
            .await
            .ok()
            .flatten();
        return Caller {
            session_id: row.created_by_id.clone().unwrap_or_default(),
            project_id: pid.to_owned(),
            process_id: None,
            session_role: "orchestrator".to_owned(),
            bot_id: None,
            harness: None,
            cwd: path.clone(),
            worktree_id: None,
            title: None,
            parent_process_id: None,
            project_path: path,
        };
    }

    Caller {
        session_id: String::new(),
        project_id: String::new(),
        process_id: None,
        session_role: "routine".to_owned(),
        bot_id: None,
        harness: None,
        cwd: None,
        worktree_id: None,
        title: None,
        parent_process_id: None,
        project_path: None,
    }
}

fn excerpt_of(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= EXCERPT_LIMIT {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(EXCERPT_LIMIT - 1).collect();
    out.push('…');
    out
}

#[derive(Clone, Debug, sqlx::FromRow)]
struct AutomationRow {
    id: String,
    project_id: Option<String>,
    project_name: Option<String>,
    name: String,
    status: String,
    trigger_json: String,
    timezone: String,
    expires_at: Option<String>,
    action_type: String,
    action_json: String,
    target_json: String,
    script_hash: Option<String>,
    approved_capabilities: String,
    state_json: Option<String>,
    run_count: i64,
    consecutive_failures: i64,
    next_run_at: Option<String>,
    last_run_at: Option<String>,
    last_outcome: Option<String>,
    last_output: Option<String>,
    created_by_type: String,
    created_by_id: Option<String>,
    created_by_process_id: Option<String>,
    created_by_remote_name: Option<String>,
    created_by_remote_process_id: Option<String>,
    created_at: String,
    updated_at: String,
}

#[derive(Clone, Debug, sqlx::FromRow)]
struct AutomationRunRow {
    id: String,
    automation_id: String,
    scheduled_for: String,
    started_at: Option<String>,
    reported_at: Option<String>,
    finished_at: Option<String>,
    duration_ms: Option<i64>,
    project_id: Option<String>,
    session_id: Option<String>,
    process_id: Option<String>,
    status: String,
    outcome: Option<String>,
    output: Option<String>,
    state_changed: i64,
    report_status: Option<String>,
    excerpt: Option<String>,
    report: Option<String>,
    live: Option<i64>,
}

impl AutomationRunRow {
    fn into_protocol(self) -> AutomationRunRecord {
        let status = RoutineRunStatus::parse(&self.status).unwrap_or(RoutineRunStatus::Failed);
        let outcome = self.outcome.as_deref().and_then(AutomationOutcome::parse);
        let report_status = self
            .report_status
            .as_deref()
            .and_then(RoutineReportStatus::parse);
        let needs_you = matches!(
            report_status,
            Some(RoutineReportStatus::Blocked | RoutineReportStatus::Failed)
        );
        AutomationRunRecord {
            id: self.id,
            automation_id: self.automation_id,
            scheduled_for: self.scheduled_for,
            started_at: self.started_at,
            reported_at: self.reported_at,
            finished_at: self.finished_at,
            duration_ms: self.duration_ms,
            status,
            outcome,
            output: self.output,
            state_changed: self.state_changed != 0,
            report_status,
            needs_you,
            excerpt: self.excerpt,
            report: self.report,
            live: self.live.unwrap_or(0) != 0,
            session_id: self.session_id,
            process_id: self.process_id,
            project_id: self.project_id,
        }
    }
}

async fn load_row(db: &Database, id: &str) -> AppResult<AutomationRow> {
    sqlx::query_as::<_, AutomationRow>(
        "select a.*, p.name as project_name
         from automations a
         left join projects p on p.id = a.project_id
         where a.id = ?",
    )
    .bind(id)
    .fetch_optional(db.read())
    .await?
    .ok_or_else(|| AppError::http(StatusCode::NOT_FOUND, "Unknown automation"))
}

async fn hydrate_record(db: &Database, row: AutomationRow) -> AppResult<AutomationRecord> {
    let trigger: AutomationTrigger = serde_json::from_str(&row.trigger_json)?;
    let action: AutomationAction = serde_json::from_str(&row.action_json)?;
    let target: AutomationTarget = serde_json::from_str(&row.target_json)?;
    let approved_capabilities: Vec<String> = serde_json::from_str(&row.approved_capabilities)?;
    let state: Option<Value> = row
        .state_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?;
    let status = AutomationStatus::parse(&row.status).unwrap_or(AutomationStatus::Paused);
    let last_outcome = row
        .last_outcome
        .as_deref()
        .and_then(AutomationOutcome::parse);

    let last_run: Option<AutomationRunRow> = sqlx::query_as(
        "select r.*, (p.status = 'running') as live
         from automation_runs r
         left join processes p on p.id = r.process_id
         where r.automation_id = ?
         order by r.scheduled_for desc, r.created_at desc
         limit 1",
    )
    .bind(&row.id)
    .fetch_optional(db.read())
    .await?;

    let waiting_run: Option<AutomationRunRow> = sqlx::query_as(
        "select r.*, (p.status = 'running') as live
         from automation_runs r
         left join processes p on p.id = r.process_id
         where r.automation_id = ? and r.status = 'reported' and r.report_status in ('blocked', 'failed')
         order by r.scheduled_for desc, r.created_at desc
         limit 1",
    )
    .bind(&row.id)
    .fetch_optional(db.read())
    .await?;

    let creator_name = if let Some(remote_name) = &row.created_by_remote_name {
        Some(remote_name.clone())
    } else if row.created_by_type == "bot"
        && let Some(bot_id) = row.created_by_id.as_deref()
    {
        crate::bots::settings::bot(db, bot_id)
            .await
            .ok()
            .flatten()
            .map(|bot| bot.name)
    } else if row.created_by_type == "agent"
        && let Some(session_id) = row.created_by_id.as_deref()
    {
        sqlx::query_scalar::<_, Option<String>>("select title from sessions where id = ?")
            .bind(session_id)
            .fetch_optional(db.read())
            .await
            .ok()
            .flatten()
            .flatten()
    } else {
        None
    };

    let created_by = RoutineCreator {
        kind: match row.created_by_type.as_str() {
            "agent" | "bot" => RoutineCreatorType::Agent,
            _ => RoutineCreatorType::User,
        },
        id: row.created_by_id,
        name: creator_name,
    };

    let _ = row.action_type;
    let _ = row.created_by_process_id;
    let _ = row.created_by_remote_process_id;

    Ok(AutomationRecord {
        id: row.id,
        project_id: row.project_id,
        project_name: row.project_name,
        name: row.name,
        status,
        trigger,
        timezone: row.timezone,
        expires_at: row.expires_at,
        action,
        target,
        script_hash: row.script_hash,
        approved_capabilities,
        state,
        run_count: row.run_count,
        consecutive_failures: row.consecutive_failures,
        next_run_at: row.next_run_at,
        last_run_at: row.last_run_at,
        last_outcome,
        last_output: row.last_output,
        created_by,
        last_run: last_run.map(AutomationRunRow::into_protocol),
        waiting_run: waiting_run.map(AutomationRunRow::into_protocol),
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Database;
    use tempfile::tempdir;

    #[tokio::test]
    async fn prompt_cursors_keeps_last_successful_report_after_failed_run() {
        let dir = tempdir().expect("tempdir");
        let db = Database::open(&dir.path().join("app.db"))
            .await
            .expect("db");
        db.migrate().await.expect("migrate");

        sqlx::query(
            "insert into routines (id, name, days, time, timezone, prompt, harness, created_by_type, created_at, updated_at)
             values ('daily', 'Daily', '[1,2,3,4,5]', '09:00', 'UTC', 'Check since {{since}}', 'codex', 'user', '2026-12-01T10:00:00Z', '2026-12-01T10:00:00Z')",
        )
        .execute(db.write())
        .await
        .expect("routine");

        sqlx::query(
            "insert into routine_runs (id, routine_id, scheduled_for, started_at, reported_at, status, report_status, created_at) values
             ('good', 'daily', '2026-12-03T09:00:00Z', '2026-12-03T09:00:01Z', '2026-12-03T09:05:00Z', 'reported', 'completed', '2026-12-03T09:00:00Z'),
             ('bad', 'daily', '2026-12-04T09:00:00Z', '2026-12-04T09:00:01Z', null, 'failed', null, '2026-12-04T09:00:00Z')",
        )
        .execute(db.write())
        .await
        .expect("runs");

        migrate_legacy_routines(&db)
            .await
            .expect("migrate legacy routines");

        let target = AutomationTarget::SpawnAgent {
            harness: patterm_protocol::routines::RoutineHarness::Codex,
            preset: None,
            model: None,
            reasoning: None,
            service_tier: None,
            worktree_id: None,
            delivery: RoutineDelivery::Notification,
            delivery_bot_id: None,
        };
        let (previous, since) =
            prompt_cursors(&db, "daily", "next", &target, Some("2026-12-04T09:00:01Z"))
                .await
                .expect("cursors");
        assert_eq!(previous.as_deref(), Some("2026-12-04T09:00:01Z"));
        assert_eq!(since.as_deref(), Some("2026-12-03T09:05:00Z"));

        delete_automation(&db, "daily").await.expect("delete");
        migrate_legacy_routines(&db).await.expect("the next start");
        assert!(load_row(&db, "daily").await.is_err(), "it stays deleted");
    }

    #[tokio::test]
    async fn a_due_run_is_claimed_once_and_only_if_it_has_not_expired() {
        let dir = tempdir().expect("tempdir");
        let db = Database::open(&dir.path().join("app.db"))
            .await
            .expect("db");
        db.migrate().await.expect("migrate");
        const DUE: &str = "2026-12-01T10:00:00.000Z";
        sqlx::query(
            r#"insert into automations (id, name, trigger_json, timezone, expires_at, action_type,
               action_json, target_json, next_run_at, created_by_type, created_at, updated_at)
             select value ->> 0, value ->> 0, value ->> 1, coalesce(value ->> 3, 'UTC'), value ->> 2, 'prompt', '{}', '{}',
               '2026-12-01T10:00:00.000Z', 'user', '', ''
             from json_each('[
               ["hourly", "{\"type\":\"every\",\"every\":\"1h\"}", null],
               ["once", "{\"type\":\"at\",\"at\":\"2026-12-01T10:00:00Z\"}", null],
               ["expired", "{\"type\":\"every\",\"every\":\"1h\"}", "2026-12-01T10:30:00Z"],
               ["unreadable", "{\"type\":\"cron\",\"cron\":\"0 10 * * *\"}", null, "PST"]
             ]')"#,
        )
        .execute(db.write())
        .await
        .expect("automations");

        for (id, starts, status) in [
            ("hourly", true, "active"),
            ("once", true, "done"),
            ("expired", false, "done"),
            ("unreadable", false, "paused"),
        ] {
            let mut row = load_row(&db, id).await.expect("row");
            let mut again = row.clone();
            let claim = claim_due(&db, &mut row, DUE).await.expect("claim");
            assert_eq!(matches!(claim, Claim::Started(_)), starts, "{id}");
            // As after a crash: a second pass over the same row starts nothing.
            let second = claim_due(&db, &mut again, DUE).await.expect("claim");
            assert!(matches!(second, Claim::NotDue), "{id}");
            let saved = load_row(&db, id).await.expect("row");
            assert_eq!(saved.status, status, "{id}");
            assert_eq!(saved.next_run_at, row.next_run_at, "{id}");
            assert_ne!(saved.next_run_at.as_deref(), Some(DUE), "{id}");
        }

        let unreadable = load_row(&db, "unreadable").await.expect("row");
        assert_eq!(unreadable.last_outcome.as_deref(), Some("failed"));
        assert!(
            unreadable
                .last_output
                .is_some_and(|why| why.contains("PST"))
        );

        fail_unfinished_runs(&db, None, "Patterm stopped.")
            .await
            .expect("fail runs");
        let runs: Vec<(String, String, String)> = sqlx::query_as(
            "select automation_id, status, output from automation_runs order by automation_id",
        )
        .fetch_all(db.read())
        .await
        .expect("runs");
        let failed = |id: &str| (id.to_owned(), "failed".into(), "Patterm stopped.".into());
        assert_eq!(runs, [failed("hourly"), failed("once")]);
    }

    #[tokio::test]
    async fn runs_end_when_their_agent_does() {
        let dir = tempdir().expect("tempdir");
        let db = Database::open(&dir.path().join("app.db"))
            .await
            .expect("db");
        db.migrate().await.expect("migrate");
        sqlx::raw_sql(
            "insert into projects (id, name, path, created_at, updated_at) values ('p', 'P', '/p', '', '');
             insert into processes (id, project_id, kind, name, status, exited_at, created_at, updated_at) values
               ('live', 'p', 'agent', 'A', 'running', null, '', ''),
               ('closed', 'p', 'agent', 'A', 'closed', '2026-12-01T10:05:00.000Z', '', '');
             insert into automations (id, name, trigger_json, timezone, action_type, action_json, target_json, created_by_type, created_at, updated_at)
               values ('a', 'A', '{}', 'UTC', 'prompt', '{}', '{}', 'user', '', '');
             insert into automation_runs (id, automation_id, scheduled_for, process_id, status, outcome, output, excerpt, created_at) values
               ('1 working', 'a', '', 'live', 'running', 'fired', 'Task', 'Task', ''),
               ('2 starting', 'a', '', null, 'running', null, null, null, ''),
               ('3 unreported', 'a', '', 'closed', 'running', 'fired', 'Task', 'Task', ''),
               ('4 reported', 'a', '', 'closed', 'reported', 'fired', 'Task', 'All good', ''),
               ('5 still open', 'a', '', 'live', 'reported', 'fired', 'Task', 'All good', '');",
        )
        .execute(db.write())
        .await
        .expect("seed");

        assert_eq!(finish_ended_runs(&db).await.expect("finish"), 2);
        assert_eq!(finish_ended_runs(&db).await.expect("finish"), 0);
        let runs: Vec<String> = sqlx::query_scalar(
            "select concat_ws(' | ', id, status, outcome, output, excerpt, finished_at)
             from automation_runs order by id",
        )
        .fetch_all(db.read())
        .await
        .expect("runs");
        assert_eq!(
            runs,
            [
                "1 working | running | fired | Task | Task",
                "2 starting | running",
                "3 unreported | failed | failed | The agent ended before it reported.\n\nTask | The agent ended before it reported. | 2026-12-01T10:05:00.000Z",
                "4 reported | reported | fired | Task | All good | 2026-12-01T10:05:00.000Z",
                "5 still open | reported | fired | Task | All good",
            ]
        );
    }

    #[tokio::test]
    async fn build_script_caller_enforces_live_bot_purview() {
        let dir = tempdir().expect("tempdir");
        let db = Database::open(&dir.path().join("app.db"))
            .await
            .expect("db");
        db.migrate().await.expect("migrate");

        sqlx::query(
            "insert into projects (id, name, path, created_at, updated_at, kind) values
             ('project_alpha', 'Alpha', '/tmp/alpha', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z', 'workspace'),
             ('project_bot_scoped', 'Scoped', '/tmp/scoped', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z', 'bot');
             insert into settings (key, value, updated_at) values (
               'bots.v1',
               '{\"bots\":[{\"id\":\"scoped\",\"name\":\"Scoped\",\"harness\":\"claude\",\"avatar\":{\"kind\":\"mark\",\"look\":{\"color\":\"graphite\",\"shape\":\"circle\",\"finish\":\"soft\",\"marking\":\"none\",\"eyes\":\"sparkle\",\"mouth\":\"smile\",\"cheeks\":false,\"hat\":\"none\",\"accent\":\"violet\",\"idle\":\"blink\"}},\"purview\":{\"kind\":\"none\"},\"enabled\":true}]}',
               '2026-12-01T00:00:00Z'
             ) on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at;",
        )
        .execute(db.write())
        .await
        .expect("seed");

        let row = AutomationRow {
            id: "auto_1".to_owned(),
            project_id: Some("project_alpha".to_owned()),
            project_name: Some("Alpha".to_owned()),
            name: "Bot check".to_owned(),
            status: "active".to_owned(),
            trigger_json: "{}".to_owned(),
            timezone: "UTC".to_owned(),
            expires_at: None,
            action_type: "code".to_owned(),
            action_json: "{}".to_owned(),
            target_json: "{}".to_owned(),
            script_hash: None,
            approved_capabilities: "[]".to_owned(),
            state_json: None,
            run_count: 0,
            consecutive_failures: 0,
            next_run_at: None,
            last_run_at: None,
            last_outcome: None,
            last_output: None,
            created_by_type: "bot".to_owned(),
            created_by_id: Some("scoped".to_owned()),
            created_by_process_id: None,
            created_by_remote_name: None,
            created_by_remote_process_id: None,
            created_at: "2026-12-01T00:00:00Z".to_owned(),
            updated_at: "2026-12-01T00:00:00Z".to_owned(),
        };

        let caller = build_script_caller(&db, &row).await;
        assert_eq!(caller.project_id, "project_bot_scoped");
        assert!(caller.is_bot());

        let actor_err = crate::context::ContextActor::of(&db, &caller, Some("project_alpha"))
            .await
            .expect_err("revoked purview must refuse project_alpha");
        assert!(
            actor_err
                .to_string()
                .contains("outside this bot's projects")
        );

        let default_actor = crate::context::ContextActor::of(&db, &caller, None)
            .await
            .expect("omitting project_id stays confined to bot's own project");
        assert_eq!(default_actor.project_id, "project_bot_scoped");

        let access_err = verify_bot_creator_access(&db, &row)
            .await
            .expect("access check")
            .expect("expected refusal after purview revocation");
        assert!(access_err.contains("no longer has access"));
    }
}
