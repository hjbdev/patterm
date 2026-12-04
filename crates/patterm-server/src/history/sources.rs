//! History sources, kept in app.db's `conversation_import_sources`, and the
//! rest of what an import needs from app.db.

use laravel::db;
use patterm_history::{
    ImportInputs, LinkContext, LinkProject, LinkSession, LinkWorktree, Provider, SessionState,
    Source, SourceKind,
};
use serde::Serialize;

use crate::database::{APP, APP_READ};

#[derive(db::FromRow)]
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
pub async fn enable_defaults(sources: &[Source]) -> laravel::Result<()> {
    let now = crate::time::now_iso();
    for source in sources {
        db::connection(APP)?
            .query(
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
            .statement()
            .await?;
    }
    Ok(())
}

async fn rows(filter: &str) -> laravel::Result<Vec<Row>> {
    let rows = db::connection(APP_READ)?
        .query(db::sqlx::AssertSqlSafe(format!(
            "select id, provider, source_kind, path, enabled, watch_enabled
             from conversation_import_sources {filter} order by provider, path"
        )))
        .select_as::<Row>()
        .await?;
    Ok(rows)
}

/// Sources enabled for import.
pub async fn enabled() -> laravel::Result<Vec<Source>> {
    Ok(rows("where enabled = 1")
        .await?
        .iter()
        .filter_map(Row::source)
        .collect())
}

/// Sources enabled for import and watching.
pub async fn watched() -> laravel::Result<Vec<Source>> {
    Ok(rows("where enabled = 1 and watch_enabled = 1")
        .await?
        .iter()
        .filter_map(Row::source)
        .collect())
}

/// Every configured source, for the history settings.
pub async fn list() -> laravel::Result<Vec<Listed>> {
    Ok(rows("")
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

#[derive(db::FromRow)]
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

#[derive(db::FromRow)]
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
pub async fn import_inputs(secrets: &[String]) -> laravel::Result<ImportInputs> {
    let connection = db::connection(APP_READ)?;
    let sessions = connection
        .query(
            "select id, project_id, process_id, worktree_id, harness, resume_id, cwd, started_at, exited_at
             from sessions order by started_at",
        )
        .select_as::<SessionRow>()
        .await?;
    let worktrees = connection
        .query("select id, project_id, worktree_path, repo_path, created_at from worktrees")
        .select_as::<WorktreeRow>()
        .await?;
    let projects: Vec<(String, String)> = connection
        .query("select id, path from projects")
        .select_as()
        .await?;
    Ok(ImportInputs {
        sources: enabled().await?,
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
pub async fn session_states(project_id: &str) -> laravel::Result<Vec<SessionState>> {
    let rows: Vec<(String, String, Option<String>)> = db::connection(APP_READ)?
        .query("select id, session_role, exited_at from sessions where project_id = ?")
        .bind(project_id)
        .select_as()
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

/// The CLI a project's session runs, for its images.
pub async fn session_harness(
    project_id: &str,
    session_id: &str,
) -> laravel::Result<Option<String>> {
    let harness: Option<Option<String>> = db::connection(APP_READ)?
        .query("select harness from sessions where id = ? and project_id = ?")
        .bind(session_id)
        .bind(project_id)
        .scalar()
        .await?;
    Ok(harness.flatten())
}
