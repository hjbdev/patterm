//! The worktrees an agent session works in: its own working directory
//! (`sessions.worktree_id`) first, then up to ten more it links. Linked
//! worktrees are listed with the session, and diffs default to its first.

use laravel::db;
use serde::Serialize;
use serde_json::json;

use crate::database::{APP, APP_READ};
use crate::mcp::callers::is_user_project;
use crate::mcp::{Caller, refused};
use crate::time::now_iso;
use crate::timeline::{Actor, ActorKind, TimelineEvent};

const MAX_LINKED: i64 = 10;

/// Who changes a session's links, and in which project.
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
    pub async fn of(caller: &Caller, project_id: Option<&str>) -> laravel::Result<Self> {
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
                Some(project_id) if is_user_project(project_id).await? => Ok(unlinked(project_id)),
                _ => Err(refused(format!("{who} must pass a workspace project_id"))),
            };
        }
        match project_id {
            Some(project_id) if project_id != caller.project_id && caller.is_bot() => {
                if caller.purview_allows(project_id).await? {
                    Ok(unlinked(project_id))
                } else {
                    Err(refused("Project is outside this bot's projects"))
                }
            }
            Some(project_id) if project_id != caller.project_id => {
                Err(refused("Project is outside the caller scope"))
            }
            _ => Ok(Self {
                project_id: caller.project_id.clone(),
                session_id: Some(caller.session_id.clone()),
                actor_id: caller.session_id.clone(),
            }),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Attachment {
    pub attached: bool,
}

/// One of a session's worktrees, as `session_context` lists them.
#[derive(Clone, Debug, Serialize, db::FromRow)]
pub struct SessionWorktree {
    pub id: String,
    pub branch: Option<String>,
    pub worktree_path: String,
    pub repo_path: String,
    pub linked_at: Option<String>,
    pub own: bool,
}

/// Links a worktree to a session; linking it again changes nothing.
pub async fn attach(
    actor: &ContextActor,
    worktree_id: &str,
    session_id: &str,
) -> laravel::Result<Attachment> {
    db::transaction(async |_| {
        let own = scoped(actor, worktree_id, session_id).await?;
        let linked: Option<i64> = db::connection(APP)?
            .query("select 1 from session_worktrees where session_id = ? and worktree_id = ?")
            .bind(session_id)
            .bind(worktree_id)
            .scalar()
            .await?;
        if own || linked.is_some() {
            return Ok(Attachment { attached: true });
        }
        let count: i64 = db::connection(APP)?
            .query("select count(*) from session_worktrees where session_id = ?")
            .bind(session_id)
            .scalar()
            .await?
            .unwrap_or(0);
        if count >= MAX_LINKED {
            return Err(refused(format!(
                "A session can link at most {MAX_LINKED} worktrees; detach one first."
            )));
        }
        db::connection(APP)?
            .query("insert into session_worktrees (session_id, worktree_id, created_at) values (?, ?, ?)")
            .bind(session_id)
            .bind(worktree_id)
            .bind(now_iso())
            .statement()
            .await?;
        changed(actor, worktree_id, session_id, false).await?;
        Ok(Attachment { attached: true })
    })
    .await
}

/// Unlinks a worktree. A session's own working directory stays.
pub async fn detach(
    actor: &ContextActor,
    worktree_id: &str,
    session_id: &str,
) -> laravel::Result<Attachment> {
    db::transaction(async |_| {
        if scoped(actor, worktree_id, session_id).await? {
            return Err(refused(
                "This worktree is the session's own working directory and cannot be detached",
            ));
        }
        let removed = db::connection(APP)?
            .query("delete from session_worktrees where session_id = ? and worktree_id = ?")
            .bind(session_id)
            .bind(worktree_id)
            .statement()
            .await?
            .rows_affected();
        if removed > 0 {
            changed(actor, worktree_id, session_id, true).await?;
        }
        Ok(Attachment { attached: false })
    })
    .await
}

/// Links a worktree an agent just created or linked to its session. The
/// worktree exists either way, so a failed link, such as a full session,
/// comes back as a warning.
pub async fn link_agent_worktree(
    session_id: &str,
    project_id: &str,
    worktree_id: &str,
) -> laravel::Result<serde_json::Value> {
    let actor = ContextActor {
        project_id: project_id.to_owned(),
        session_id: Some(session_id.to_owned()),
        actor_id: session_id.to_owned(),
    };
    Ok(match attach(&actor, worktree_id, session_id).await {
        Ok(_) => json!({ "attached": true }),
        Err(error) if error.status().is_client_error() => json!({
            "attached": false,
            "warning": format!("The worktree was not linked to your session: {}", error),
        }),
        Err(error) => return Err(error),
    })
}

/// The session's own worktree first, then the ones it linked, oldest first.
pub async fn list(session_id: &str) -> laravel::Result<Vec<SessionWorktree>> {
    let own = db::connection(APP_READ)?
        .query(
            "select w.id, w.branch, w.worktree_path, w.repo_path, null as linked_at, 1 as own
             from sessions s join worktrees w on w.id = s.worktree_id and w.project_id = s.project_id
             where s.id = ?",
        )
        .bind(session_id)
        .select_one_as::<SessionWorktree>()
        .await?;
    let linked = db::connection(APP_READ)?
        .query(
            "select w.id, w.branch, w.worktree_path, w.repo_path, a.created_at as linked_at, 0 as own
             from session_worktrees a
             join worktrees w on w.id = a.worktree_id
             join sessions s on s.id = a.session_id and s.project_id = w.project_id
             where a.session_id = ? order by a.created_at, a.rowid",
        )
        .bind(session_id)
        .select_as::<SessionWorktree>()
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
pub async fn default_worktree_id(session_id: Option<&str>) -> laravel::Result<String> {
    let Some(session_id) = session_id else {
        return Err(refused("worktree_id is required for owner requests"));
    };
    list(session_id)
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

/// The session must be in the actor's project.
pub async fn require_session(actor: &ContextActor, session_id: &str) -> laravel::Result<()> {
    let found: Option<i64> = db::connection(APP_READ)?
        .query("select 1 from sessions where id = ? and project_id = ?")
        .bind(session_id)
        .bind(&actor.project_id)
        .scalar()
        .await?;
    match found {
        Some(_) => Ok(()),
        None => Err(refused("sessions record not found in this project")),
    }
}

/// Both records must be in the actor's project. True when the worktree is
/// the session's own.
async fn scoped(
    actor: &ContextActor,
    worktree_id: &str,
    session_id: &str,
) -> laravel::Result<bool> {
    let worktree: Option<i64> = db::connection(APP)?
        .query("select 1 from worktrees where id = ? and project_id = ?")
        .bind(worktree_id)
        .bind(&actor.project_id)
        .scalar()
        .await?;
    if worktree.is_none() {
        return Err(refused("worktrees record not found in this project"));
    }
    let session: Option<Option<String>> = db::connection(APP)?
        .query("select worktree_id from sessions where id = ? and project_id = ?")
        .bind(session_id)
        .bind(&actor.project_id)
        .scalar()
        .await?;
    match session {
        None => Err(refused("sessions record not found in this project")),
        Some(own) => Ok(own.as_deref() == Some(worktree_id)),
    }
}

async fn changed(
    actor: &ContextActor,
    worktree_id: &str,
    session_id: &str,
    removed: bool,
) -> laravel::Result<()> {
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
    .append()
    .await?;
    Ok(())
}
