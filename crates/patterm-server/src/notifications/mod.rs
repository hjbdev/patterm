//! Notification records and their routing, from the TypeScript
//! `NotificationService` and `NotificationActions`.
//!
//! A notification belongs to a process, a project, or Patterm itself.
//! Repeats of one episode fold into one record (`dedupe_key`), an agent's
//! own requests are rate-limited, and a child agent's requests go to its
//! parent as a message instead of to the user. Each change reaches clients
//! as a `notifications-changed` event; delivery also fans out to Web Push
//! and desktop clients, and triage lives in `triage`.

pub mod activity;
pub mod close_requests;
pub mod listeners;
pub mod text;
pub mod triage;

use futures_util::future::BoxFuture;
use jiff::{SignedDuration, Timestamp};
use patterm_protocol::notifications::{
    DeliveryLevel, NotificationAudience, NotificationChange, NotificationDelivery,
    NotificationKind, NotificationListQuery, NotificationPage, NotificationRecord,
    NotificationSettings, NotificationSource, NotificationUnread, NotificationUrgency,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use sqlx::SqliteConnection;

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::settings::{self, Setting};
use crate::time::{iso, now_iso};
use crate::timeline::{Actor, ActorKind, TimelineEvent};
use text::{BODY_LIMIT, TITLE_LIMIT, clean, default_dedupe_key, display_name, kind_name};

pub use text::notification_url;

/// An agent may raise this many notifications a minute; more update the
/// newest one instead.
const RATE_LIMIT: usize = 5;
const RATE_WINDOW: SignedDuration = SignedDuration::from_secs(60);
/// Read or resolved notifications are kept this long.
const RETENTION: SignedDuration = SignedDuration::from_hours(30 * 24);
pub(crate) const TEST_TITLE: &str = "Test notification";

impl Setting for NotificationSettings {
    const KEY: &'static str = "notifications.v1";
    const CHANGES: &'static [patterm_protocol::changes::ChangeTopic] = &[];
}

/// Notification records changed. `notifications_changed` sends it to
/// clients.
#[derive(Clone, Debug)]
pub struct NotificationsChanged {
    pub change: NotificationChange,
}

/// How repeats fold together.
#[derive(Clone, Debug, Default)]
pub enum Dedupe {
    /// By kind for bells and failures, by text for the rest.
    #[default]
    ByText,
    /// Every notice is its own record.
    Off,
    Key(String),
}

/// A notice to raise.
#[derive(Clone, Debug)]
pub struct Raise<'a> {
    /// A Patterm or PTY process ID.
    pub process_id: Option<&'a str>,
    pub project_id: Option<&'a str>,
    pub source: NotificationSource,
    pub kind: NotificationKind,
    pub urgency: Option<NotificationUrgency>,
    pub title: Option<&'a str>,
    pub body: Option<&'a str>,
    /// A shorter plain-text limit for previews; never above the body limit.
    pub body_limit: Option<usize>,
    pub dedupe: Dedupe,
    /// Routine: recorded in the app at low urgency, with no toast or push.
    pub quiet: bool,
    /// The native request has already gone through the agent chain.
    pub escalated_request: bool,
}

impl<'a> Raise<'a> {
    pub fn new(source: NotificationSource, kind: NotificationKind) -> Self {
        Self {
            process_id: None,
            project_id: None,
            source,
            kind,
            urgency: None,
            title: None,
            body: None,
            body_limit: None,
            dedupe: Dedupe::ByText,
            quiet: false,
            escalated_request: false,
        }
    }
}

/// What raising a notice did.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Raised {
    Raised {
        notification: NotificationRecord,
    },
    /// It repeated an open notice, which now shows it.
    Updated {
        notification: NotificationRecord,
    },
    /// The process raised too many; its newest notice now shows this one.
    RateLimited {
        notification: NotificationRecord,
    },
    /// A child agent's request went to its parent.
    RoutedToParent {
        parent_process_id: String,
    },
    /// Settings or a missing process kept it from being recorded.
    Suppressed,
}

/// How a process is found: notices may address a PTY process by its alias,
/// while close requests use the process ID exactly.
#[derive(Clone, Copy)]
enum ProcessLookup {
    IdOrPty,
    Id,
}

/// The process a notice or close request is about.
#[derive(Clone, Debug, sqlx::FromRow)]
struct ProcessContext {
    id: String,
    project_id: String,
    parent_process_id: Option<String>,
    parent_running: i64,
    parent_is_bot: i64,
    kind: String,
    status: String,
    name: String,
    session_id: Option<String>,
    close_requested_at: Option<String>,
    close_request_summary: Option<String>,
}

impl ProcessContext {
    fn is_agent(&self) -> bool {
        self.kind == "agent"
    }
}

async fn process_context(
    db: &Database,
    process_id: &str,
    lookup: ProcessLookup,
) -> AppResult<Option<ProcessContext>> {
    let mut conn = db.read().acquire().await?;
    process_context_in(&mut conn, process_id, lookup).await
}

macro_rules! process_context_sql {
    ($scope:literal) => {
        concat!(
            "select processes.id, processes.project_id, processes.parent_process_id, processes.kind,
                processes.status, processes.close_requested_at, processes.close_request_summary,
                coalesce(sessions.title, processes.name) as name, sessions.id as session_id,
                exists(select 1 from processes parent where parent.id = processes.parent_process_id
                  and parent.status = 'running') as parent_running,
                exists(select 1 from sessions parent_session
                  where parent_session.process_id = processes.parent_process_id
                    and parent_session.session_role in ('bot', 'assistant')
                    and parent_session.bot_id is not null) as parent_is_bot
             from processes
             left join sessions on sessions.process_id = processes.id
             where ",
            $scope,
            " order by processes.status = 'running' desc, sessions.started_at desc limit 1"
        )
    };
}

async fn process_context_in(
    conn: &mut sqlx::SqliteConnection,
    process_id: &str,
    lookup: ProcessLookup,
) -> AppResult<Option<ProcessContext>> {
    let row = match lookup {
        ProcessLookup::IdOrPty => {
            sqlx::query_as(process_context_sql!(
                "(processes.id = ? or processes.pty_process_id = ?)"
            ))
            .bind(process_id)
            .bind(process_id)
            .fetch_optional(&mut *conn)
            .await?
        }
        ProcessLookup::Id => {
            sqlx::query_as(process_context_sql!("processes.id = ?"))
                .bind(process_id)
                .fetch_optional(&mut *conn)
                .await?
        }
    };
    Ok(row)
}

/// Raises a notice: records it for the user, folds it into an open one, or
/// routes a child agent's request to its parent.
pub async fn raise(app: &App, input: Raise<'_>) -> AppResult<Raised> {
    raise_admitted(app, input, |_| Box::pin(async { Ok(true) })).await
}

/// [`raise`] with a guard evaluated in its writer transaction. A retry,
/// project or setting check here cannot race the insert it admits.
pub(crate) async fn raise_admitted<F>(app: &App, input: Raise<'_>, admit: F) -> AppResult<Raised>
where
    F: for<'c> FnOnce(&'c mut SqliteConnection) -> BoxFuture<'c, AppResult<bool>> + Send,
{
    let process = match input.process_id {
        Some(id) => match process_context(&app.db, id, ProcessLookup::IdOrPty).await? {
            Some(process) => Some(process),
            None => return Ok(Raised::Suppressed),
        },
        None => None,
    };
    // Terminal notifications from plain processes are messages, not requests.
    let kind = match (&process, input.source, input.kind) {
        (Some(process), NotificationSource::Terminal, NotificationKind::Attention)
            if !process.is_agent() =>
        {
            NotificationKind::Message
        }
        (None, NotificationSource::Terminal, NotificationKind::Attention) => {
            NotificationKind::Message
        }
        (_, _, kind) => kind,
    };
    let has_parent = process
        .as_ref()
        .is_some_and(|process| process.parent_process_id.is_some());
    // Bot ownership survives a restart; its inbox can hold a notice until
    // the next session. Detached agents have no parent relationship.
    let bot_child = !input.escalated_request
        && process
            .as_ref()
            .is_some_and(|process| has_parent && process.is_agent() && process.parent_is_bot != 0);
    let child = !input.escalated_request
        && process
            .as_ref()
            .is_some_and(|process| has_parent && (process.parent_running != 0 || bot_child));
    let title = match clean(input.title, TITLE_LIMIT) {
        title if !title.is_empty() => title,
        _ => process.as_ref().map_or_else(
            || "Patterm".to_owned(),
            |process| display_name(&process.name),
        ),
    };
    // A child whose parent has gone asks the user directly, and says so.
    let orphaned = has_parent && !child && input.source == NotificationSource::Mcp;
    let source = match (&process, orphaned) {
        (Some(process), true) => Some(
            [
                Some(format!(
                    "From {}, a child agent whose parent is no longer running.",
                    display_name(&process.name)
                )),
                input
                    .body
                    .filter(|body| !body.is_empty())
                    .map(str::to_owned),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n"),
        ),
        _ => input.body.map(str::to_owned),
    };
    let body = clean(source.as_deref(), BODY_LIMIT);

    // Child agents escalate through their parent, which decides whether to
    // involve the user.
    if let Some(process) = process.as_ref().filter(|_| child)
        && input.source == NotificationSource::Mcp
    {
        let parent = process.parent_process_id.clone().unwrap_or_default();
        TimelineEvent {
            event_type: "notification.routed_to_parent",
            project_id: Some(&process.project_id),
            session_id: None,
            process_id: Some(&process.id),
            actor: &agent(),
            metadata: json!({ "parent_process_id": parent, "title": title, "body": body }),
        }
        .append(&app.db)
        .await?;
        app.agent_messages
            .deliver(
                app,
                &parent,
                &parent_message(process, "Attention requested by", &title, &body),
                &process.id,
            )
            .await
            .map_err(|error| error.into_http())?;
        return Ok(Raised::RoutedToParent {
            parent_process_id: parent,
        });
    }

    let settings = settings::read::<NotificationSettings>(&app.db).await?;
    // This preference controls notices for the user. Parent routing and the
    // records parents use remain, including bot children's failures.
    let muted_subagent = !input.escalated_request
        && process.as_ref().is_some_and(|process| {
            process.is_agent() && has_parent && !settings.subagent_notifications
        });
    if !child && muted_subagent {
        return Ok(Raised::Suppressed);
    }

    // Toasts, the tray and push show plain text; parents keep the Markdown.
    let limit = input.body_limit.unwrap_or(BODY_LIMIT).min(BODY_LIMIT);
    let text = clean(
        Some(&text::markdown_text(source.as_deref().unwrap_or_default())),
        limit,
    );
    let level = if input.source == NotificationSource::System {
        DeliveryLevel::All
    } else {
        level(&settings, input.source, kind, process.as_ref())
    };
    if level == DeliveryLevel::Off && !bot_child {
        return Ok(Raised::Suppressed);
    }
    let urgency = if input.quiet {
        NotificationUrgency::Low
    } else {
        input.urgency.unwrap_or(default_urgency(kind))
    };
    let project_id = process
        .as_ref()
        .map(|process| process.project_id.clone())
        .or_else(|| input.project_id.map(str::to_owned));
    // A snoozed project's notifications wait for its summary. System
    // notices, such as that summary, are never held. Whether it sleeps is
    // read in the writer transaction below, so a wake can't release the
    // project's holds between the decision and the write.
    let may_hold = input.source != NotificationSource::System;
    let delivers = level == DeliveryLevel::All
        && !child
        && !input.quiet
        && urgency >= settings.minimum_urgency;
    let dedupe_key = match input.dedupe {
        Dedupe::ByText => Some(default_dedupe_key(kind, &title, &text)),
        Dedupe::Off => None,
        Dedupe::Key(key) => Some(key),
    };
    let blocking = matches!(
        kind,
        NotificationKind::Attention | NotificationKind::Permission | NotificationKind::Failure
    );
    let routed_body = if input.body_limit.is_some() {
        &text
    } else {
        &body
    };
    let now = Timestamp::now();
    let at = iso(now);

    let mut tx = app.db.begin().await?;
    let outcome = if !admit(&mut tx).await? {
        Outcome::Suppressed
    } else {
        let held = may_hold
            && match project_id.as_deref() {
                Some(project_id) => project_snoozed(&mut tx, project_id).await?,
                None => false,
            };
        let delivery = if delivers && !held {
            NotificationDelivery::All
        } else {
            NotificationDelivery::InApp
        };
        let existing = if let (Some(process), Some(key)) = (&process, &dedupe_key) {
            sqlx::query_as::<_, Existing>(
                "select id, title, body from notifications
                 where process_id = ? and dedupe_key = ? and resolved_at is null
                 order by created_at desc limit 1",
            )
            .bind(&process.id)
            .bind(key)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            None
        };
        if let Some(existing) = existing {
            touch(
                &mut tx,
                &existing.id,
                &title,
                &text,
                &at,
                held,
                muted_subagent,
            )
            .await?;
            // Repeats in one episode stay silent.
            let changed = existing.title != title || existing.body != text;
            Outcome::Updated {
                id: existing.id,
                changed,
            }
        } else {
            let rate_limited = if let Some(process) = process
                .as_ref()
                .filter(|_| input.source == NotificationSource::Mcp)
            {
                let recent: Vec<String> = sqlx::query_scalar(
                    "select id from notifications
                     where process_id = ? and source = 'mcp' and created_at >= ?
                     order by created_at desc",
                )
                .bind(&process.id)
                .bind(iso(now - RATE_WINDOW))
                .fetch_all(&mut *tx)
                .await?;
                if recent.len() >= RATE_LIMIT {
                    let newest = recent[0].clone();
                    // The reused notice now shows this one, so it resolves like
                    // this one.
                    sqlx::query("update notifications set kind = ?, dedupe_key = ? where id = ?")
                        .bind(kind_name(kind))
                        .bind(dedupe_key.as_deref())
                        .bind(&newest)
                        .execute(&mut *tx)
                        .await?;
                    touch(&mut tx, &newest, &title, &text, &at, held, muted_subagent).await?;
                    Some(newest)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(id) = rate_limited {
                Outcome::RateLimited { id }
            } else {
                let id = format!("notification_{}", uuid::Uuid::new_v4());
                let routed_to = process
                    .as_ref()
                    .filter(|_| child && (blocking || bot_child))
                    .and_then(|process| process.parent_process_id.clone());
                sqlx::query(
                    "insert into notifications
                       (id, project_id, process_id, session_id, source, kind, urgency, delivery, held,
                        audience, routed_to_process_id, title, body, dedupe_key, created_at, updated_at, read_at)
                     values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&id)
                .bind(project_id.as_deref())
                .bind(process.as_ref().map(|process| process.id.as_str()))
                .bind(process.as_ref().and_then(|process| process.session_id.as_deref()))
                .bind(name_of(&input.source)?)
                .bind(kind_name(kind))
                .bind(name_of(&urgency)?)
                .bind(name_of(&delivery)?)
                .bind(held)
                .bind(if child { "parent" } else { "user" })
                .bind(routed_to.as_deref())
                .bind(&title)
                .bind(&text)
                .bind(dedupe_key.as_deref())
                .bind(&at)
                .bind(&at)
                .bind(muted_subagent.then_some(at.as_str()))
                .execute(&mut *tx)
                .await?;
                TimelineEvent {
                    event_type: "notification.raised",
                    project_id: project_id.as_deref(),
                    session_id: process
                        .as_ref()
                        .and_then(|process| process.session_id.as_deref()),
                    process_id: process.as_ref().map(|process| process.id.as_str()),
                    actor: &if input.source == NotificationSource::Mcp {
                        agent()
                    } else {
                        Actor {
                            kind: ActorKind::System,
                            id: None,
                        }
                    },
                    metadata: json!({
                        "notification_id": id,
                        "source": input.source,
                        "kind": kind,
                        "urgency": urgency,
                        "title": title,
                    }),
                }
                .append_in(&mut tx)
                .await?;
                Outcome::Raised { id, routed_to }
            }
        }
    };
    tx.commit().await?;

    match outcome {
        Outcome::Suppressed => Ok(Raised::Suppressed),
        Outcome::Updated { id, changed } => {
            let notification = changed_record(app, &id, false).await?;
            if let Some(process) = process.as_ref().filter(|_| child)
                && (bot_child || blocking)
                && changed
            {
                deliver_to_parent(app, process, kind, &title, routed_body).await?;
            }
            Ok(Raised::Updated { notification })
        }
        Outcome::RateLimited { id } => Ok(Raised::RateLimited {
            notification: changed_record(app, &id, false).await?,
        }),
        Outcome::Raised { id, routed_to } => {
            let notification = changed_record(app, &id, true).await?;
            // Bots hear all child notices; other parents hear blocking ones.
            if let (Some(process), Some(_)) = (&process, routed_to) {
                deliver_to_parent(app, process, kind, &title, routed_body).await?;
            }
            Ok(Raised::Raised { notification })
        }
    }
}

enum Outcome {
    Suppressed,
    Updated {
        id: String,
        changed: bool,
    },
    RateLimited {
        id: String,
    },
    Raised {
        id: String,
        routed_to: Option<String>,
    },
}

#[derive(sqlx::FromRow)]
struct Existing {
    id: String,
    title: String,
    body: String,
}

/// Reads a record back and tells clients it was raised or updated.
async fn changed_record(app: &App, id: &str, raised: bool) -> AppResult<NotificationRecord> {
    let notification = get(&app.db, id)
        .await?
        .ok_or_else(|| AppError::msg(format!("notification {id} vanished")))?;
    let change = if raised {
        NotificationChange::Raised {
            notification: notification.clone(),
        }
    } else {
        NotificationChange::Updated {
            notification: notification.clone(),
        }
    };
    events::dispatch(app, NotificationsChanged { change }).await;
    Ok(notification)
}

async fn deliver_to_parent(
    app: &App,
    process: &ProcessContext,
    kind: NotificationKind,
    title: &str,
    body: &str,
) -> AppResult<()> {
    let Some(parent) = process.parent_process_id.as_deref() else {
        return Ok(());
    };
    app.agent_messages
        .deliver(
            app,
            parent,
            &parent_message(process, parent_heading(kind), title, body),
            &process.id,
        )
        .await
        .map(|_| ())
        .map_err(|error| error.into_http())
}

/// A repeat: shows the newest text and counts it. A repeat while its
/// project is snoozed is held like a new notice.
async fn touch(
    tx: &mut SqliteConnection,
    id: &str,
    title: &str,
    body: &str,
    at: &str,
    held: bool,
    read: bool,
) -> AppResult<()> {
    sqlx::query(
        "update notifications set title = ?, body = ?, updated_at = ?, read_at = ?,
           occurrences = occurrences + 1 where id = ?",
    )
    .bind(title)
    .bind(body)
    .bind(at)
    .bind(read.then_some(at))
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if held {
        sqlx::query("update notifications set held = 1, delivery = 'in_app' where id = ?")
            .bind(id)
            .execute(tx)
            .await?;
    }
    Ok(())
}

fn agent() -> Actor {
    Actor {
        kind: ActorKind::Agent,
        id: None,
    }
}

fn default_urgency(kind: NotificationKind) -> NotificationUrgency {
    match kind {
        NotificationKind::Permission | NotificationKind::Failure => NotificationUrgency::High,
        NotificationKind::Bell => NotificationUrgency::Low,
        NotificationKind::Attention
        | NotificationKind::TurnFinished
        | NotificationKind::Message => NotificationUrgency::Normal,
    }
}

/// How far the owner wants this kind of notice to go.
fn level(
    settings: &NotificationSettings,
    source: NotificationSource,
    kind: NotificationKind,
    process: Option<&ProcessContext>,
) -> DeliveryLevel {
    let agent = process.is_some_and(ProcessContext::is_agent);
    let sources = &settings.sources;
    if source == NotificationSource::Mcp {
        return sources.agent_requests;
    }
    if kind == NotificationKind::Failure {
        return if agent {
            sources.agent_failures
        } else {
            sources.process_failures
        };
    }
    if source == NotificationSource::Integrated || (agent && source == NotificationSource::Runtime)
    {
        return if kind == NotificationKind::TurnFinished {
            sources.integrated_turn_finished
        } else {
            sources.integrated_permission
        };
    }
    if kind == NotificationKind::Bell {
        return sources.process_bells;
    }
    sources.process_terminal
}

fn parent_heading(kind: NotificationKind) -> &'static str {
    match kind {
        NotificationKind::Failure => "Failure reported by",
        NotificationKind::Attention | NotificationKind::Permission => "Attention needed by",
        _ => "Notification from",
    }
}

fn parent_message(process: &ProcessContext, heading: &str, title: &str, body: &str) -> String {
    let first = format!(
        "[{heading} {} ({})]",
        process.id,
        display_name(&process.name)
    );
    [first.as_str(), title, body]
        .into_iter()
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// An enum's stored name: its serde name.
fn name_of<T: Serialize>(value: &T) -> AppResult<String> {
    match serde_json::to_value(value)? {
        serde_json::Value::String(name) => Ok(name),
        other => Err(AppError::msg(format!("{other} has no stored name"))),
    }
}

fn parse<T: DeserializeOwned>(name: &str) -> AppResult<T> {
    Ok(serde_json::from_value(serde_json::Value::String(
        name.to_owned(),
    ))?)
}

/// A notifications row with what the record shows about its project and
/// process.
#[derive(sqlx::FromRow)]
struct RecordRow {
    id: String,
    project_id: Option<String>,
    process_id: Option<String>,
    session_id: Option<String>,
    source: String,
    kind: String,
    urgency: String,
    delivery: String,
    held: i64,
    audience: String,
    routed_to_process_id: Option<String>,
    title: String,
    body: String,
    dedupe_key: Option<String>,
    occurrences: i64,
    created_at: String,
    updated_at: String,
    read_at: Option<String>,
    resolved_at: Option<String>,
    project_name: Option<String>,
    process_name: Option<String>,
    session_role: Option<String>,
}

macro_rules! record_select {
    () => {
        "select notifications.id, notifications.project_id, notifications.process_id,
    notifications.session_id, notifications.source, notifications.kind, notifications.urgency,
    notifications.delivery, notifications.held, notifications.audience,
    notifications.routed_to_process_id, notifications.title, notifications.body,
    notifications.dedupe_key, notifications.occurrences, notifications.created_at,
    notifications.updated_at, notifications.read_at, notifications.resolved_at,
    projects.name as project_name, coalesce(sessions.title, processes.name) as process_name,
    sessions.session_role as session_role
  from notifications
  left join projects on projects.id = notifications.project_id
  left join processes on processes.id = notifications.process_id
  left join sessions on sessions.id = notifications.session_id"
    };
}

impl RecordRow {
    fn into_record(self) -> AppResult<NotificationRecord> {
        let url = notification_url(
            self.project_id.as_deref(),
            self.process_id.as_deref(),
            self.session_id.as_deref(),
            self.dedupe_key.as_deref(),
            self.session_role.as_deref(),
        );
        Ok(NotificationRecord {
            source: parse(&self.source)?,
            kind: parse(&self.kind)?,
            urgency: parse(&self.urgency)?,
            delivery: parse(&self.delivery)?,
            audience: parse::<NotificationAudience>(&self.audience)?,
            held: self.held != 0,
            process_name: self.process_name.as_deref().map(display_name),
            id: self.id,
            project_id: self.project_id,
            process_id: self.process_id,
            session_id: self.session_id,
            routed_to_process_id: self.routed_to_process_id,
            title: self.title,
            body: self.body,
            occurrences: self.occurrences,
            created_at: self.created_at,
            updated_at: self.updated_at,
            read_at: self.read_at,
            resolved_at: self.resolved_at,
            url,
            project_name: self.project_name,
            host: None,
        })
    }
}

/// The most records one read or resolve may name, as in TypeScript.
pub const MAX_IDS: usize = 200;

/// Checks a read or resolve's `ids` the way the protocol route does.
pub fn checked_ids(ids: Option<&[String]>) -> AppResult<&[String]> {
    let ids = ids.unwrap_or_default();
    if ids.len() > MAX_IDS {
        return Err(AppError::refused(format!(
            "ids: at most {MAX_IDS} notifications at a time"
        )));
    }
    if ids.iter().any(|id| id.is_empty() || id.len() > 200) {
        return Err(AppError::refused("ids: each ID is 1 to 200 characters"));
    }
    Ok(ids)
}

pub async fn get(db: &Database, id: &str) -> AppResult<Option<NotificationRecord>> {
    sqlx::query_as::<_, RecordRow>(concat!(record_select!(), " where notifications.id = ?"))
        .bind(id)
        .fetch_optional(db.read())
        .await?
        .map(RecordRow::into_record)
        .transpose()
}

/// Newest activity first, open ones unless `include_resolved`.
pub async fn list(db: &Database, query: &NotificationListQuery) -> AppResult<NotificationPage> {
    let mut filter: Vec<&str> = Vec::new();
    let mut params: Vec<String> = Vec::new();
    if let Some(project_id) = query.project_id.as_deref().filter(|id| !id.is_empty()) {
        filter.push("notifications.project_id = ?");
        params.push(project_id.to_owned());
    }
    if let Some(process_id) = query.process_id.as_deref().filter(|id| !id.is_empty()) {
        filter.push("notifications.process_id = ?");
        params.push(process_id.to_owned());
    }
    let unread_only = query.unread_only.unwrap_or(false);
    if !query.include_resolved.unwrap_or(false) || unread_only {
        filter.push("notifications.resolved_at is null");
    }
    if unread_only {
        filter.push("notifications.read_at is null");
    }
    let cursor = query.cursor.as_deref().and_then(decode_cursor);
    let mut page = filter.clone();
    let mut page_params = params.clone();
    if let Some((updated_at, id)) = cursor {
        page.push(
            "(notifications.updated_at < ? or (notifications.updated_at = ? and notifications.id < ?))",
        );
        page_params.extend([updated_at.to_owned(), updated_at.to_owned(), id.to_owned()]);
    }
    let limit = i64::from(query.limit.unwrap_or(50).clamp(1, 200));
    let offset = if cursor.is_some() {
        0
    } else {
        i64::from(query.offset.unwrap_or(0))
    };
    let rows_sql = format!(
        "{} {} order by notifications.updated_at desc, notifications.id desc limit ? offset ?",
        record_select!(),
        where_clause(&page)
    );
    let mut rows = sqlx::query_as::<_, RecordRow>(sqlx::AssertSqlSafe(rows_sql));
    for param in &page_params {
        rows = rows.bind(param.as_str());
    }
    let rows = rows
        .bind(limit + 1)
        .bind(offset)
        .fetch_all(db.read())
        .await?;
    let count_sql = format!(
        "select count(*) from notifications {}",
        where_clause(&filter)
    );
    let mut total = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count_sql));
    for param in &params {
        total = total.bind(param.as_str());
    }
    let total = total.fetch_one(db.read()).await?;
    let more = rows.len() as i64 > limit;
    let items = rows
        .into_iter()
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .map(RecordRow::into_record)
        .collect::<AppResult<Vec<_>>>()?;
    let next_cursor = items
        .last()
        .filter(|_| more)
        .map(|last| format!("{}|{}", last.updated_at, last.id));
    Ok(NotificationPage {
        items,
        total,
        next_cursor,
    })
}

fn where_clause(conditions: &[&str]) -> String {
    if conditions.is_empty() {
        String::new()
    } else {
        format!("where {}", conditions.join(" and "))
    }
}

fn decode_cursor(cursor: &str) -> Option<(&str, &str)> {
    cursor
        .split_once('|')
        .filter(|(updated_at, _)| !updated_at.is_empty())
}

#[derive(sqlx::FromRow)]
struct UnreadRow {
    process_id: Option<String>,
    project_id: Option<String>,
    count: i64,
    rank: i64,
    snoozed: i64,
    preview: Option<String>,
}

/// Whether `project_id` is snoozed now. A deadline that has passed but not
/// yet woken counts as awake.
/// On the writer, inside `raise`'s transaction.
async fn project_snoozed(tx: &mut SqliteConnection, project_id: &str) -> AppResult<bool> {
    let until: Option<Option<String>> =
        sqlx::query_scalar("select snoozed_until from projects where id = ?")
            .bind(project_id)
            .fetch_optional(tx)
            .await?;
    Ok(until
        .flatten()
        .is_some_and(|until| until > crate::time::now_iso()))
}

/// Ends a project's hold: its held notifications become ordinary unread
/// ones. Returns how many were meant for the user; a child agent's records
/// are for its parent. Call it in the writer transaction that clears the
/// project's deadline, so a notice raised meanwhile is either released
/// here or sees the project awake.
pub async fn release_held(tx: &mut SqliteConnection, project_id: &str) -> AppResult<u64> {
    let count: i64 = sqlx::query_scalar(
        "select count(*) from notifications
         where project_id = ? and held = 1 and audience = 'user'",
    )
    .bind(project_id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("update notifications set held = 0 where project_id = ? and held = 1")
        .bind(project_id)
        .execute(tx)
        .await?;
    Ok(u64::try_from(count).unwrap_or_default())
}

/// Unread, unresolved counts per process for tab and project indicators.
pub async fn unread(db: &Database) -> AppResult<Vec<NotificationUnread>> {
    let rows: Vec<UnreadRow> = sqlx::query_as(
        "select notifications.process_id, notifications.project_id, count(*) as count,
            max(case notifications.urgency when 'high' then 2 when 'normal' then 1 else 0 end) as rank,
            coalesce(projects.snoozed_until > ?, 0) as snoozed,
            (select newest.body from notifications newest
              where newest.process_id = notifications.process_id and newest.resolved_at is null
                and newest.read_at is null
              order by newest.updated_at desc, newest.id desc limit 1) as preview
         from notifications left join projects on projects.id = notifications.project_id
         where notifications.resolved_at is null and notifications.read_at is null
         group by notifications.process_id, notifications.project_id",
    )
    .bind(crate::time::now_iso())
    .fetch_all(db.read())
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| NotificationUnread {
            process_id: row.process_id,
            project_id: row.project_id,
            count: row.count,
            urgency: match row.rank {
                2 => NotificationUrgency::High,
                1 => NotificationUrgency::Normal,
                _ => NotificationUrgency::Low,
            },
            snoozed: row.snoozed != 0,
            preview: row.preview.filter(|preview| !preview.is_empty()),
        })
        .collect())
}

/// Which records a read or resolve changes: the first of `ids`,
/// `process_id`, `session_id` and `all` that is set, narrowed by `kinds`
/// and `dedupe_key`.
#[derive(Clone, Debug, Default)]
pub struct Selection<'a> {
    pub ids: &'a [String],
    pub process_id: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub all: bool,
    pub kinds: &'a [NotificationKind],
    pub dedupe_key: Option<&'a str>,
}

/// Marks notifications read. Returns how many changed.
pub async fn mark_read(app: &App, selection: Selection<'_>) -> AppResult<u64> {
    update(app, selection, false).await
}

/// Resolves notifications, which also reads them. Returns how many changed.
pub async fn resolve(app: &App, selection: Selection<'_>) -> AppResult<u64> {
    update(app, selection, true).await
}

async fn update(app: &App, selection: Selection<'_>, resolve: bool) -> AppResult<u64> {
    let column = if resolve { "resolved_at" } else { "read_at" };
    let mut conditions = vec![format!("{column} is null")];
    let mut params: Vec<&str> = Vec::new();
    if !selection.ids.is_empty() {
        conditions.push(format!("id in ({})", placeholders(selection.ids.len())));
        params.extend(selection.ids.iter().map(String::as_str));
    } else if let Some(process_id) = selection.process_id.filter(|id| !id.is_empty()) {
        conditions.push("process_id = ?".to_owned());
        params.push(process_id);
    } else if let Some(session_id) = selection.session_id.filter(|id| !id.is_empty()) {
        conditions.push("session_id = ?".to_owned());
        params.push(session_id);
    } else if !selection.all {
        return Ok(0);
    }
    if let Some(key) = selection.dedupe_key.filter(|key| !key.is_empty()) {
        conditions.push("dedupe_key = ?".to_owned());
        params.push(key);
    }
    if !selection.kinds.is_empty() {
        conditions.push(format!("kind in ({})", placeholders(selection.kinds.len())));
        params.extend(selection.kinds.iter().map(|kind| kind_name(*kind)));
    }
    let set = if resolve {
        "resolved_at = ?, read_at = coalesce(read_at, ?)"
    } else {
        "read_at = ?"
    };
    let at = now_iso();
    let sql = format!(
        "update notifications set {set} where {} returning id",
        conditions.join(" and ")
    );
    let mut query = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql)).bind(at.as_str());
    if resolve {
        query = query.bind(at.as_str());
    }
    for param in params {
        query = query.bind(param);
    }
    let ids = query.fetch_all(app.db.write()).await?;
    if ids.is_empty() {
        return Ok(0);
    }
    let updated = ids.len() as u64;
    let change = if resolve {
        NotificationChange::Resolved { ids }
    } else {
        NotificationChange::Read { ids }
    };
    events::dispatch(app, NotificationsChanged { change }).await;
    Ok(updated)
}

async fn mark_subagents_read_in(tx: &mut SqliteConnection) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "update notifications set read_at = ?
         where read_at is null and resolved_at is null
           and process_id in (select id from processes
             where kind = 'agent' and parent_process_id is not null)
         returning id",
    )
    .bind(now_iso())
    .fetch_all(tx)
    .await?)
}

/// Saves the owner's notification settings whole, as Settings sends them.
/// Turning subagent notifications off also reads what they raised.
pub async fn update_settings(
    app: &App,
    settings: NotificationSettings,
) -> AppResult<NotificationSettings> {
    if !valid_time_of_day(&settings.workday_start) {
        return Err(AppError::refused("workdayStart must be HH:MM, 24-hour"));
    }
    let mut tx = app.db.begin().await?;
    settings::write_raw_in(
        &mut tx,
        NotificationSettings::KEY,
        &serde_json::to_string(&settings)?,
    )
    .await?;
    let ids = if settings.subagent_notifications {
        Vec::new()
    } else {
        mark_subagents_read_in(&mut tx).await?
    };
    tx.commit().await?;
    if !ids.is_empty() {
        events::dispatch(
            app,
            NotificationsChanged {
                change: NotificationChange::Read { ids },
            },
        )
        .await;
    }
    Ok(settings)
}

fn valid_time_of_day(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 5
        && bytes[2] == b':'
        && matches!(
            (bytes[0], bytes[1]),
            (b'0' | b'1', b'0'..=b'9') | (b'2', b'0'..=b'3')
        )
        && matches!((bytes[3], bytes[4]), (b'0'..=b'5', b'0'..=b'9'))
}

/// A system notice that shows the owner what notifications look like,
/// even with the highest urgency filter. Push gives them time to switch away.
pub async fn test(app: &App) -> AppResult<bool> {
    let raised = raise(
        app,
        Raise {
            urgency: Some(NotificationUrgency::High),
            title: Some(TEST_TITLE),
            body: Some("Notifications from Patterm will look like this."),
            ..Raise::new(NotificationSource::System, NotificationKind::Message)
        },
    )
    .await?;
    Ok(!matches!(raised, Raised::Suppressed))
}

fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}

/// The user or parent answered the process, so its open requests are
/// handled. Failures stay until read or the process is closed. Accepts a
/// Patterm or PTY process ID.
pub async fn resolve_handled(app: &App, process_id: &str) -> AppResult<u64> {
    let Some(process) = process_context(&app.db, process_id, ProcessLookup::IdOrPty).await? else {
        return Ok(0);
    };
    resolve(
        app,
        Selection {
            process_id: Some(&process.id),
            kinds: &[
                NotificationKind::Attention,
                NotificationKind::Permission,
                NotificationKind::TurnFinished,
                NotificationKind::Bell,
                NotificationKind::Message,
            ],
            ..Selection::default()
        },
    )
    .await
}

/// Input from the user answers any open request on that process, withdraws
/// its close request and wakes it from a snooze. The Integrated session
/// service calls it when the user sends an agent a message.
pub async fn user_input(app: &App, process_id: &str) -> AppResult<()> {
    resolve_handled(app, process_id).await?;
    close_requests::clear(app, process_id).await?;
    crate::snooze::user_input(app, process_id).await?;
    Ok(())
}

/// A report says how the turn ended, so it replaces the bare turn-ended
/// notice. Permissions and failures stay open.
pub async fn reported(app: &App, process_id: &str) -> AppResult<u64> {
    resolve(
        app,
        Selection {
            process_id: Some(process_id),
            kinds: &[NotificationKind::TurnFinished],
            ..Selection::default()
        },
    )
    .await
}

/// A quiet reply resolves only this turn's finished notice, and falls back
/// to every open one when no turn is tracked. It never touches another
/// process's notices or another kind. The cutoff is part of the guarded
/// update, and its IDs reach clients only after the write commits.
pub async fn quiet(app: &App, process_id: &str) -> AppResult<u64> {
    let at = now_iso();
    let ids: Vec<String> = sqlx::query_scalar(
        "update notifications
         set resolved_at = ?, read_at = coalesce(read_at, ?)
         where process_id = ? and kind = 'turn_finished' and resolved_at is null
           and updated_at >= coalesce(
             (select turn_started_at from processes where id = ?), ''
           )
         returning id",
    )
    .bind(&at)
    .bind(&at)
    .bind(process_id)
    .bind(process_id)
    .fetch_all(app.db.write())
    .await?;
    if ids.is_empty() {
        return Ok(0);
    }
    let updated = ids.len() as u64;
    events::dispatch(
        app,
        NotificationsChanged {
            change: NotificationChange::Resolved { ids },
        },
    )
    .await;
    Ok(updated)
}

/// Unread turn-finished replies of a bot's replaced sessions follow it to
/// `to`, its new session, where it reads them. Runs in the caller's
/// transaction; `to`'s session is resolved by the update itself. The
/// caller sends [`counts_changed`] after the commit when any moved.
pub async fn transfer_unread_replies_in(
    tx: &mut SqliteConnection,
    from: &[String],
    to: &str,
    session_id: &str,
) -> AppResult<u64> {
    if from.is_empty() {
        return Ok(0);
    }
    let result = sqlx::query(
        "update notifications set process_id = ?1, session_id = ?2
         where process_id in (select value from json_each(?3))
           and kind = 'turn_finished' and read_at is null and resolved_at is null
           and exists (select 1 from processes where processes.id = ?1)",
    )
    .bind(to)
    .bind(session_id)
    .bind(serde_json::to_string(from)?)
    .execute(tx)
    .await?;
    Ok(result.rows_affected())
}

/// Tells clients notification counts changed.
pub async fn counts_changed(app: &App) {
    events::dispatch(
        app,
        NotificationsChanged {
            change: NotificationChange::Counts,
        },
    )
    .await;
}

/// Why an Integrated agent waits on the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waiting {
    Permission,
    Question,
}

/// An Integrated agent waits on an approval or an answer. Both are
/// permission notices; one whose reason changed replaces the earlier one.
/// `previous` is the activity it had before.
pub async fn waiting(
    app: &App,
    process_id: &str,
    previous: Option<&str>,
    waiting: Waiting,
) -> AppResult<Raised> {
    let (now, body, key) = match waiting {
        Waiting::Permission => (
            "permission",
            "Waiting for your permission",
            "integrated:permission",
        ),
        Waiting::Question => ("question", "Has a question for you", "integrated:question"),
    };
    if matches!(previous, Some("permission" | "question")) && previous != Some(now) {
        resolve(
            app,
            Selection {
                process_id: Some(process_id),
                kinds: &[NotificationKind::Permission],
                ..Selection::default()
            },
        )
        .await?;
    }
    raise(
        app,
        Raise {
            process_id: Some(process_id),
            body: Some(body),
            dedupe: Dedupe::Key(key.to_owned()),
            ..Raise::new(NotificationSource::Integrated, NotificationKind::Permission)
        },
    )
    .await
}

/// Forgets notifications read or resolved over 30 days ago. Run at start-up.
pub async fn prune(db: &Database) -> AppResult<u64> {
    let cutoff = iso(Timestamp::now() - RETENTION);
    let result = sqlx::query("delete from notifications where coalesce(resolved_at, read_at) < ?")
        .bind(cutoff)
        .execute(db.write())
        .await?;
    Ok(result.rows_affected())
}

/// Sends each change to every client.
pub async fn notifications_changed(app: &App, event: &NotificationsChanged) {
    app.sockets.broadcast(
        &patterm_protocol::socket::ServerEvent::NotificationsChanged(Box::new(
            event.change.clone(),
        )),
    );
}

/// A message from a local agent couldn't be delivered to another host's
/// agent, as the TypeScript server's `deliveryFailed`: the user decides
/// what to do next.
pub async fn peer_message_bounced(app: &App, event: &crate::cross_host::PeerMessageBounced) {
    let raised = raise(
        app,
        Raise {
            process_id: Some(&event.process_id),
            urgency: Some(NotificationUrgency::Normal),
            title: Some(&event.title),
            body: Some(&event.body),
            dedupe: Dedupe::Off,
            ..Raise::new(NotificationSource::System, NotificationKind::Failure)
        },
    )
    .await;
    if let Err(error) = raised {
        tracing::warn!(process = %event.process_id, %error, "raising a peer bounce notification failed");
    }
}

/// A paired host refused this one, as the TypeScript server's
/// `hostRefused`: the user pairs again or updates a host. One open notice
/// per host.
pub async fn peer_refused(app: &App, event: &crate::pairing::PeerRefused) {
    let title = format!("Cannot connect to {}", event.name);
    let raised = raise(
        app,
        Raise {
            urgency: Some(NotificationUrgency::Normal),
            title: Some(&title),
            body: Some(&event.reason),
            dedupe: Dedupe::Key(format!("host-refused:{}", event.name)),
            ..Raise::new(NotificationSource::System, NotificationKind::Failure)
        },
    )
    .await;
    if let Err(error) = raised {
        tracing::warn!(peer = %event.name, %error, "raising a peer refused notification failed");
    }
}
