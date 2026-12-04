//! Snoozes: the user's choice about their own attention, so agents neither
//! see nor call these. A port of `SnoozeActions.ts` and
//! `ProjectSnoozeActions.ts`.
//!
//! An agent snoozes until its next message: the end of a turn, or a request
//! for the user. Talking to it wakes it too. A reminder left with the snooze
//! stays on the agent after it wakes, until the user dismisses it. Waking at
//! the end of a turn announces itself, with the reminder, in place of the
//! turn-finished notice; requests and errors keep their own notices.
//!
//! A project snoozes until a time, such as the start of the next workday.
//! Its notifications are held meanwhile (see `notifications::raise`); waking,
//! at that time or by hand, sends one summary of what was held. The deadline
//! lives in the database, so a wake that falls due while Patterm is stopped
//! happens once it starts again.

use std::time::Duration;

use laravel::container::Inject;
use laravel::db;
use laravel::time::Timestamp;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::notifications::{
    NotificationChange, NotificationKind, NotificationSource, NotificationUrgency,
};
use patterm_protocol::snooze::{ProjectSnoozed, ProjectWoke};
use serde_json::json;
use tokio::sync::Notify;

use crate::agent_messages::AgentMessages;
use crate::database::{APP, APP_READ};
use crate::events::DataChanged;
use crate::mcp::refused;
use crate::notifications::text::{BODY_LIMIT, clean};
use crate::notifications::{Dedupe, NotificationsChanged, Raise};
use crate::timeline::{Actor, ActorKind, TimelineEvent};

/// Checks again at least this often, so a clock change or a missed wake
/// delays a project's wake by a minute at most.
const MAX_WAIT: Duration = Duration::from_secs(60);
const MIN_WAIT: Duration = Duration::from_secs(1);

#[derive(db::FromRow)]
struct ProcessRow {
    id: String,
    project_id: String,
    status: String,
    snoozed_at: Option<String>,
    snooze_reminder: Option<String>,
    session_id: Option<String>,
}

async fn process(process_id: &str) -> laravel::Result<Option<ProcessRow>> {
    db::connection(APP_READ)?
        .query(
            "select processes.id, processes.project_id, processes.status,
                processes.snoozed_at, processes.snooze_reminder, sessions.id as session_id
             from processes
             left join sessions on sessions.process_id = processes.id
             where processes.id = ? or processes.pty_process_id = ?
             order by processes.status = 'running' desc, sessions.started_at desc limit 1",
        )
        .bind(process_id)
        .bind(process_id)
        .select_one_as::<ProcessRow>()
        .await
}

async fn workbench_changed() -> laravel::Result<()> {
    DataChanged {
        topics: vec![ChangeTopic::Workbench],
    }
    .dispatch()
    .await
}

/// Snoozes a running agent until its next message.
pub async fn snooze_agent(process_id: &str, reminder: Option<&str>) -> laravel::Result<()> {
    if reminder.is_some_and(|reminder| reminder.trim().chars().count() > BODY_LIMIT) {
        return Err(refused(format!(
            "A reminder is at most {BODY_LIMIT} characters"
        )));
    }
    let process = process(process_id)
        .await?
        .filter(|process| process.status == "running")
        .ok_or_else(|| refused("Only a running agent can be snoozed"))?;
    let reminder = reminder
        .map(|reminder| clean(Some(reminder.trim()), BODY_LIMIT))
        .filter(|reminder| !reminder.is_empty());
    db::connection(APP)?
        .query("update processes set snoozed_at = ?, snooze_reminder = ? where id = ?")
        .bind(crate::time::now_iso())
        .bind(reminder.as_deref())
        .bind(&process.id)
        .statement()
        .await?;
    TimelineEvent {
        event_type: "agent.snoozed",
        project_id: Some(&process.project_id),
        session_id: process.session_id.as_deref(),
        process_id: Some(&process.id),
        actor: &Actor::user(),
        metadata: json!({ "reminder": reminder }),
    }
    .append()
    .await?;
    workbench_changed().await
}

/// Wakes it now and drops the reminder, which the user has just seen.
pub async fn unsnooze_agent(process_id: &str) -> laravel::Result<()> {
    let Some(process) = process(process_id).await? else {
        return Ok(());
    };
    if process.snoozed_at.is_none() && process.snooze_reminder.is_none() {
        return Ok(());
    }
    db::connection(APP)?
        .query("update processes set snoozed_at = null, snooze_reminder = null where id = ?")
        .bind(&process.id)
        .statement()
        .await?;
    workbench_changed().await
}

/// Drops a woken agent's reminder. False while it still sleeps, or when it
/// has none.
pub async fn dismiss_reminder(process_id: &str) -> laravel::Result<bool> {
    let Some(process) = process(process_id).await? else {
        return Ok(false);
    };
    if process.snooze_reminder.is_none() || process.snoozed_at.is_some() {
        return Ok(false);
    }
    db::connection(APP)?
        .query("update processes set snooze_reminder = null where id = ?")
        .bind(&process.id)
        .statement()
        .await?;
    workbench_changed().await?;
    Ok(true)
}

/// An agent's activity changed: a finished turn, a question, a permission
/// request or an error is its next message. Returns whether the turn that
/// just ended woke it and announced so, which takes the place of the
/// turn-finished notice. An automatic compaction is not a message; the
/// caller leaves it out.
pub async fn activity(
    messages: &AgentMessages,
    process_id: &str,
    previous: &str,
    activity: &str,
) -> laravel::Result<bool> {
    let working = |activity: &str| matches!(activity, "working" | "thinking");
    let turn_ended = working(previous) && !working(activity);
    if matches!(activity, "permission" | "question" | "error") {
        wake(messages, process_id, Reason::Message, false).await
    } else if turn_ended {
        wake(messages, process_id, Reason::Message, true).await
    } else {
        Ok(false)
    }
}

/// The user sent the agent work.
pub async fn user_input(process_id: &str) -> laravel::Result<()> {
    // Waking by the user never raises a notice, so no messages are needed.
    let Some(process) = process(process_id).await? else {
        return Ok(());
    };
    if process.snoozed_at.is_some() {
        woke(&process, Reason::User).await?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Reason {
    Message,
    User,
}

async fn wake(
    messages: &AgentMessages,
    process_id: &str,
    reason: Reason,
    announce: bool,
) -> laravel::Result<bool> {
    let Some(process) = process(process_id).await? else {
        return Ok(false);
    };
    let Some(snoozed_at) = process.snoozed_at.clone() else {
        return Ok(false);
    };
    woke(&process, reason).await?;
    if !announce {
        return Ok(false);
    }
    let body = match &process.snooze_reminder {
        Some(reminder) => format!("Woke from snooze: {reminder}"),
        None => "Woke from snooze".to_owned(),
    };
    crate::notifications::raise(
        messages,
        Raise {
            process_id: Some(&process.id),
            body: Some(&body),
            // Keyed by the snooze, so each wake alerts afresh.
            dedupe: Dedupe::Key(format!("snooze:woke:{snoozed_at}")),
            ..Raise::new(NotificationSource::Runtime, NotificationKind::TurnFinished)
        },
    )
    .await?;
    Ok(true)
}

async fn woke(process: &ProcessRow, reason: Reason) -> laravel::Result<()> {
    db::connection(APP)?
        .query("update processes set snoozed_at = null where id = ?")
        .bind(&process.id)
        .statement()
        .await?;
    let (actor, reason) = match reason {
        Reason::User => (Actor::user(), "user"),
        Reason::Message => (
            Actor {
                kind: ActorKind::Agent,
                id: None,
            },
            "message",
        ),
    };
    TimelineEvent {
        event_type: "agent.woke",
        project_id: Some(&process.project_id),
        session_id: process.session_id.as_deref(),
        process_id: Some(&process.id),
        actor: &actor,
        metadata: json!({ "reason": reason }),
    }
    .append()
    .await?;
    workbench_changed().await
}

#[derive(db::FromRow)]
struct ProjectRow {
    id: String,
    name: String,
    snoozed_until: Option<String>,
}

async fn project(project_id: &str) -> laravel::Result<ProjectRow> {
    db::connection(APP_READ)?
        .query("select id, name, snoozed_until from projects where id = ?")
        .bind(project_id)
        .select_one_as::<ProjectRow>()
        .await?
        .ok_or_else(|| refused("Project not found"))
}

/// Project snoozes and their wake-ups. Held as an application instance;
/// [`ProjectSnoozes::run`] starts after runtime reconciliation, like
/// routines.
#[derive(Default)]
pub struct ProjectSnoozes {
    changed: Notify,
}

impl ProjectSnoozes {
    /// Snoozes a project until `until`, an ISO date-time with an offset.
    pub async fn snooze(&self, project_id: &str, until: &str) -> laravel::Result<ProjectSnoozed> {
        let until: Timestamp = until
            .parse()
            .map_err(|_| refused("until must be an ISO date-time with an offset"))?;
        if until <= Timestamp::now() {
            return Err(refused("Choose a time in the future"));
        }
        let project = project(project_id).await?;
        let snoozed_until = crate::time::iso(until);
        db::connection(APP)?
            .query("update projects set snoozed_until = ? where id = ?")
            .bind(&snoozed_until)
            .bind(&project.id)
            .statement()
            .await?;
        TimelineEvent {
            event_type: "project.snoozed",
            project_id: Some(&project.id),
            session_id: None,
            process_id: None,
            actor: &Actor::user(),
            metadata: json!({ "snoozed_until": snoozed_until }),
        }
        .append()
        .await?;
        workbench_changed().await?;
        counts_changed().await?;
        self.changed.notify_one();
        Ok(ProjectSnoozed { snoozed_until })
    }

    /// Wakes a project by hand.
    pub async fn wake(&self, project_id: &str) -> laravel::Result<ProjectWoke> {
        let project = project(project_id).await?;
        let woke = wake_project(&project, Actor::user()).await?;
        self.changed.notify_one();
        Ok(woke)
    }

    /// Wakes projects as they fall due. A failed pass is logged and tried
    /// again a minute later.
    pub async fn run(snoozes: Inject<Self>) {
        loop {
            let wait = match due().await {
                Ok(wait) => wait,
                Err(error) => {
                    tracing::warn!(%error, "waking snoozed projects failed");
                    MAX_WAIT
                }
            };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = snoozes.changed.notified() => {}
            }
        }
    }
}

/// Wakes every project that is due, then says how long to wait for the
/// next one.
async fn due() -> laravel::Result<Duration> {
    let now = crate::time::now_iso();
    let due = db::connection(APP_READ)?
        .query(
            "select id, name, snoozed_until from projects
             where snoozed_until is not null and snoozed_until <= ?",
        )
        .bind(&now)
        .select_as::<ProjectRow>()
        .await?;
    let system = Actor {
        kind: ActorKind::System,
        id: None,
    };
    for project in &due {
        wake_project(project, system.clone()).await?;
    }
    let soonest: Option<String> = db::connection(APP_READ)?
        .query("select min(snoozed_until) from projects where snoozed_until is not null")
        .scalar::<Option<String>>()
        .await?
        .flatten();
    let Some(soonest) = soonest else {
        return Ok(MAX_WAIT);
    };
    let wait = soonest
        .parse::<Timestamp>()
        .ok()
        .and_then(|at| Duration::try_from(at.duration_since(Timestamp::now())).ok())
        .unwrap_or(MIN_WAIT);
    Ok(wait.clamp(MIN_WAIT, MAX_WAIT))
}

async fn wake_project(project: &ProjectRow, actor: Actor) -> laravel::Result<ProjectWoke> {
    if project.snoozed_until.is_none() {
        return Ok(ProjectWoke {
            woke: false,
            held: 0,
        });
    }
    db::connection(APP)?
        .query("update projects set snoozed_until = null where id = ?")
        .bind(&project.id)
        .statement()
        .await?;
    let held = crate::notifications::release_held(&project.id).await?;
    TimelineEvent {
        event_type: "project.woke",
        project_id: Some(&project.id),
        session_id: None,
        process_id: None,
        actor: &actor,
        metadata: json!({ "held": held }),
    }
    .append()
    .await?;
    workbench_changed().await?;
    counts_changed().await?;
    if held > 0 {
        let messages = laravel::resolve::<AgentMessages>().await?;
        let body = format!(
            "{held} {} while snoozed",
            if held == 1 {
                "notification"
            } else {
                "notifications"
            }
        );
        crate::notifications::raise(
            &messages,
            Raise {
                project_id: Some(&project.id),
                urgency: Some(NotificationUrgency::Normal),
                title: Some(&project.name),
                body: Some(&body),
                dedupe: Dedupe::Key(format!(
                    "project-snooze:{}:{}",
                    project.id,
                    Timestamp::now().as_millisecond()
                )),
                ..Raise::new(NotificationSource::System, NotificationKind::Message)
            },
        )
        .await?;
    }
    Ok(ProjectWoke { woke: true, held })
}

/// Unread totals depend on which projects are snoozed.
async fn counts_changed() -> laravel::Result<()> {
    NotificationsChanged {
        change: NotificationChange::Counts,
    }
    .dispatch()
    .await
}
