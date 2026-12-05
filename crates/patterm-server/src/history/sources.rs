//! History sources, kept in app.db's `conversation_import_sources`, and the
//! rest of what an import needs from app.db.

use patterm_history::{
    ImportInputs, LinkContext, LinkProject, LinkSession, LinkWorktree, ParentLink, Provider,
    ResumedConversation, SessionState, Source, SourceKind,
};
use serde::Serialize;

use crate::database::Database;
use crate::error::AppResult;

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    provider: String,
    source_kind: String,
    path: String,
    enabled: i64,
    watch_enabled: i64,
}

/// A source as `history_sources` lists it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    pub provider: Provider,
    pub source_kind: SourceKind,
    pub path: String,
    pub exists: bool,
    pub enabled: bool,
    #[serde(rename = "watch_enabled")]
    pub watch_enabled: bool,
}

impl Row {
    fn source(&self) -> Option<Source> {
        Some(Source {
            id: Some(self.id.clone()),
            provider: provider(&self.provider)?,
            kind: kind(&self.source_kind)?,
            path: self.path.clone(),
        })
    }
}

fn provider(name: &str) -> Option<Provider> {
    serde_json::from_value(serde_json::Value::String(name.to_owned())).ok()
}

fn kind(name: &str) -> Option<SourceKind> {
    serde_json::from_value(serde_json::Value::String(name.to_owned())).ok()
}

/// Saves every CLI's default location as an imported, watched source,
/// including one the owner turned off before history became automatic. A
/// location that doesn't exist yet is watched from its nearest parent.
pub async fn enable_defaults(db: &Database, sources: &[Source]) -> AppResult<()> {
    let now = crate::time::now_iso();
    for source in sources {
        sqlx::query(
            "insert into conversation_import_sources
               (id, provider, source_kind, path, enabled, watch_enabled, created_at, updated_at)
             values (?, ?, ?, ?, 1, 1, ?, ?)
             on conflict (provider, path) do update set source_kind = excluded.source_kind,
               enabled = 1, watch_enabled = 1, updated_at = excluded.updated_at",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(source.provider.as_str())
        .bind(source.kind.as_str())
        .bind(&source.path)
        .bind(&now)
        .bind(&now)
        .execute(db.write())
        .await?;
    }
    Ok(())
}

enum Scope {
    All,
    Enabled,
    Watched,
}

macro_rules! select_sources {
    ($filter:literal) => {
        concat!(
            "select id, provider, source_kind, path, enabled, watch_enabled
             from conversation_import_sources ",
            $filter,
            " order by provider, path"
        )
    };
}

async fn rows(db: &Database, scope: Scope) -> AppResult<Vec<Row>> {
    let sql = match scope {
        Scope::All => select_sources!(""),
        Scope::Enabled => select_sources!("where enabled = 1"),
        Scope::Watched => select_sources!("where enabled = 1 and watch_enabled = 1"),
    };
    Ok(sqlx::query_as(sql).fetch_all(db.read()).await?)
}

/// Sources enabled for import.
pub async fn enabled(db: &Database) -> AppResult<Vec<Source>> {
    Ok(rows(db, Scope::Enabled)
        .await?
        .iter()
        .filter_map(Row::source)
        .collect())
}

/// Sources enabled for import and watching.
pub async fn watched(db: &Database) -> AppResult<Vec<Source>> {
    Ok(rows(db, Scope::Watched)
        .await?
        .iter()
        .filter_map(Row::source)
        .collect())
}

/// Every configured source, for the history settings.
pub async fn list(db: &Database) -> AppResult<Vec<Listed>> {
    Ok(rows(db, Scope::All)
        .await?
        .into_iter()
        .filter_map(|row| {
            let source = row.source()?;
            Some(Listed {
                exists: source.exists(),
                provider: source.provider,
                source_kind: source.kind,
                path: source.path,
                enabled: row.enabled == 1,
                watch_enabled: row.watch_enabled == 1,
            })
        })
        .collect())
}

#[derive(sqlx::FromRow)]
struct SessionRow {
    id: String,
    project_id: String,
    process_id: Option<String>,
    worktree_id: Option<String>,
    harness: Option<String>,
    resume_id: Option<String>,
    cwd: Option<String>,
    started_at: String,
    exited_at: Option<String>,
}

#[derive(sqlx::FromRow)]
struct WorktreeRow {
    id: String,
    project_id: String,
    worktree_path: String,
    repo_path: Option<String>,
    created_at: String,
}

/// What an import reads from app.db. The link context carries the native
/// resume ID and worktrees each session recorded, and `secrets` the vault's
/// known values, which every import path masks in transcript text.
pub async fn import_inputs(db: &Database, secrets: &[String]) -> AppResult<ImportInputs> {
    let sessions: Vec<SessionRow> = sqlx::query_as(
        "select id, project_id, process_id, worktree_id, harness, resume_id, cwd, started_at, exited_at
         from sessions order by started_at",
    )
    .fetch_all(db.read())
    .await?;
    let worktrees: Vec<WorktreeRow> =
        sqlx::query_as("select id, project_id, worktree_path, repo_path, created_at from worktrees")
            .fetch_all(db.read())
            .await?;
    let projects: Vec<(String, String)> = sqlx::query_as("select id, path from projects")
        .fetch_all(db.read())
        .await?;
    Ok(ImportInputs {
        sources: enabled(db).await?,
        link: LinkContext {
            sessions: sessions
                .into_iter()
                .map(|row| LinkSession {
                    id: row.id,
                    project_id: row.project_id,
                    process_id: row.process_id,
                    worktree_id: row.worktree_id,
                    harness: row.harness,
                    resume_id: row.resume_id,
                    cwd: row.cwd,
                    started_at: row.started_at,
                    exited_at: row.exited_at,
                })
                .collect(),
            worktrees: worktrees
                .into_iter()
                .map(|row| LinkWorktree {
                    id: row.id,
                    project_id: row.project_id,
                    worktree_path: row.worktree_path,
                    repo_path: row.repo_path,
                    created_at: row.created_at,
                })
                .collect(),
            projects: projects
                .into_iter()
                .map(|(id, path)| LinkProject { id, path })
                .collect(),
        },
        secrets: secrets.to_vec(),
    })
}

/// A project's sessions, for the resumable overlay.
pub async fn session_states(db: &Database, project_id: &str) -> AppResult<Vec<SessionState>> {
    let rows: Vec<(String, String, Option<String>)> =
        sqlx::query_as("select id, session_role, exited_at from sessions where project_id = ?")
            .bind(project_id)
            .fetch_all(db.read())
            .await?;
    Ok(rows
        .into_iter()
        .map(|(id, role, exited_at)| SessionState {
            id,
            role,
            exited_at,
        })
        .collect())
}

/// Parent/child native conversation links in `project_id`, for family nesting.
pub async fn parent_links(db: &Database, project_id: &str) -> AppResult<Vec<ParentLink>> {
    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "select child.harness, child.resume_id, parent.harness, parent.resume_id
         from sessions child
         join processes on processes.id = child.process_id
         join sessions parent on parent.process_id = processes.parent_process_id
         where child.project_id = ?
           and child.harness is not null and child.resume_id is not null
           and parent.harness is not null and parent.resume_id is not null",
    )
    .bind(project_id)
    .fetch_all(db.read())
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(provider, resume_id, parent_provider, parent_resume_id)| ParentLink {
                provider,
                resume_id,
                parent_provider,
                parent_resume_id,
            },
        )
        .collect())
}

/// The CLI and native conversation ID a project's session resumed, for its images.
pub async fn resumed_conversation(
    db: &Database,
    project_id: &str,
    session_id: &str,
) -> AppResult<ResumedConversation> {
    let row: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("select harness, resume_id from sessions where id = ? and project_id = ?")
            .bind(session_id)
            .bind(project_id)
            .fetch_optional(db.read())
            .await?;
    Ok(match row {
        Some((provider, resume_id)) => ResumedConversation {
            provider,
            resume_id,
        },
        None => ResumedConversation::default(),
    })
}
