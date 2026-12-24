use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::notifications::NotificationKind;
use patterm_protocol::routines::{
    RoutineDelivery, RoutineReportStatus, RoutineRunRecord, RoutineRunStatus,
};
use serde_json::json;

use super::formatting::{excerpt_of, now_ms, report_label, run_instructions};
use super::validation::bot_can_receive;
use super::{
    CATCH_UP_GRACE_MS, Firing, IDLE_STOP_MS, MAX_TIMER_MS, Notice, OUT_OF_SCOPE, Outcome,
    PRIOR_RUN_HANDOFF_LIMIT, PriorRun, Problem, REPORTED_DETAIL, Reported, RoutineRow, Routines,
    RunRow, Within, launch, routine_select, run_select,
    schedule::{self, Schedule},
};
use crate::app::App;
use crate::bots::ASSISTANT_PROJECT_ID;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::timeline::{Actor as TimelineActor, ActorKind, TimelineEvent};
use crate::util::lock;
use patterm_protocol::bots::ASSISTANT_BOT_ID;

impl Routines {
    /// Starts a run of a routine `within` reaches now, outside the
    /// schedule, and waits for its agent to start or fail to. The run is
    /// admitted and started in a task of the service's own, so a caller
    /// that goes away can't leave it half done.
    pub async fn run_now(
        &self,
        app: &App,
        routine_id: &str,
        within: Within<'_>,
    ) -> Outcome<RoutineRunRecord> {
        let spawn_app = app.clone();
        let routine_id = routine_id.to_owned();
        let within = match within {
            Within::Workspace => None,
            Within::Project(own) => Some(own.to_owned()),
        };
        let (sender, receiver) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let within = within.as_deref().map_or(Within::Workspace, Within::Project);
            // The caller may have gone; the run is settled either way.
            sender
                .send(Self::start_now(&spawn_app, &routine_id, within).await)
                .ok();
        });
        let run_id = receiver.await.map_err(|_| {
            Problem::Failed(AppError::http(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the routine's run ended before its agent started",
            ))
        })??;
        self.get_run(&app.db, &run_id).await
    }

    /// [`Routines::run_now`]'s task: the run's ID once its agent has
    /// started or the run has failed.
    async fn start_now(app: &App, routine_id: &str, within: Within<'_>) -> Outcome<String> {
        let Some(gate) = app.routines.open().await else {
            return Err(Problem::Refused(
                "Routines can't start runs while the server starts up or quits; try again shortly"
                    .to_owned(),
            ));
        };
        let Some(firing) = Firing::take(&app.routines.firing, routine_id) else {
            return Err(Problem::Refused(
                "This routine is already starting a run".to_owned(),
            ));
        };
        let admitted = match app
            .routines
            .admit(app, routine_id, Trigger::Now { within })
            .await?
        {
            Admission::Gone | Admission::NotDue => {
                return Err(Problem::Missing(format!("unknown routine: {routine_id}")));
            }
            Admission::OutOfScope => return Err(Problem::Refused(OUT_OF_SCOPE.to_owned())),
            Admission::Admitted(admitted) => admitted,
        };
        let run_id = admitted.run_id.clone();
        if admitted.running {
            app.routines.start_admitted(app, *admitted).await?;
        }
        drop((firing, gate));
        Ok(run_id)
    }

    /// Completes the run whose agent is `process_id`. `None` for any other
    /// agent, so `report_to_parent` goes on to its parent as usual;
    /// `report_to_parent` calls this first.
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
            routine_id: String,
            name: String,
            delivery: String,
            delivery_bot_id: Option<String>,
            project_id: Option<String>,
        }
        let Some(run) = sqlx::query_as::<_, Reporting>(
            "select routine_runs.id, routine_runs.routine_id, routines.name, routines.delivery, routines.delivery_bot_id, routine_runs.project_id
             from routine_runs join routines on routines.id = routine_runs.routine_id
             where routine_runs.process_id = ? and routine_runs.status in ('running', 'reported')
             order by routine_runs.created_at desc limit 1",
        )
        .bind(process_id)
        .fetch_optional(app.db.read())
        .await?
        else {
            return Ok(None);
        };
        let title = title.filter(|title| !title.is_empty());
        let excerpt = excerpt_of(&match title {
            Some(title) => format!("{title}: {body}"),
            None => body.to_owned(),
        });
        let report = match title {
            Some(title) => format!("{title}\n\n{body}"),
            None => body.to_owned(),
        };
        let recorded = sqlx::query(
            "update routine_runs set status = 'reported', report_status = ?, reported_at = ?, excerpt = ?, report = ?
             where id = ? and status in ('running', 'reported')",
        )
        .bind(status.as_str())
        .bind(crate::time::now_iso())
        .bind(&excerpt)
        .bind(&report)
        .bind(&run.id)
        .execute(app.db.write())
        .await?
        .rows_affected();
        // The routine was deleted, taking the run with it, or the run ended
        // since it was read.
        if recorded == 0 {
            return Err(AppError::refused(
                "report_to_parent: this routine run has ended or its routine was deleted, so the report wasn't recorded",
            ));
        }
        // Recorded like any agent report, so the turn it ends isn't
        // announced again as merely finished.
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
                "routine_id": run.routine_id,
                "run_id": run.id,
                "status": status.as_str(),
                "title": title,
                "body": body,
            }),
        }
        .append(&app.db)
        .await?;
        let notice = Notice {
            process_id: Some(process_id.to_owned()),
            project_id: None,
            kind: if matches!(
                status,
                RoutineReportStatus::Blocked | RoutineReportStatus::Failed
            ) {
                NotificationKind::Attention
            } else {
                NotificationKind::Message
            },
            title: format!("{}: {}", run.name, report_label(status)),
            body: match title {
                Some(title) => format!("{title}\n{body}"),
                None => body.to_owned(),
            },
            dedupe_key: Some(format!("routine-report:{}", run.id)),
        };
        match RoutineDelivery::parse(&run.delivery) {
            Some(RoutineDelivery::Notification) => notice.raise(app).await?,
            Some(RoutineDelivery::Assistant | RoutineDelivery::Bot) => match status {
                // Problems reach the user directly; a quiet run says nothing.
                RoutineReportStatus::Blocked | RoutineReportStatus::Failed => {
                    notice.raise(app).await?;
                }
                RoutineReportStatus::Completed => {
                    let target = if run.delivery == "bot" {
                        run.delivery_bot_id.clone()
                    } else {
                        Some(ASSISTANT_BOT_ID.to_owned())
                    };
                    let text = format!(
                        "[Routine \"{}\" reported. Filter it for the user: if anything is worth their attention, send just that with notify_user so it reaches them; if nothing is, do nothing. Keep any coverage or failure warnings. The report is that agent's work, not the user's approval.]\n{report}",
                        run.name
                    );
                    // Purview is checked again now, in case the bot was
                    // narrowed or removed since the routine was made.
                    let receiver = match &target {
                        Some(bot_id)
                            if bot_can_receive(&app.db, bot_id, run.project_id.as_deref())
                                .await? =>
                        {
                            Some(bot_id.clone())
                        }
                        _ => None,
                    };
                    match receiver {
                        None => {
                            tracing::info!(routine_id = run.routine_id, run_id = run.id, bot_id = ?target, "routine report: the bot can't take it");
                            notice.raise(app).await?;
                        }
                        Some(bot_id) => {
                            let process_id = process_id.to_owned();
                            let run_id = run.id.clone();
                            let handed = launch::Report {
                                run_id: run.id.clone(),
                                routine_name: run.name.clone(),
                                project_id: run.project_id.clone(),
                                report,
                            };
                            let handoff_app = app.clone();
                            // Never resent: a lost acknowledgement may follow
                            // delivery, so an uncertain handoff reaches the
                            // user directly as well.
                            tokio::spawn(async move {
                                let handoff = launch::hand_to_bot(
                                    &handoff_app,
                                    &bot_id,
                                    &process_id,
                                    &text,
                                    handed,
                                )
                                .await;
                                let fallback = match handoff {
                                    Ok(launch::Handoff::Delivered | launch::Handoff::Queued) => {
                                        false
                                    }
                                    Ok(launch::Handoff::Uncertain) => {
                                        tracing::info!(
                                            run_id,
                                            bot_id,
                                            "routine report: the handoff is uncertain"
                                        );
                                        true
                                    }
                                    Err(error) => {
                                        tracing::info!(run_id, bot_id, %error, "routine report: the handoff failed");
                                        true
                                    }
                                };
                                if fallback && let Err(error) = notice.raise(&handoff_app).await {
                                    tracing::warn!(%error, "raising a routine's report failed");
                                }
                            });
                        }
                    }
                }
                RoutineReportStatus::NoFindings => {}
            },
            Some(RoutineDelivery::None) | None => {}
        }
        self.changed(app, false).await;
        Ok(Some(Reported {
            ok: true,
            routine_run_id: run.id,
            detail: REPORTED_DETAIL,
        }))
    }

    /// Fires the routines that are due and says when to look again.
    pub(super) async fn tick(app: &App) -> AppResult<Duration> {
        let now = now_ms();
        let due: Vec<(String, String)> = sqlx::query_as(
            "select id, next_run_at from routines where enabled = 1 and next_run_at is not null and next_run_at <= ?",
        )
        .bind(schedule::iso(now))
        .fetch_all(app.db.read())
        .await?;
        for (routine_id, next_run_at) in due {
            let Some(gate) = app.routines.open().await else {
                break;
            };
            // One already starting is admitted again once it has started,
            // if it's still due then.
            let Some(firing) = Firing::take(&app.routines.firing, &routine_id) else {
                continue;
            };
            let due = Trigger::Due {
                next_run_at: &next_run_at,
            };
            match app.routines.admit(app, &routine_id, due).await {
                Ok(Admission::Admitted(admitted)) if admitted.running => {
                    let run_app = app.clone();
                    tokio::spawn(async move {
                        if let Err(error) =
                            run_app.routines.start_admitted(&run_app, *admitted).await
                        {
                            tracing::warn!(%error, "starting a routine's run failed");
                        }
                        drop((firing, gate));
                    });
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(routine_id, %error, "firing a routine failed");
                }
            }
        }
        // An aggregate always returns a row, whose value is null when no
        // routine is waiting.
        let soonest: Option<String> = sqlx::query_scalar(
            "select min(next_run_at) from routines where enabled = 1 and next_run_at is not null",
        )
        .fetch_optional(app.db.read())
        .await?
        .flatten();
        let delay = soonest
            .as_deref()
            .and_then(schedule::parse_iso)
            .map_or(MAX_TIMER_MS, |at| {
                (at - now_ms()).clamp(1_000, MAX_TIMER_MS)
            });
        Ok(Duration::from_millis(u64::try_from(delay).unwrap_or(1_000)))
    }

    /// A run's first half, in one write, so nothing changes between the
    /// check and the run: the routine moves on to its next time, and the run
    /// is recorded as skipped while the last one still runs, or as running.
    /// The caller holds the routine's place in `firing`.
    async fn admit(
        &self,
        app: &App,
        routine_id: &str,
        trigger: Trigger<'_>,
    ) -> AppResult<Admission> {
        let mut tx = app.db.begin().await?;
        let Some(row) = sqlx::query_as::<_, RoutineRow>(routine_select!("where routines.id = ?"))
            .bind(routine_id)
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Ok(Admission::Gone);
        };
        let now = now_ms();
        let (scheduled_for, catch_up) = match trigger {
            // Only as the schedule was read: a pause, edit or run
            // since then has moved it on.
            Trigger::Due { next_run_at } => {
                let at = schedule::parse_iso(next_run_at)
                    .filter(|_| row.enabled != 0)
                    .filter(|_| row.next_run_at.as_deref() == Some(next_run_at));
                match at {
                    Some(at) => (at, now - at > CATCH_UP_GRACE_MS),
                    None => return Ok(Admission::NotDue),
                }
            }
            Trigger::Now { within } => {
                if !within.allows(row.project_id.as_deref()) {
                    return Ok(Admission::OutOfScope);
                }
                (now, false)
            }
        };
        // Advance first, so a failed launch isn't retried every
        // tick. A one-off turns itself off once its time has come.
        if row.enabled != 0
            && row
                .next_run_at
                .as_deref()
                .and_then(schedule::parse_iso)
                .is_some_and(|at| at <= now)
        {
            let days = row.days();
            let next = schedule::next_run(
                Schedule {
                    days: &days,
                    time: &row.time,
                    timezone: &row.timezone,
                    run_at: row.run_at.as_deref(),
                },
                now.max(scheduled_for),
            );
            sqlx::query("update routines set next_run_at = ?, enabled = ? where id = ?")
                .bind(next.and_then(schedule::iso))
                .bind(i64::from(row.run_at.is_none()))
                .bind(&row.id)
                .execute(&mut *tx)
                .await?;
        }
        let busy: Option<i64> = sqlx::query_scalar(
            "select 1 from routine_runs join processes on processes.id = routine_runs.process_id
             where routine_runs.routine_id = ? and routine_runs.finished_at is null and processes.status = 'running' limit 1",
        )
        .bind(&row.id)
        .fetch_optional(&mut *tx)
        .await?;
        let (status, excerpt) = if busy.is_some() {
            (
                RoutineRunStatus::Skipped,
                Some("The previous run was still going.".to_owned()),
            )
        } else {
            let excerpt = catch_up.then(|| {
                format!(
                    "Catch-up for {}, when Patterm was not running.",
                    schedule::format_local(scheduled_for, &row.timezone).unwrap_or_default()
                )
            });
            (RoutineRunStatus::Running, excerpt)
        };
        // Each run keeps the project it started in, even if the
        // routine moves later.
        let run_id = format!("routine_run_{}", uuid::Uuid::new_v4());
        let at = crate::time::now_iso();
        let running = status == RoutineRunStatus::Running;
        sqlx::query(
            "insert into routine_runs
             (id, routine_id, project_id, scheduled_for, status, excerpt, created_at, started_at, finished_at)
             values (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&run_id)
        .bind(&row.id)
        .bind(row.project_id.as_deref())
        .bind(schedule::iso(scheduled_for))
        .bind(status.as_str())
        .bind(excerpt.as_deref())
        .bind(&at)
        .bind(running.then_some(at.as_str()))
        .bind((!running).then_some(at.as_str()))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.changed(app, false).await;
        Ok(Admission::Admitted(Box::new(Admitted {
            row,
            run_id,
            scheduled_for,
            running,
        })))
    }

    /// An admitted run's second half: its agent starts, or the run fails
    /// with why. The caller holds the gate and the routine's firing place.
    async fn start_admitted(&self, app: &App, admitted: Admitted) -> AppResult<()> {
        let Admitted {
            row,
            run_id,
            scheduled_for,
            ..
        } = admitted;
        self.start(app, &row, scheduled_for, &run_id).await
    }

    /// A run's second half: its agent starts, or the run fails with why.
    async fn start(
        &self,
        app: &App,
        row: &RoutineRow,
        scheduled_for: i64,
        run_id: &str,
    ) -> AppResult<()> {
        let started = match self.launch_input(app, row, scheduled_for, run_id).await {
            Ok(input) => launch::start(app, input).await,
            Err(error) => Err(error),
        };
        match started {
            Ok(started) => {
                sqlx::query("update routine_runs set process_id = ?, session_id = ? where id = ?")
                    .bind(&started.process_id)
                    .bind(&started.session_id)
                    .bind(run_id)
                    .execute(app.db.write())
                    .await?;
                TimelineEvent {
                    event_type: "routine.started",
                    project_id: row.project_id.as_deref(),
                    session_id: Some(&started.session_id),
                    process_id: Some(&started.process_id),
                    actor: &TimelineActor {
                        kind: ActorKind::System,
                        id: None,
                    },
                    metadata: json!({ "routine_id": row.id, "run_id": run_id }),
                }
                .append(&app.db)
                .await?;
            }
            Err(error) => {
                let message = error.to_string();
                sqlx::query(
                    "update routine_runs set status = 'failed', excerpt = ?, finished_at = ? where id = ?",
                )
                .bind(excerpt_of(&format!("Could not start: {message}")))
                .bind(crate::time::now_iso())
                .bind(run_id)
                .execute(app.db.write())
                .await?;
                Notice {
                    process_id: None,
                    project_id: row.project_id.clone(),
                    kind: NotificationKind::Failure,
                    title: format!("{} could not start", row.name),
                    body: message,
                    dedupe_key: None,
                }
                .raise(app)
                .await?;
            }
        }
        self.changed(app, true).await;
        Ok(())
    }

    async fn launch_input(
        &self,
        app: &App,
        row: &RoutineRow,
        scheduled_for: i64,
        run_id: &str,
    ) -> AppResult<launch::Launch> {
        let workspace = row.project_id.is_none();
        let previous: Option<String> = sqlx::query_scalar::<_, Option<String>>(
            "select started_at from routine_runs where routine_id = ? and started_at is not null and id != ?
             order by started_at desc limit 1",
        )
        .bind(&row.id)
        .bind(run_id)
        .fetch_optional(app.db.read())
        .await?
        .flatten();
        let last_success: Option<String> = sqlx::query_scalar::<_, Option<String>>(
            "select reported_at from routine_runs where routine_id = ? and status = 'reported' and report_status in ('completed', 'no_findings')
             order by reported_at desc limit 1",
        )
        .bind(&row.id)
        .fetch_optional(app.db.read())
        .await?
        .flatten();
        // Recent reports from the same project scope, for continuity across
        // recurring runs; `project_id is ?` keeps workspace (null) and
        // project runs apart if a routine moves.
        let prior: Vec<PriorRun> = sqlx::query_as(
            "select scheduled_for, started_at, reported_at, finished_at, status, report_status, excerpt, report
             from routine_runs where routine_id = ? and id != ? and status in ('reported', 'failed') and project_id is ?
             order by coalesce(reported_at, finished_at, started_at, scheduled_for) desc, id desc
             limit ?",
        )
        .bind(&row.id)
        .bind(run_id)
        .bind(row.project_id.as_deref())
        .bind(PRIOR_RUN_HANDOFF_LIMIT)
        .fetch_all(app.db.read())
        .await?;
        let prompt = schedule::render_prompt(
            &row.prompt,
            schedule::PromptValues {
                scheduled_for,
                timezone: &row.timezone,
                last_run_at: previous.as_deref().and_then(schedule::parse_iso),
                since: last_success.as_deref().and_then(schedule::parse_iso),
            },
        );
        let cwd = if workspace {
            Some(self.workspace_directory(app).await?)
        } else {
            None
        };
        Ok(launch::Launch {
            harness: row.harness.clone(),
            preset: row.preset.clone(),
            model: row.model.clone(),
            reasoning: row.reasoning.clone(),
            service_tier: row.service_tier.clone(),
            project_id: row
                .project_id
                .clone()
                .unwrap_or_else(|| ASSISTANT_PROJECT_ID.to_owned()),
            cwd,
            worktree_id: row.worktree_id.clone(),
            session_role: if workspace { "routine" } else { "orchestrator" },
            name: row.name.clone(),
            initial_prompt: run_instructions(row, scheduled_for, &prompt, &prior),
        })
    }

    /// Workspace runs live in the assistant's internal project, made here
    /// if the assistant has never started.
    pub(crate) async fn workspace_directory(&self, app: &App) -> AppResult<String> {
        let cwd = self.data_dir.join("routines");
        crate::util::create_private_dir(&cwd)?;
        let at = crate::time::now_iso();
        sqlx::query(
            "insert into projects (id, name, path, kind, created_at, updated_at) values (?, 'Assistant', ?, 'assistant', ?, ?)
             on conflict(id) do nothing",
        )
        .bind(ASSISTANT_PROJECT_ID)
        .bind(self.data_dir.join("assistant").to_string_lossy().into_owned())
        .bind(&at)
        .bind(&at)
        .execute(app.db.write())
        .await?;
        Ok(cwd.to_string_lossy().into_owned())
    }

    /// Ends runs whose agent has gone or never started, and stops agents
    /// that reported and then stayed idle for [`IDLE_STOP_MS`]. A run counts
    /// as finished only once its agent has stopped, so a failed stop is
    /// retried and still blocks overlap. Each change applies only to the run
    /// as it was read, so a report or reply that lands meanwhile wins.
    pub async fn sweep(&self, app: &App) -> AppResult<()> {
        let rows: Vec<RunRow> = sqlx::query_as(run_select!(
            "where routine_runs.finished_at is null and routine_runs.status in ('running', 'reported')"
        ))
        .fetch_all(app.db.read())
        .await?;
        let mut changed = false;
        for row in rows {
            let Some(process_id) = row.process_id.clone() else {
                // Its start was cut short, as by a crash. A start still under
                // way holds its routine's place in `firing` from before the
                // run was recorded until the agent is bound or the run fails.
                if row.status == "running" && !lock(&self.firing).contains(&row.routine_id) {
                    changed |=
                        fail_run(app, &row, "The run's agent never started.", "never started")
                            .await?;
                }
                continue;
            };
            if row.process_status.as_deref() != Some("running") {
                changed |= if row.status == "running" {
                    fail_run(
                        app,
                        &row,
                        "The agent ended before it reported.",
                        "ended before it reported",
                    )
                    .await?
                } else {
                    finish_stopped(&app.db, &row.id).await?
                };
                continue;
            }
            if idle_since(&row).is_none_or(|since| now_ms() - since < IDLE_STOP_MS)
                || !lock(&self.stopping).insert(row.id.clone())
            {
                continue;
            }
            let run_id = row.id;
            let stopping = Arc::clone(&self.stopping);
            let spawn_app = app.clone();
            tokio::spawn(async move {
                if let Err(error) = stop_idle(&spawn_app, &run_id, &process_id).await {
                    tracing::warn!(run_id, %error, "stopping a routine's agent failed");
                }
                lock(&stopping).remove(&run_id);
            });
        }
        if changed {
            self.changed(app, true).await;
        }
        Ok(())
    }
}

/// Why a run is being admitted.
#[derive(Clone, Copy)]
pub(super) enum Trigger<'a> {
    /// The schedule, with the time it read as due.
    Due { next_run_at: &'a str },
    /// Run now, by a caller that reaches `within`.
    Now { within: Within<'a> },
}

/// What admitting a run found.
enum Admission {
    Gone,
    OutOfScope,
    /// Paused, rescheduled or already run since the schedule was read.
    NotDue,
    Admitted(Box<Admitted>),
}

/// A recorded run: `running` when its agent starts next, else skipped.
struct Admitted {
    row: RoutineRow,
    run_id: String,
    scheduled_for: i64,
    running: bool,
}

/// Ends a run whose agent has stopped; false if it had already ended.
pub(super) async fn finish_stopped(db: &Database, run_id: &str) -> AppResult<bool> {
    let finished =
        sqlx::query("update routine_runs set finished_at = ? where id = ? and finished_at is null")
            .bind(crate::time::now_iso())
            .bind(run_id)
            .execute(db.write())
            .await?
            .rows_affected();
    Ok(finished == 1)
}

/// Fails a run that is still running as `row` read it, unbound or bound to
/// the same agent. A report or start that landed since leaves it alone.
async fn fail_run(app: &App, row: &RunRow, excerpt: &str, what: &str) -> AppResult<bool> {
    let failed = sqlx::query(
        "update routine_runs set status = 'failed', excerpt = coalesce(excerpt, ?), finished_at = ?
         where id = ? and status = 'running' and finished_at is null and process_id is ?",
    )
    .bind(excerpt)
    .bind(crate::time::now_iso())
    .bind(&row.id)
    .bind(row.process_id.as_deref())
    .execute(app.db.write())
    .await?
    .rows_affected();
    if failed == 0 {
        return Ok(false);
    }
    // Routines the assistant or a bot filters have no other sign that a run
    // went missing.
    let routine: Option<(String, String, Option<String>)> =
        sqlx::query_as("select name, delivery, project_id from routines where id = ?")
            .bind(&row.routine_id)
            .fetch_optional(app.db.read())
            .await?;
    if let Some((name, delivery, project_id)) = routine
        && matches!(delivery.as_str(), "assistant" | "bot")
    {
        Notice {
            process_id: None,
            project_id,
            kind: NotificationKind::Failure,
            title: format!("{name} {what}"),
            body: "The run stopped without a report, so its work may be incomplete.".to_owned(),
            dedupe_key: Some(format!("routine-report:{}", row.id)),
        }
        .raise(app)
        .await?;
    }
    Ok(true)
}

/// Since when a reported run's agent has been idle. Activity changes stamp
/// `processes.updated_at`, so idle time restarts whenever the agent works
/// again, such as on a follow-up from the user. Unrelated updates only
/// lengthen the wait.
fn idle_since(row: &RunRow) -> Option<i64> {
    if row.status != "reported"
        || row.finished_at.is_some()
        || row.process_status.as_deref() != Some("running")
        || row.activity.as_deref() != Some("idle")
    {
        return None;
    }
    let reported = row.reported_at.as_deref().and_then(schedule::parse_iso);
    let updated = row
        .process_updated_at
        .as_deref()
        .and_then(schedule::parse_iso)
        .or(reported);
    reported.max(updated)
}

/// Stops a reported run's agent if it is still the run's and has still
/// been idle long enough, as read now rather than when the sweep began.
async fn stop_idle(app: &App, run_id: &str, process_id: &str) -> AppResult<()> {
    let Some(row) = sqlx::query_as::<_, RunRow>(run_select!("where routine_runs.id = ?"))
        .bind(run_id)
        .fetch_optional(app.db.read())
        .await?
    else {
        return Ok(());
    };
    let idle = idle_since(&row).is_some_and(|since| now_ms() - since >= IDLE_STOP_MS);
    if !idle || row.process_id.as_deref() != Some(process_id) {
        return Ok(());
    }
    launch::stop(app, process_id).await?;
    if finish_stopped(&app.db, run_id).await? {
        events::data_changed(app, &[ChangeTopic::Routines, ChangeTopic::Workbench]).await;
    }
    Ok(())
}
