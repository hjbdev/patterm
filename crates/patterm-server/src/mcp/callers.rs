//! Who an MCP call comes from, and which projects it may reach.
//!
//! An agent's helper presents its session's `mcp_identity`. A project agent
//! works only in its own project; the assistant and workspace routines reach
//! every user project; a bot reaches its own hidden project and the user
//! projects its settings name. A `project_id` an agent passes never widens
//! that.

use laravel::db;
use serde::Deserialize;

use super::registry::refused;
use crate::database::APP_READ;

/// The agent session behind a call.
#[derive(Clone, Debug, db::FromRow)]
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
    pub async fn resolve(identity: &str) -> laravel::Result<Self> {
        db::connection(APP_READ)?
            .query(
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
            .select_one_as::<Self>()
            .await?
            .ok_or_else(|| refused("Unknown or inactive agent identity"))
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
    pub async fn project_for(&self, explicit: Option<&str>) -> laravel::Result<Option<String>> {
        if self.has_workspace_scope() {
            return match explicit {
                Some(project_id) => workspace_project(project_id).await.map(Some),
                None => Ok(None),
            };
        }
        match explicit {
            Some(project_id) if project_id != self.project_id => {
                if self.is_bot() && self.purview_allows(project_id).await? {
                    Ok(Some(project_id.to_owned()))
                } else if self.is_bot() {
                    Err(refused("project is outside this bot's projects"))
                } else {
                    Err(refused("project is outside the current caller scope"))
                }
            }
            _ => Ok(Some(self.project_id.clone())),
        }
    }

    /// A process the caller names, refused when it is outside the
    /// caller's projects. Workspace callers reach any that exists.
    pub async fn process_for(&self, process_id: &str) -> laravel::Result<String> {
        // An ID written with this host's own name, as a peer's prompt
        // would, is local.
        let process_id = &crate::cross_host::local_process_id(process_id).await?;
        let project: Option<String> = db::connection(APP_READ)?
            .query("select project_id from processes where id = ?")
            .bind(process_id)
            .scalar()
            .await?;
        match project {
            None if self.has_workspace_scope() => {
                Err(refused(format!("unknown process: {process_id}")))
            }
            Some(_) if self.has_workspace_scope() => Ok(process_id.to_owned()),
            Some(project) if self.reaches(&project).await? => Ok(process_id.to_owned()),
            _ => Err(refused("process is outside the current caller scope")),
        }
    }

    /// A worktree the caller names, refused when it is outside the
    /// caller's projects. Workspace callers pass any ID through.
    pub async fn worktree_for(&self, worktree_id: &str) -> laravel::Result<String> {
        if self.has_workspace_scope() {
            return Ok(worktree_id.to_owned());
        }
        let project: Option<String> = db::connection(APP_READ)?
            .query("select project_id from worktrees where id = ?")
            .bind(worktree_id)
            .scalar()
            .await?;
        match project {
            Some(project) if self.reaches(&project).await? => Ok(worktree_id.to_owned()),
            _ => Err(refused("worktree is outside the current caller scope")),
        }
    }

    /// Its own project, or one in a bot's purview.
    async fn reaches(&self, project_id: &str) -> laravel::Result<bool> {
        Ok(project_id == self.project_id || self.purview_allows(project_id).await?)
    }

    /// Whether this bot's settings name `project_id`, a user project.
    pub async fn purview_allows(&self, project_id: &str) -> laravel::Result<bool> {
        let Some(bot_id) = self.bot_id.as_deref().filter(|_| self.is_bot()) else {
            return Ok(false);
        };
        Ok(is_user_project(project_id).await? && bot_purview(bot_id).await?.allows(project_id))
    }
}

/// Whether `project_id` is one of the owner's projects, not a bot's.
pub async fn is_user_project(project_id: &str) -> laravel::Result<bool> {
    let kind: Option<String> = db::connection(APP_READ)?
        .query("select kind from projects where id = ?")
        .bind(project_id)
        .scalar()
        .await?;
    Ok(matches!(kind.as_deref(), Some("workspace" | "personal")))
}

/// A user project a workspace caller names: it must exist and not be a
/// bot's hidden one.
async fn workspace_project(project_id: &str) -> laravel::Result<String> {
    let kind: Option<String> = db::connection(APP_READ)?
        .query("select kind from projects where id = ?")
        .bind(project_id)
        .scalar()
        .await?;
    match kind.as_deref() {
        None => Err(refused(format!("unknown project: {project_id}"))),
        Some("workspace" | "personal") => Ok(project_id.to_owned()),
        Some(_) => Err(refused("project is not a workspace project")),
    }
}

/// The user projects a bot reaches beyond its own.
#[derive(Debug, Default, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Purview {
    #[default]
    None,
    All,
    Projects {
        #[serde(rename = "projectIds")]
        project_ids: Vec<String>,
    },
}

impl Purview {
    pub fn allows(&self, project_id: &str) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Projects { project_ids } => project_ids.iter().any(|id| id == project_id),
        }
    }
}

/// The part of the bot settings (`bots.v1`) that scopes a bot's calls.
#[derive(Default, Deserialize)]
struct BotSettings {
    #[serde(default)]
    bots: Vec<Bot>,
}

#[derive(Deserialize)]
struct Bot {
    id: String,
    #[serde(default)]
    purview: Purview,
}

/// A bot's purview, or none when it isn't configured or the stored settings
/// don't read.
pub async fn bot_purview(bot_id: &str) -> laravel::Result<Purview> {
    let stored: Option<String> = db::connection(APP_READ)?
        .query("select value from settings where key = 'bots.v1'")
        .scalar()
        .await?;
    let settings = stored.map_or_else(BotSettings::default, |json| {
        serde_json::from_str(&json).unwrap_or_else(|error| {
            tracing::warn!(%error, "the stored bot settings no longer read; bots reach no projects");
            BotSettings::default()
        })
    });
    Ok(settings
        .bots
        .into_iter()
        .find(|bot| bot.id == bot_id)
        .map(|bot| bot.purview)
        .unwrap_or_default())
}
