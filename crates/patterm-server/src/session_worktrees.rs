//! The worktrees an agent session works in: its own working directory
//! (`sessions.worktree_id`) first, then up to ten more it links. Linked
//! worktrees are listed with the session, and diffs default to its first.

use axum::http::StatusCode;
use serde::Serialize;
use serde_json::json;
use sqlx::SqliteConnection;

pub use crate::context::ContextActor;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::time::now_iso;
use crate::timeline::{Actor, ActorKind, TimelineEvent};

const MAX_LINKED: i64 = 10;

#[derive(Debug, Serialize)]
pub struct Attachment {
    pub attached: bool,
}

/// One of a session's worktrees, as `session_context` lists them.
#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct SessionWorktree {
    pub id: String,
    pub branch: Option<String>,
    pub worktree_path: String,
    pub repo_path: String,
    pub linked_at: Option<String>,
    pub own: bool,
}

fn refused(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message)
}

/// Links a worktree to a session; linking it again changes nothing.
pub async fn attach(
    db: &Database,
    actor: &ContextActor,
    worktree_id: &str,
    session_id: &str,
) -> AppResult<Attachment> {
    let mut tx = db.begin().await?;
    let own = scoped_in(&mut tx, actor, worktree_id, session_id).await?;
    let linked: Option<i64> = sqlx::query_scalar(
        "select 1 from session_worktrees where session_id = ? and worktree_id = ?",
    )
    .bind(session_id)
    .bind(worktree_id)
    .fetch_optional(&mut *tx)
    .await?;
    if own || linked.is_some() {
        return Ok(Attachment { attached: true });
    }
    let count: i64 =
        sqlx::query_scalar("select count(*) from session_worktrees where session_id = ?")
            .bind(session_id)
            .fetch_one(&mut *tx)
            .await?;
    if count >= MAX_LINKED {
        return Err(refused(format!(
            "A session can link at most {MAX_LINKED} worktrees; detach one first."
        )));
    }
    sqlx::query(
        "insert into session_worktrees (session_id, worktree_id, created_at) values (?, ?, ?)",
    )
    .bind(session_id)
    .bind(worktree_id)
    .bind(now_iso())
    .execute(&mut *tx)
    .await?;
    changed_in(&mut tx, actor, worktree_id, session_id, false).await?;
    tx.commit().await?;
    Ok(Attachment { attached: true })
}

/// Unlinks a worktree. A session's own working directory stays.
pub async fn detach(
    db: &Database,
    actor: &ContextActor,
    worktree_id: &str,
    session_id: &str,
) -> AppResult<Attachment> {
    let mut tx = db.begin().await?;
    if scoped_in(&mut tx, actor, worktree_id, session_id).await? {
        return Err(refused(
            "This worktree is the session's own working directory and cannot be detached",
        ));
    }
    let removed =
        sqlx::query("delete from session_worktrees where session_id = ? and worktree_id = ?")
            .bind(session_id)
            .bind(worktree_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    if removed > 0 {
        changed_in(&mut tx, actor, worktree_id, session_id, true).await?;
    }
    tx.commit().await?;
    Ok(Attachment { attached: false })
}

/// Links a worktree an agent just created or linked to its session. The
/// worktree exists either way, so a failed link, such as a full session,
/// comes back as a warning.
pub async fn link_agent_worktree(
    db: &Database,
    session_id: &str,
    project_id: &str,
    worktree_id: &str,
) -> AppResult<serde_json::Value> {
    let actor = ContextActor {
        project_id: project_id.to_owned(),
        session_id: Some(session_id.to_owned()),
        actor_id: session_id.to_owned(),
    };
    Ok(match attach(db, &actor, worktree_id, session_id).await {
        Ok(_) => json!({ "attached": true }),
        Err(error) if error.status_code().is_client_error() => json!({
            "attached": false,
            "warning": format!("The worktree was not linked to your session: {}", error),
        }),
        Err(error) => return Err(error),
    })
}

impl From<SessionWorktree> for patterm_protocol::context::SessionWorktree {
    fn from(row: SessionWorktree) -> Self {
        Self {
            id: row.id,
            branch: row.branch,
            worktree_path: row.worktree_path,
            repo_path: row.repo_path,
            linked_at: row.linked_at,
            own: row.own,
        }
    }
}

/// The session's own worktree first, then the ones it linked, oldest first.
pub async fn list(db: &Database, session_id: &str) -> AppResult<Vec<SessionWorktree>> {
    let own = sqlx::query_as::<_, SessionWorktree>(
        "select w.id, w.branch, w.worktree_path, w.repo_path, null as linked_at, 1 as own
         from sessions s join worktrees w on w.id = s.worktree_id and w.project_id = s.project_id
         where s.id = ?",
    )
    .bind(session_id)
    .fetch_optional(db.read())
    .await?;
    let linked = sqlx::query_as::<_, SessionWorktree>(
        "select w.id, w.branch, w.worktree_path, w.repo_path, a.created_at as linked_at, 0 as own
         from session_worktrees a
         join worktrees w on w.id = a.worktree_id
         join sessions s on s.id = a.session_id and s.project_id = w.project_id
         where a.session_id = ? order by a.created_at, a.rowid",
    )
    .bind(session_id)
    .fetch_all(db.read())
    .await?;
    let own_id = own.as_ref().map(|own| own.id.clone());
    Ok(own
        .into_iter()
        .chain(
            linked
                .into_iter()
                .filter(|row| Some(&row.id) != own_id.as_ref()),
        )
        .collect())
}

/// The worktree diffs read when an agent names none.
pub async fn default_worktree_id(
    db: &Database,
    session_id: Option<&str>,
) -> AppResult<String> {
    let Some(session_id) = session_id else {
        return Err(refused("worktree_id is required for owner requests"));
    };
    list(db, session_id)
        .await?
        .into_iter()
        .next()
        .map(|worktree| worktree.id)
        .ok_or_else(|| {
            refused(
                "This session has no worktree. Pass worktree_id, or link one with worktree_attach.",
            )
        })
}

/// Both records must be in the actor's project. True when the worktree is
/// the session's own.
async fn scoped_in(
    tx: &mut SqliteConnection,
    actor: &ContextActor,
    worktree_id: &str,
    session_id: &str,
) -> AppResult<bool> {
    let worktree: Option<i64> =
        sqlx::query_scalar("select 1 from worktrees where id = ? and project_id = ?")
            .bind(worktree_id)
            .bind(&actor.project_id)
            .fetch_optional(&mut *tx)
            .await?;
    if worktree.is_none() {
        return Err(refused("worktrees record not found in this project"));
    }
    let session: Option<Option<String>> =
        sqlx::query_scalar("select worktree_id from sessions where id = ? and project_id = ?")
            .bind(session_id)
            .bind(&actor.project_id)
            .fetch_optional(&mut *tx)
            .await?;
    match session {
        None => Err(refused("sessions record not found in this project")),
        Some(own) => Ok(own.as_deref() == Some(worktree_id)),
    }
}

async fn changed_in(
    tx: &mut SqliteConnection,
    actor: &ContextActor,
    worktree_id: &str,
    session_id: &str,
    removed: bool,
) -> AppResult<()> {
    let kind = if actor.actor_id == "user" {
        ActorKind::User
    } else {
        ActorKind::Agent
    };
    TimelineEvent {
        event_type: "worktree.attachment_changed",
        project_id: Some(&actor.project_id),
        session_id: actor.session_id.as_deref(),
        process_id: None,
        actor: &Actor {
            kind,
            id: (kind == ActorKind::Agent).then(|| actor.actor_id.clone()),
        },
        metadata: json!({ "worktree_id": worktree_id, "session_id": session_id, "removed": removed }),
    }
    .append_in(tx)
    .await?;
    Ok(())
}
