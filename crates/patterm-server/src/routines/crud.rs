use patterm_protocol::routines::{
    RoutineChanges, RoutineCreator, RoutineCreatorType, RoutineDelivery, RoutineHarness,
    RoutineRecord, RoutineReportStatus, RoutineRunRecord, RoutineRunStatus,
};
use serde_json::json;

use super::formatting::{days_json, now_ms, once_time};
use super::validation::{
    Fields, once_full, once_has_room, validate_delivery, validate_launch, validate_once,
    validate_project, validate_worktree,
};
use super::{
    Actor, Deleted, LaunchSettings, OUT_OF_SCOPE, Outcome, Problem, RoutineRow, Routines, RunRow,
    UPDATE_ATTEMPTS, Within, Written, routine_select, run_select,
    schedule::{self, Schedule},
};
use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::timeline::{Actor as TimelineActor, ActorKind, TimelineEvent};

impl Routines {
    pub async fn list(
        &self,
        db: &Database,
        project_id: Option<&str>,
    ) -> Outcome<Vec<RoutineRecord>> {
        let rows: Vec<RoutineRow> = match project_id {
            Some(project_id) => {
                sqlx::query_as(routine_select!(
                    "where routines.project_id = ? order by routines.created_at asc"
                ))
                .bind(project_id)
                .fetch_all(db.read())
                .await?
            }
            None => {
                sqlx::query_as(routine_select!("order by routines.created_at asc"))
                    .fetch_all(db.read())
                    .await?
            }
        };
        let mut records = Vec::with_capacity(rows.len());
        for row in rows {
            records.push(record(db, row).await?);
        }
        Ok(records)
    }

    pub async fn get(&self, db: &Database, routine_id: &str) -> Outcome<RoutineRecord> {
        Ok(record(db, row(db, routine_id).await?).await?)
    }

    pub async fn create(
        &self,
        app: &App,
        changes: RoutineChanges,
        actor: &Actor,
    ) -> Outcome<RoutineRecord> {
        let input = Fields::read(changes)?;
        let name = input
            .name
            .ok_or_else(|| Problem::invalid("name", "is required"))?;
        let enabled = input.enabled.unwrap_or(true);
        let project_id = input.project_id.flatten();
        let days = input.days.unwrap_or_else(|| vec![1, 2, 3, 4, 5]);
        let harness = input.harness.unwrap_or(RoutineHarness::Claude);
        let delivery = input.delivery.unwrap_or(RoutineDelivery::Notification);
        let run_at = input.run_at.flatten();
        let worktree_id = input.worktree_id.flatten();
        let launch = validate_launch(
            &app.db,
            harness.as_str(),
            LaunchSettings {
                preset: input.preset.flatten(),
                model: input.model.flatten(),
                reasoning: input.reasoning.flatten(),
                service_tier: input.service_tier.flatten(),
            },
        )
        .await?;
        validate_project(&app.db, project_id.as_deref()).await?;
        validate_worktree(&app.db, worktree_id.as_deref(), project_id.as_deref()).await?;
        let delivery_bot_id = validate_delivery(
            &app.db,
            delivery,
            input.delivery_bot_id.flatten(),
            project_id.as_deref(),
        )
        .await?;
        if let Some(run_at) = &run_at {
            validate_once(run_at)?;
        }
        // A pending one-off counts toward its project's limit; a paused one
        // doesn't.
        let counts_once = run_at.is_some() && enabled;
        let id = format!("routine_{}", uuid::Uuid::new_v4());
        let at = crate::time::now_iso();
        let timezone = input.timezone.unwrap_or_else(schedule::default_zone);
        // A one-off's time is its run_at in the routine's zone, for display.
        let time = match &run_at {
            Some(run_at) => once_time(run_at, &timezone),
            None => input.time.unwrap_or_else(|| "09:00".to_owned()),
        };
        let next = enabled
            .then(|| {
                schedule::next_run(
                    Schedule {
                        days: &days,
                        time: &time,
                        timezone: &timezone,
                        run_at: run_at.as_deref(),
                    },
                    now_ms(),
                )
            })
            .flatten();
        let (created_by_type, created_by_id, remote_name, remote_process_id) = match actor {
            Actor::User => ("user", None, None, None),
            Actor::Agent { session_id } => ("agent", Some(session_id.as_str()), None, None),
            Actor::Remote {
                id,
                name,
                process_id,
            } => (
                "agent",
                Some(id.as_str()),
                Some(name.as_str()),
                process_id.as_deref(),
            ),
        };
        let prompt = input.prompt.unwrap_or_default();
        let mut tx = app.db.begin().await?;
        if counts_once && !once_has_room(&mut tx, project_id.as_deref(), None).await? {
            return Err(once_full());
        }
        sqlx::query(
            "insert into routines
             (id, project_id, name, enabled, days, time, timezone, prompt, harness, preset, model, reasoning, service_tier, delivery, delivery_bot_id,
              created_by_type, created_by_id, created_by_remote_name, created_by_remote_process_id, next_run_at, run_at, worktree_id, created_at, updated_at)
             values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(project_id.as_deref())
        .bind(&name)
        .bind(i64::from(enabled))
        .bind(days_json(&days))
        .bind(&time)
        .bind(&timezone)
        .bind(&prompt)
        .bind(harness.as_str())
        .bind(launch.preset.as_deref())
        .bind(launch.model.as_deref())
        .bind(launch.reasoning.as_deref())
        .bind(launch.service_tier.as_deref())
        .bind(delivery.as_str())
        .bind(delivery_bot_id.as_deref())
        .bind(created_by_type)
        .bind(created_by_id)
        .bind(remote_name)
        .bind(remote_process_id)
        .bind(next.and_then(schedule::iso))
        .bind(run_at.as_deref())
        .bind(worktree_id.as_deref())
        .bind(&at)
        .bind(&at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let timeline_actor = TimelineActor {
            kind: if matches!(actor, Actor::User) {
                ActorKind::User
            } else {
                ActorKind::Agent
            },
            id: created_by_id.map(str::to_owned),
        };
        TimelineEvent {
            event_type: "routine.created",
            project_id: project_id.as_deref(),
            session_id: None,
            process_id: None,
            actor: &timeline_actor,
            metadata: json!({ "routine_id": id, "name": name }),
        }
        .append(&app.db)
        .await?;
        self.changed(app, false).await;
        self.get(&app.db, &id).await
    }

    /// Applies `changes` to a routine `within` reaches. The write lands
    /// only on the routine as read, so a change the scheduler or another
    /// edit made meanwhile, or a move out of reach, isn't overwritten: the
    /// edit is applied again to what's there now.
    pub async fn update(
        &self,
        app: &App,
        routine_id: &str,
        changes: RoutineChanges,
        within: Within<'_>,
    ) -> Outcome<RoutineRecord> {
        let input = Fields::read(changes)?;
        for _ in 0..UPDATE_ATTEMPTS {
            if let Some(written) = self
                .update_once(&app.db, routine_id, &input, within)
                .await?
            {
                self.changed(app, false).await;
                return Ok(record(&app.db, written).await?);
            }
        }
        Err(Problem::Refused(
            "The routine kept changing while it was saved; try again".to_owned(),
        ))
    }

    /// One attempt at [`Routines::update`]: the routine as written,
    /// or `None` when it changed after it was read.
    async fn update_once(
        &self,
        db: &Database,
        routine_id: &str,
        input: &Fields,
        within: Within<'_>,
    ) -> Outcome<Option<RoutineRow>> {
        let current = row(db, routine_id).await?;
        if !within.allows(current.project_id.as_deref()) {
            return Err(Problem::Refused(OUT_OF_SCOPE.to_owned()));
        }
        let current_delivery =
            RoutineDelivery::parse(&current.delivery).unwrap_or(RoutineDelivery::Notification);
        let delivery = input.delivery.unwrap_or(current_delivery);
        let delivery_bot_id = match &input.delivery_bot_id {
            Some(bot_id) => bot_id.clone(),
            None if delivery != RoutineDelivery::Bot => None,
            None => current.delivery_bot_id.clone(),
        };
        let enabled = input.enabled.unwrap_or(current.enabled != 0);
        let project_id = input
            .project_id
            .clone()
            .unwrap_or_else(|| current.project_id.clone());
        let days = input.days.clone().unwrap_or_else(|| current.days());
        let timezone = input
            .timezone
            .clone()
            .unwrap_or_else(|| current.timezone.clone());
        let harness = input.harness.map_or_else(
            || current.harness.clone(),
            |harness| harness.as_str().to_owned(),
        );
        let run_at = input
            .run_at
            .clone()
            .unwrap_or_else(|| current.run_at.clone());
        let worktree_id = input
            .worktree_id
            .clone()
            .unwrap_or_else(|| current.worktree_id.clone());
        let mut time = input.time.clone().unwrap_or_else(|| current.time.clone());
        if let Some(run_at) = &run_at {
            time = once_time(run_at, &timezone);
        }
        // A new harness drops launch settings that belong to the old one.
        let harness_changed = input
            .harness
            .is_some_and(|new| new.as_str() != current.harness);
        let pick = |given: &Option<Option<String>>, kept: &Option<String>| match given {
            Some(value) => value.clone(),
            None if harness_changed => None,
            None => kept.clone(),
        };
        let launch = validate_launch(
            db,
            &harness,
            LaunchSettings {
                preset: pick(&input.preset, &current.preset),
                model: pick(&input.model, &current.model),
                reasoning: pick(&input.reasoning, &current.reasoning),
                service_tier: pick(&input.service_tier, &current.service_tier),
            },
        )
        .await?;
        validate_project(db, project_id.as_deref()).await?;
        validate_worktree(db, worktree_id.as_deref(), project_id.as_deref()).await?;
        let delivery_touched = input.delivery.is_some()
            || input.delivery_bot_id.is_some()
            || input.project_id.is_some();
        let delivery_bot_id = if delivery_touched {
            validate_delivery(db, delivery, delivery_bot_id, project_id.as_deref()).await?
        } else {
            delivery_bot_id
        };
        // Edits that leave the schedule alone keep the pending run, even one
        // that is already due.
        let schedule_changed = input.days.is_some()
            || input.time.is_some()
            || input.timezone.is_some()
            || input.run_at.is_some()
            || enabled != (current.enabled != 0);
        // A one-off that is rescheduled, turned back on, or moved needs a
        // future time, and counts toward that project's pending one-offs.
        let readmits_once =
            run_at.is_some() && (schedule_changed || project_id != current.project_id);
        if let Some(run_at) = run_at.as_deref().filter(|_| readmits_once) {
            validate_once(run_at)?;
        }
        let counts_once = readmits_once && enabled;
        let next = if !enabled {
            None
        } else if schedule_changed || current.next_run_at.is_none() {
            schedule::next_run(
                Schedule {
                    days: &days,
                    time: &time,
                    timezone: &timezone,
                    run_at: run_at.as_deref(),
                },
                now_ms(),
            )
            .and_then(schedule::iso)
        } else {
            current.next_run_at.clone()
        };
        // Read back in the same write, so the caller gets the routine as
        // written and checked, not as a later change left it.
        let mut tx = db.begin().await?;
        let written = if counts_once
            && !once_has_room(&mut tx, project_id.as_deref(), Some(&current.id)).await?
        {
            Written::Full
        } else {
            let changed = sqlx::query(
                "update routines set name = ?, enabled = ?, project_id = ?, days = ?, time = ?, timezone = ?, prompt = ?, harness = ?,
                 preset = ?, model = ?, reasoning = ?, service_tier = ?, delivery = ?, delivery_bot_id = ?, next_run_at = ?, run_at = ?, worktree_id = ?, updated_at = ?
                 where id = ? and updated_at = ? and enabled = ? and next_run_at is ? and project_id is ?",
            )
            .bind(input.name.as_deref().unwrap_or(&current.name))
            .bind(i64::from(enabled))
            .bind(project_id.as_deref())
            .bind(days_json(&days))
            .bind(&time)
            .bind(&timezone)
            .bind(input.prompt.as_deref().unwrap_or(&current.prompt))
            .bind(&harness)
            .bind(launch.preset.as_deref())
            .bind(launch.model.as_deref())
            .bind(launch.reasoning.as_deref())
            .bind(launch.service_tier.as_deref())
            .bind(delivery.as_str())
            .bind(delivery_bot_id.as_deref())
            .bind(next.as_deref())
            .bind(run_at.as_deref())
            .bind(worktree_id.as_deref())
            .bind(crate::time::now_iso())
            .bind(&current.id)
            .bind(&current.updated_at)
            .bind(current.enabled)
            .bind(current.next_run_at.as_deref())
            .bind(current.project_id.as_deref())
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if changed != 1 {
                Written::Changed
            } else {
                let row: Option<RoutineRow> =
                    sqlx::query_as(routine_select!("where routines.id = ?"))
                        .bind(&current.id)
                        .fetch_optional(&mut *tx)
                        .await?;
                row.map_or(Written::Changed, |row| Written::Row(Box::new(row)))
            }
        };
        if matches!(written, Written::Row(_)) {
            tx.commit().await?;
        }
        match written {
            Written::Row(row) => Ok(Some(*row)),
            Written::Changed => Ok(None),
            Written::Full => Err(once_full()),
        }
    }

    /// Deletes a routine `within` reaches, and its runs with it. Runs keep
    /// the project they ran in, so a project's caller can't delete a
    /// routine that ran elsewhere before it moved: that would erase another
    /// project's history.
    pub async fn delete(&self, app: &App, routine_id: &str, within: Within<'_>) -> Outcome<()> {
        let (workspace, own) = within.bounds();
        // The scope and the runs are checked by the delete itself, so a
        // routine moved out of reach, or a run added, after it was read is
        // left alone.
        let Some(current) = sqlx::query_as::<_, Deleted>(
            "delete from routines where id = ? and (? or (project_id = ? and not exists
               (select 1 from routine_runs where routine_runs.routine_id = routines.id
                  and routine_runs.project_id is not routines.project_id)))
             returning id, name, project_id",
        )
        .bind(routine_id)
        .bind(workspace)
        .bind(own)
        .fetch_optional(app.db.write())
        .await?
        else {
            let current = row(&app.db, routine_id).await?;
            if !within.allows(current.project_id.as_deref()) {
                return Err(Problem::Refused(OUT_OF_SCOPE.to_owned()));
            }
            let elsewhere: Option<i64> = sqlx::query_scalar(
                "select 1 from routine_runs where routine_id = ? and project_id is not ? limit 1",
            )
            .bind(routine_id)
            .bind(current.project_id.as_deref())
            .fetch_optional(app.db.read())
            .await?;
            return Err(Problem::Refused(if elsewhere.is_some() {
                "This routine has runs from another project, which deleting it would erase; the owner or the assistant can delete it".to_owned()
            } else {
                "The routine changed while it was deleted; try again".to_owned()
            }));
        };
        TimelineEvent {
            event_type: "routine.deleted",
            project_id: current.project_id.as_deref(),
            session_id: None,
            process_id: None,
            actor: &TimelineActor::user(),
            metadata: json!({ "routine_id": current.id, "name": current.name }),
        }
        .append(&app.db)
        .await?;
        self.changed(app, false).await;
        Ok(())
    }

    /// A routine's runs, newest first.
    pub async fn runs(
        &self,
        db: &Database,
        routine_id: &str,
        limit: i64,
    ) -> Outcome<Vec<RoutineRunRecord>> {
        row(db, routine_id).await?;
        let rows: Vec<RunRow> = sqlx::query_as(run_select!(
            "where routine_runs.routine_id = ? order by routine_runs.scheduled_for desc limit ?"
        ))
        .bind(routine_id)
        .bind(limit)
        .fetch_all(db.read())
        .await?;
        Ok(rows.into_iter().map(run_record).collect())
    }

    /// Runs that did work, newest first, for the Routines page's reports.
    /// Skipped runs are left out.
    pub async fn reports(
        &self,
        db: &Database,
        limit: i64,
        offset: i64,
        routine_id: Option<&str>,
        project_id: Option<&str>,
    ) -> Outcome<Vec<RoutineRunRecord>> {
        // Newest by the time the page shows, so a catch-up run that reports
        // now is listed now.
        let rows: Vec<RunRow> = sqlx::query_as(run_select!(
            "where routine_runs.status != 'skipped'
               and (?1 is null or routine_runs.routine_id = ?1)
               and (?2 is null or routine_runs.project_id = ?2)
             order by coalesce(routine_runs.reported_at, routine_runs.finished_at, routine_runs.started_at, routine_runs.scheduled_for) desc, routine_runs.id desc
             limit ?3 offset ?4"
        ))
        .bind(routine_id)
        .bind(project_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(db.read())
        .await?;
        Ok(rows.into_iter().map(run_record).collect())
    }

    pub async fn get_run(&self, db: &Database, run_id: &str) -> Outcome<RoutineRunRecord> {
        sqlx::query_as::<_, RunRow>(run_select!("where routine_runs.id = ?"))
            .bind(run_id)
            .fetch_optional(db.read())
            .await?
            .map(run_record)
            .ok_or_else(|| Problem::Missing("routine run not found".to_owned()))
    }
}

pub(super) async fn row(db: &Database, routine_id: &str) -> Outcome<RoutineRow> {
    sqlx::query_as::<_, RoutineRow>(routine_select!("where routines.id = ?"))
        .bind(routine_id)
        .fetch_optional(db.read())
        .await?
        .ok_or_else(|| Problem::Missing(format!("unknown routine: {routine_id}")))
}

pub(super) async fn record(db: &Database, row: RoutineRow) -> AppResult<RoutineRecord> {
    let last: Option<RunRow> = sqlx::query_as(run_select!(
        "where routine_runs.routine_id = ? order by routine_runs.scheduled_for desc limit 1"
    ))
    .bind(&row.id)
    .fetch_optional(db.read())
    .await?;
    let waiting: Option<RunRow> = sqlx::query_as(run_select!(
        "where routine_runs.routine_id = ? and routine_runs.status = 'running' and processes.status = 'running' and processes.activity in ('permission', 'question')
         order by routine_runs.scheduled_for desc limit 1"
    ))
    .bind(&row.id)
    .fetch_optional(db.read())
    .await?;
    let days = row.days();
    Ok(RoutineRecord {
        routine_id: row.id,
        name: row.name,
        enabled: row.enabled != 0,
        project_id: row.project_id,
        project_name: row.project_name,
        days,
        time: row.time,
        timezone: row.timezone,
        prompt: row.prompt,
        harness: row.harness,
        preset: row.preset,
        model: row.model,
        reasoning: row.reasoning,
        service_tier: row.service_tier,
        delivery: RoutineDelivery::parse(&row.delivery).unwrap_or(RoutineDelivery::Notification),
        delivery_bot_id: row.delivery_bot_id,
        run_at: row.run_at,
        worktree_id: row.worktree_id,
        created_by: RoutineCreator {
            kind: if row.created_by_type == "agent" {
                RoutineCreatorType::Agent
            } else {
                RoutineCreatorType::User
            },
            id: row.created_by_id,
            name: row.created_by_name,
        },
        next_run_at: row.next_run_at,
        last_run: last.map(run_record),
        waiting_run: waiting.map(run_record),
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

pub(super) fn run_record(row: RunRow) -> RoutineRunRecord {
    let status = RoutineRunStatus::parse(&row.status).unwrap_or(RoutineRunStatus::Failed);
    let live = row.process_status.as_deref() == Some("running");
    RoutineRunRecord {
        run_id: row.id,
        routine_id: row.routine_id,
        scheduled_for: row.scheduled_for,
        started_at: row.started_at,
        reported_at: row.reported_at,
        finished_at: row.finished_at,
        status,
        report_status: row
            .report_status
            .as_deref()
            .and_then(RoutineReportStatus::parse),
        needs_you: status == RoutineRunStatus::Running
            && live
            && matches!(row.activity.as_deref(), Some("permission" | "question")),
        excerpt: row.excerpt,
        report: row.report,
        live,
        session_id: row.session_id,
        process_id: row.process_id,
        project_id: row.project_id,
    }
}
