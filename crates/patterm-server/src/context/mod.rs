//! Project context: the todos, scratchpads, references and decisions that
//! coordinate work in a project without owning its agents or processes.
//! Agents reach them through the context tools; the owner through `POST
//! /api/projects/{id}/context/{operation}`. Both run [`operations`].
//!
//! Every record belongs to one project, and everything a call names must
//! be in the caller's. Edits and deletions carry the revision they were
//! read at.

pub mod decisions;
pub mod operations;
pub mod references;
pub mod scratchpads;
pub mod todos;

use axum::http::StatusCode;
use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use sqlx::SqliteConnection;

use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::mcp::callers::is_user_project;
use crate::mcp::Caller;
use crate::timeline::{Actor, ActorKind, TimelineEvent};

/// Who makes a context call, and in which project.
#[derive(Clone, Debug)]
pub struct ContextActor {
    pub project_id: String,
    /// The calling agent's session, `None` for the owner and for the
    /// assistant, which has no session in the project it works in.
    pub session_id: Option<String>,
    /// The agent's session, or `user`.
    pub actor_id: String,
}

impl ContextActor {
    /// The project an agent's context call works in: its own, a workspace
    /// project the assistant or a workspace routine names, or a user
    /// project in a bot's purview. Only in its own does it act as its
    /// session.
    pub async fn of(
        db: &Database,
        caller: &Caller,
        project_id: Option<&str>,
    ) -> AppResult<Self> {
        let unlinked = |project_id: &str| Self {
            project_id: project_id.to_owned(),
            session_id: None,
            actor_id: caller.session_id.clone(),
        };
        if caller.has_workspace_scope() {
            let who = if caller.session_role == "routine" {
                "A workspace routine"
            } else {
                "The assistant"
            };
            return match project_id {
                Some(project_id) if is_user_project(db, project_id).await? => {
                    Ok(unlinked(project_id))
                }
                _ => Err(AppError::refused(format!("{who} must pass a workspace project_id"))),
            };
        }
        match project_id {
            Some(project_id) if project_id != caller.project_id && caller.is_bot() => {
                if caller.purview_allows(db, project_id).await? {
                    Ok(unlinked(project_id))
                } else {
                    Err(AppError::refused("Project is outside this bot's projects"))
                }
            }
            Some(project_id) if project_id != caller.project_id => {
                Err(AppError::refused("Project is outside the caller scope"))
            }
            _ => Ok(Self {
                project_id: caller.project_id.clone(),
                session_id: Some(caller.session_id.clone()),
                actor_id: caller.session_id.clone(),
            }),
        }
    }

    /// The owner, working in `project_id`.
    pub async fn user(db: &Database, project_id: &str) -> AppResult<Self> {
        let found: Option<i64> = sqlx::query_scalar("select 1 from projects where id = ?")
            .bind(project_id)
            .fetch_optional(db.read())
            .await?;
        if found.is_none() {
            return Err(AppError::refused("A valid project_id is required"));
        }
        Ok(Self {
            project_id: project_id.to_owned(),
            session_id: None,
            actor_id: "user".to_owned(),
        })
    }

    pub fn is_user(&self) -> bool {
        self.actor_id == "user"
    }

    /// Records `event_type` on the timeline as this actor.
    pub async fn event_in(
        &self,
        tx: &mut SqliteConnection,
        event_type: &str,
        metadata: Value,
    ) -> AppResult<()> {
        let actor = if self.is_user() {
            Actor::user()
        } else {
            Actor {
                kind: ActorKind::Agent,
                id: Some(self.actor_id.clone()),
            }
        };
        TimelineEvent {
            event_type,
            project_id: Some(&self.project_id),
            session_id: self.session_id.as_deref(),
            process_id: None,
            actor: &actor,
            metadata,
        }
        .append_in(tx)
        .await?;
        Ok(())
    }
}

/// The tables whose records a call can name.
#[derive(Clone, Copy, Debug)]
pub enum Table {
    Todos,
    Scratchpads,
    Sessions,
    References,
    Decisions,
}

impl Table {
    fn name(self) -> &'static str {
        match self {
            Self::Todos => "todos",
            Self::Scratchpads => "scratchpads",
            Self::Sessions => "sessions",
            Self::References => "external_references",
            Self::Decisions => "decisions",
        }
    }

    fn exists_sql(self) -> &'static str {
        match self {
            Self::Todos => "select 1 from todos where id = ? and project_id = ?",
            Self::Scratchpads => "select 1 from scratchpads where id = ? and project_id = ?",
            Self::Sessions => "select 1 from sessions where id = ? and project_id = ?",
            Self::References => "select 1 from external_references where id = ? and project_id = ?",
            Self::Decisions => "select 1 from decisions where id = ? and project_id = ?",
        }
    }
}

/// Refuses unless record `id` of `table` is in the actor's project.
pub async fn require(
    db: &Database,
    table: Table,
    id: &str,
    actor: &ContextActor,
) -> AppResult<()> {
    let mut conn = db.read().acquire().await?;
    require_in(&mut conn, table, id, actor).await
}

/// Refuses unless record `id` of `table` is in the actor's project on `conn`.
pub async fn require_in(
    conn: &mut SqliteConnection,
    table: Table,
    id: &str,
    actor: &ContextActor,
) -> AppResult<()> {
    let found: Option<i64> = sqlx::query_scalar(table.exists_sql())
        .bind(id)
        .bind(&actor.project_id)
        .fetch_optional(&mut *conn)
        .await?;
    match found {
        Some(_) => Ok(()),
        None => Err(not_found(table)),
    }
}

fn not_found(table: Table) -> AppError {
    AppError::refused(format!("{} record not found in this project", table.name()))
}

/// Refuses an edit made from a stale read.
fn check_revision(actual: i64, expected: i64) -> AppResult<()> {
    if actual == expected {
        Ok(())
    } else {
        Err(conflict_revision(actual))
    }
}

fn conflict_revision(actual: i64) -> AppError {
    AppError::http(
        StatusCode::CONFLICT,
        format!(
            "Revision conflict: latest revision is {actual}; reload and preserve your draft before retrying"
        ),
    )
}

/// Verifies an atomic `where id = ? and project_id = ? and revision = ?` mutation
/// updated its target row, or surfaces whether the record disappeared or drifted.
async fn check_revision_write(
    tx: &mut SqliteConnection,
    table: Table,
    id: &str,
    actor: &ContextActor,
    rows_affected: u64,
    expected: Option<i64>,
) -> AppResult<()> {
    if rows_affected > 0 {
        return Ok(());
    }
    let query = match table {
        Table::Todos => "select revision from todos where id = ? and project_id = ?",
        Table::Scratchpads => "select revision from scratchpads where id = ? and project_id = ?",
        Table::References => {
            "select revision from external_references where id = ? and project_id = ?"
        }
        Table::Decisions | Table::Sessions => return Err(not_found(table)),
    };
    let actual: Option<i64> = sqlx::query_scalar(query)
        .bind(id)
        .bind(&actor.project_id)
        .fetch_optional(&mut *tx)
        .await?;
    match (actual, expected) {
        (Some(actual), Some(expected)) if actual != expected => Err(conflict_revision(actual)),
        _ => Err(not_found(table)),
    }
}

/// A page of a list: at most `limit` from `offset`.
#[derive(Clone, Copy, Debug)]
pub struct Paging {
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Serialize)]
pub struct Deleted {
    pub deleted: bool,
}

#[derive(Debug, Serialize)]
pub struct Attached {
    pub attached: bool,
}

fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

fn text_enum<T: serde::de::DeserializeOwned>(text: &str) -> AppResult<T> {
    Ok(serde_json::from_value(Value::String(text.to_owned()))?)
}

/// A text field as TypeScript's schema trimmed it, refused when blank.
fn trimmed(operation: &str, field: &str, text: String) -> AppResult<String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(invalid(operation, field, "must be at least 1 character"));
    }
    Ok(text.to_owned())
}

/// An argument the schema can't check, refused as the schema's checks are.
fn invalid(operation: &str, field: &str, problem: &str) -> AppError {
    AppError::refused(format!(
        "invalid arguments for {operation}: {field} {problem}"
    ))
}
