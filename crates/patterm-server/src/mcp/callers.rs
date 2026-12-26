//! Who an MCP call comes from, and which projects it may reach.
//!
//! An agent's helper presents its session's `mcp_identity`. A project agent
//! works only in its own project; the assistant and workspace routines reach
//! every user project; a bot reaches its own hidden project and the user
//! projects its settings name. A `project_id` an agent passes never widens
//! that. The one exception is a single thread the owner mentioned, which
//! `thread_for` lets two tools reach.

use patterm_protocol::bots::BotPurview;

use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::mentions::{self, Reach};

/// The agent session behind a call.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Caller {
    pub session_id: String,
    pub project_id: String,
    pub process_id: Option<String>,
    pub session_role: String,
    pub bot_id: Option<String>,
    pub harness: Option<String>,
    pub cwd: Option<String>,
    pub worktree_id: Option<String>,
    pub title: Option<String>,
    pub parent_process_id: Option<String>,
    pub project_path: Option<String>,
}

impl Caller {
    /// The running session holding `identity`. An unknown identity, or an
    /// exited agent's, is refused rather than treated as the owner.
    pub async fn resolve(db: &Database, identity: &str) -> AppResult<Self> {
        sqlx::query_as::<_, Self>(
            "select sessions.id as session_id, sessions.project_id, sessions.process_id,
                    sessions.session_role, sessions.bot_id, sessions.harness, sessions.cwd,
                    sessions.worktree_id, sessions.title, processes.parent_process_id,
                    projects.path as project_path
             from sessions
             left join processes on processes.id = sessions.process_id
             left join projects on projects.id = sessions.project_id
             where sessions.mcp_identity = ? and sessions.exited_at is null",
        )
        .bind(identity)
        .fetch_optional(db.read())
        .await?
        .ok_or_else(|| AppError::refused("Unknown or inactive agent identity"))
    }

    /// OpenCode's shared bridge listing its tools: a local OpenCode agent
    /// whose role isn't known, since one bridge serves every OpenCode agent
    /// in a directory. Role-specific tools stay off; its calls resolve the
    /// real session.
    pub fn opencode_bridge() -> Self {
        Self {
            session_id: String::new(),
            project_id: String::new(),
            process_id: None,
            session_role: String::new(),
            bot_id: None,
            harness: Some("opencode".to_owned()),
            cwd: None,
            worktree_id: None,
            title: None,
            parent_process_id: None,
            project_path: None,
        }
    }

    pub fn is_assistant(&self) -> bool {
        self.session_role == "assistant"
    }

    /// The assistant and workspace routine runs read across projects.
    pub fn has_workspace_scope(&self) -> bool {
        matches!(self.session_role.as_str(), "assistant" | "routine")
    }

    pub fn is_bot(&self) -> bool {
        self.session_role == "bot"
    }

    /// Whether the calling session runs inside a remote sandbox. Sandboxed
    /// callers are refused from silently spawning local children/processes or
    /// running host-local worktree, browser, or secret tools.
    pub async fn is_sandboxed(&self, db: &Database) -> AppResult<bool> {
        if self.session_id.is_empty() {
            return Ok(false);
        }
        Ok(matches!(
            crate::sandboxes::store::session_placement(db, &self.session_id).await?,
            Some((patterm_protocol::sandboxes::SessionPlacement::Sandbox, _))
        ))
    }

    /// Callers that name the project each call works in, rather than
    /// having one.
    pub fn picks_project(&self) -> bool {
        self.has_workspace_scope() || self.is_bot()
    }

    /// How `whoami` names the caller's role.
    pub fn role(&self) -> &'static str {
        match self.session_role.as_str() {
            "child" => "sub-agent",
            "assistant" => "assistant",
            _ => "orchestrator",
        }
    }

    /// The project a call works in. `explicit` is the `project_id` it
    /// passed, if any. `None` means a workspace caller that named none.
    pub async fn project_for(
        &self,
        db: &Database,
        explicit: Option<&str>,
    ) -> AppResult<Option<String>> {
        if self.has_workspace_scope() {
            return match explicit {
                Some(project_id) => workspace_project(db, project_id).await.map(Some),
                None => Ok(None),
            };
        }
        match explicit {
            Some(project_id) if project_id != self.project_id => {
                if self.is_bot() && self.purview_allows(db, project_id).await? {
                    Ok(Some(project_id.to_owned()))
                } else if self.is_bot() {
                    Err(AppError::refused("project is outside this bot's projects"))
                } else {
                    Err(AppError::refused(
                        "project is outside the current caller scope",
                    ))
                }
            }
            _ => Ok(Some(self.project_id.clone())),
        }
    }

    /// A process the caller names, refused when it is outside the
    /// caller's projects. Workspace callers reach any that exists.
    pub async fn process_for(&self, db: &Database, process_id: &str) -> AppResult<String> {
        // An ID written with this host's own name, as a peer's prompt
        // would, is local.
        let process_id = &crate::cross_host::local_process_id(db, process_id).await?;
        let project: Option<String> =
            sqlx::query_scalar("select project_id from processes where id = ?")
                .bind(process_id)
                .fetch_optional(db.read())
                .await?;
        match project {
            None if self.has_workspace_scope() => {
                Err(AppError::refused(format!("unknown process: {process_id}")))
            }
            Some(_) if self.has_workspace_scope() => Ok(process_id.to_owned()),
            Some(project) if self.reaches(db, &project).await? => Ok(process_id.to_owned()),
            _ => Err(AppError::refused(
                "process is outside the current caller scope",
            )),
        }
    }

    /// An agent the caller names to read or message: one `process_for`
    /// allows, or a thread of another project the owner opened to it
    /// (`mentions`). Only `get_conversation_output` and `send_message` use
    /// it; every other tool stays with `process_for`. The flag says the
    /// thread is a mentioned one.
    pub async fn thread_for(
        &self,
        db: &Database,
        process_id: &str,
        reach: Reach,
    ) -> AppResult<(String, bool)> {
        let refused = match self.process_for(db, process_id).await {
            Ok(process_id) => return Ok((process_id, false)),
            Err(error) => error,
        };
        match mentions::reach(db, &self.session_id, process_id, reach).await? {
            Some(process_id) => Ok((process_id, true)),
            None => Err(refused),
        }
    }

    /// A worktree the caller names, refused when it is outside the
    /// caller's projects. Workspace callers pass any ID through.
    pub async fn worktree_for(&self, db: &Database, worktree_id: &str) -> AppResult<String> {
        if self.has_workspace_scope() {
            return Ok(worktree_id.to_owned());
        }
        let project: Option<String> =
            sqlx::query_scalar("select project_id from worktrees where id = ?")
                .bind(worktree_id)
                .fetch_optional(db.read())
                .await?;
        match project {
            Some(project) if self.reaches(db, &project).await? => Ok(worktree_id.to_owned()),
            _ => Err(AppError::refused(
                "worktree is outside the current caller scope",
            )),
        }
    }

    /// Its own project, or one in a bot's purview.
    async fn reaches(&self, db: &Database, project_id: &str) -> AppResult<bool> {
        Ok(project_id == self.project_id || self.purview_allows(db, project_id).await?)
    }

    /// Whether this bot's settings name `project_id`, a user project.
    pub async fn purview_allows(&self, db: &Database, project_id: &str) -> AppResult<bool> {
        let Some(bot_id) = self.bot_id.as_deref().filter(|_| self.is_bot()) else {
            return Ok(false);
        };
        Ok(is_user_project(db, project_id).await?
            && bot_purview(db, bot_id).await?.allows(project_id))
    }
}

/// Whether `project_id` is one of the owner's projects, not a bot's.
pub async fn is_user_project(db: &Database, project_id: &str) -> AppResult<bool> {
    let kind: Option<String> = sqlx::query_scalar("select kind from projects where id = ?")
        .bind(project_id)
        .fetch_optional(db.read())
        .await?;
    Ok(matches!(kind.as_deref(), Some("workspace" | "personal")))
}

/// A user project a workspace caller names: it must exist and not be a
/// bot's hidden one.
async fn workspace_project(db: &Database, project_id: &str) -> AppResult<String> {
    let kind: Option<String> = sqlx::query_scalar("select kind from projects where id = ?")
        .bind(project_id)
        .fetch_optional(db.read())
        .await?;
    match kind.as_deref() {
        None => Err(AppError::refused(format!("unknown project: {project_id}"))),
        Some("workspace" | "personal") => Ok(project_id.to_owned()),
        Some(_) => Err(AppError::refused("project is not a workspace project")),
    }
}

/// A bot's purview, or none when it isn't configured. A bot that was
/// deleted keeps none.
pub async fn bot_purview(db: &Database, bot_id: &str) -> AppResult<BotPurview> {
    Ok(crate::bots::settings::bot(db, bot_id)
        .await?
        .map(|bot| bot.purview)
        .unwrap_or_default())
}
