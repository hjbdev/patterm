//! Agent sessions as the workbench lists them, from the TypeScript
//! `WorkbenchRepository` (`SESSION_COLUMNS`, `mapSessions`,
//! `mapCloseRequest`, `mapStatusLabel`, `mapSnooze`). Summaries are null
//! until their columns arrive.

use std::collections::HashMap;

use patterm_protocol::snooze::AgentSnooze;
use patterm_protocol::status_labels::StatusLabel;
use patterm_protocol::workbench::{
    CloseRequestDto, SessionDto, SessionStatusLabel, StatusLabelSetter,
};

use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::notifications::activity::working;

/// A session with its process's columns. The process is joined only when it
/// sits in the session's project, as the TypeScript snapshot read them.
macro_rules! select_sessions {
    ($rest:literal) => {
        concat!(
            "select sessions.id, sessions.process_id, sessions.worktree_id, sessions.harness,
                sessions.session_role, sessions.bot_id, owner.bot_id as owner_bot_id,
                sessions.resume_status,
                case when sessions.exited_at is null and processes.status = 'running'
                     then sessions.resume_id end as resume_id,
                sessions.last_title, sessions.display_name, sessions.title,
                sessions.model, sessions.reasoning, sessions.started_at, sessions.exited_at,
                processes.id as joined_process_id, processes.parent_process_id,
                processes.status as process_status, processes.activity, processes.background_tasks,
                processes.goal_status, ",
            crate::agents::restart::activity_at!(),
            " as activity_at, processes.asking,
                processes.close_requested_at, processes.close_request_summary,
                processes.status_label_id, processes.status_label_set_at,
                processes.status_label_set_by, processes.snoozed_at, processes.snooze_reminder,
                processes.auto_summary,
                processes.auto_summary_at, processes.auto_summary_provider,
                processes.auto_summary_model, processes.auto_summary_coverage,
                processes.auto_status, sessions.placement, sessions.sandbox_id
             from sessions
             left join processes on processes.id = sessions.process_id
               and processes.project_id = sessions.project_id
             left join sessions owner on owner.id = sessions.created_by_actor ",
            $rest
        )
    };
}

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    process_id: Option<String>,
    worktree_id: Option<String>,
    harness: Option<String>,
    session_role: String,
    bot_id: Option<String>,
    owner_bot_id: Option<String>,
    resume_status: String,
    resume_id: Option<String>,
    last_title: Option<String>,
    display_name: Option<String>,
    title: Option<String>,
    model: Option<String>,
    reasoning: Option<String>,
    started_at: String,
    exited_at: Option<String>,
    joined_process_id: Option<String>,
    parent_process_id: Option<String>,
    process_status: Option<String>,
    activity: Option<String>,
    background_tasks: Option<i64>,
    goal_status: Option<String>,
    activity_at: Option<String>,
    asking: Option<String>,
    close_requested_at: Option<String>,
    close_request_summary: Option<String>,
    status_label_id: Option<String>,
    status_label_set_at: Option<String>,
    status_label_set_by: Option<String>,
    snoozed_at: Option<String>,
    snooze_reminder: Option<String>,
    auto_summary: Option<String>,
    auto_summary_at: Option<String>,
    auto_summary_provider: Option<String>,
    auto_summary_model: Option<String>,
    auto_summary_coverage: Option<String>,
    auto_status: Option<String>,
    placement: String,
    sandbox_id: Option<String>,
}

/// A project's sessions: running, ended since `since`, assigned to a todo,
/// or the agent behind a running process, oldest first.
pub async fn for_workbench(
    app: &App,
    project_id: &str,
    since: &str,
    cached_labels: &mut Option<HashMap<String, StatusLabel>>,
) -> AppResult<Vec<SessionDto>> {
    let db = &app.db;
    let rows = sqlx::query_as::<_, Row>(concat!(
        "with recursive ancestors(id) as (
           select parent_process_id from processes
             where project_id = ? and status = 'running' and parent_process_id is not null
           union
           select p.parent_process_id from processes p join ancestors a on a.id = p.id
             where p.project_id = ? and p.parent_process_id is not null
         ) ",
        select_sessions!(
            "where sessions.project_id = ? and (sessions.exited_at is null or sessions.exited_at >= ?
               or sessions.process_id in (select id from ancestors)
               or exists (select 1 from todo_assignments where todo_assignments.session_id = sessions.id))
             order by sessions.started_at asc"
        )
    ))
    .bind(project_id)
    .bind(project_id)
    .bind(project_id)
    .bind(since)
    .fetch_all(db.read())
    .await?;
    let needs_labels = rows
        .iter()
        .any(|row| row.exited_at.is_none() && row.status_label_id.is_some());
    if needs_labels && cached_labels.is_none() {
        *cached_labels = Some(labels(db).await?);
    }
    let empty = HashMap::new();
    let labels = cached_labels.as_ref().unwrap_or(&empty);
    let sandbox_ids: Vec<String> = rows
        .iter()
        .filter_map(|row| row.sandbox_id.clone())
        .collect();
    let sandboxes = crate::sandboxes::store::summaries_by_id(db, &sandbox_ids).await?;
    Ok(map(rows, labels, &sandboxes, app))
}

/// One session, whether or not the snapshot still lists it. An agent's
/// process ID alone reads its latest session.
pub async fn record(
    app: &App,
    project_id: &str,
    session_id: Option<&str>,
    process_id: Option<&str>,
) -> AppResult<Option<SessionDto>> {
    let db = &app.db;
    let row = match (session_id, process_id) {
        (Some(session_id), _) => {
            sqlx::query_as::<_, Row>(select_sessions!(
                "where sessions.project_id = ? and sessions.id = ?"
            ))
            .bind(project_id)
            .bind(session_id)
            .fetch_optional(db.read())
            .await?
        }
        (None, Some(process_id)) => {
            sqlx::query_as::<_, Row>(select_sessions!(
                "where sessions.project_id = ? and sessions.process_id = ?
                   and processes.kind = 'agent'
                 order by sessions.started_at desc limit 1"
            ))
            .bind(project_id)
            .bind(process_id)
            .fetch_optional(db.read())
            .await?
        }
        (None, None) => None,
    };
    let Some(row) = row else {
        return Ok(None);
    };
    let labels = if row.exited_at.is_none() && row.status_label_id.is_some() {
        labels(db).await?
    } else {
        HashMap::new()
    };
    let sandbox_ids: Vec<String> = row.sandbox_id.iter().cloned().collect();
    let sandboxes = crate::sandboxes::store::summaries_by_id(db, &sandbox_ids).await?;
    Ok(map(vec![row], &labels, &sandboxes, app).pop())
}

/// Each session's parent session comes through the process tree: session,
/// its process, the parent process, then the latest session owning that.
fn map(
    rows: Vec<Row>,
    labels: &HashMap<String, StatusLabel>,
    sandboxes: &HashMap<String, patterm_protocol::sandboxes::SessionSandboxSummary>,
    app: &App,
) -> Vec<SessionDto> {
    let session_by_process: HashMap<String, String> = rows
        .iter()
        .filter_map(|row| Some((row.process_id.clone()?, row.id.clone())))
        .collect();
    rows.into_iter()
        .map(|row| {
            let status_label = status_label(&row, labels);
            let snooze = snooze(&row);
            let joined = row.joined_process_id.is_some();
            let parent_process_id = row.parent_process_id.filter(|_| joined);
            let close_request = match (&row.close_requested_at, row.process_status.as_deref()) {
                (Some(requested_at), Some("running"))
                    if !row.activity.as_deref().is_some_and(working) =>
                {
                    Some(CloseRequestDto {
                        summary: row.close_request_summary.clone().unwrap_or_default(),
                        requested_at: requested_at.clone(),
                    })
                }
                _ => None,
            };
            SessionDto {
                summary: crate::auto_summaries::recap(
                    row.auto_summary,
                    row.auto_summary_at,
                    row.auto_summary_provider,
                    row.auto_summary_model,
                    row.auto_summary_coverage,
                    row.auto_status,
                ),
                close_request,
                snooze,
                parent_id: parent_process_id
                    .as_ref()
                    .and_then(|parent| session_by_process.get(parent).cloned()),
                parent_process_id,
                process_status: row.process_status,
                worktree_id: row.worktree_id,
                harness: row.harness,
                session_role: row.session_role,
                bot_id: row.bot_id,
                owner_bot_id: row.owner_bot_id,
                resume_status: row.resume_status,
                resume_id: row.resume_id,
                activity: row.activity.unwrap_or_else(|| "idle".to_owned()),
                background_tasks: row.background_tasks.unwrap_or(0),
                native_agents: app.agents.native_agents_for_session(&row.id),
                goal_status: row.goal_status,
                activity_at: row.activity_at,
                asking: row.asking,
                status_label,
                last_title: row.last_title,
                display_name: row.display_name,
                title: row.title,
                model: row.model,
                reasoning: row.reasoning,
                started_at: row.started_at,
                exited_at: row.exited_at,
                host: None,
                placement: (row.placement == "sandbox")
                    .then_some(patterm_protocol::sandboxes::SessionPlacement::Sandbox),
                sandbox: row
                    .sandbox_id
                    .as_deref()
                    .and_then(|id| sandboxes.get(id).cloned()),
                id: row.id,
                process_id: row.process_id,
            }
        })
        .collect()
}

async fn labels(db: &Database) -> AppResult<HashMap<String, StatusLabel>> {
    Ok(crate::status_labels::settings(db)
        .await?
        .labels
        .into_iter()
        .map(|label| (label.id.clone(), label))
        .collect())
}

/// Only a running agent shows its label, and a deleted label reads as none.
/// Only a running agent sleeps; a reminder shows until dismissed.
fn snooze(row: &Row) -> Option<AgentSnooze> {
    let snoozed_at = row
        .snoozed_at
        .clone()
        .filter(|_| row.process_status.as_deref() == Some("running"));
    (snoozed_at.is_some() || row.snooze_reminder.is_some()).then(|| AgentSnooze {
        snoozed_at,
        reminder: row.snooze_reminder.clone(),
    })
}

fn status_label(row: &Row, labels: &HashMap<String, StatusLabel>) -> Option<SessionStatusLabel> {
    if row.process_status.as_deref() != Some("running") {
        return None;
    }
    let label = labels.get(row.status_label_id.as_deref()?)?;
    Some(SessionStatusLabel {
        id: label.id.clone(),
        name: label.name.clone(),
        color: label.color,
        set_by: if row.status_label_set_by.as_deref() == Some("user") {
            StatusLabelSetter::User
        } else {
            StatusLabelSetter::Agent
        },
        set_at: row.status_label_set_at.clone()?,
    })
}
