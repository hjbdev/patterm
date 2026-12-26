//! Projects: the Personal project, and the owner's list, create, rename and
//! remove.

mod fence;
pub mod logo;

use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::projects::{CreatedProject, NewProject, Project, ProjectKind, ProjectName};
use patterm_protocol::settings::AppearanceSettings;
use serde_json::json;
use sqlx::SqliteConnection;

pub use fence::{Closed, Entry, LaunchFence};

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::paths::{self, utf8};
use crate::timeline::{Actor, TimelineEvent};

pub const PERSONAL_PROJECT_ID: &str = "project_personal";

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    name: String,
    path: String,
    logo: Option<String>,
    kind: String,
    snoozed_until: Option<String>,
}

impl From<Row> for Project {
    fn from(row: Row) -> Self {
        Self {
            kind: match row.kind.as_str() {
                "personal" => ProjectKind::Personal,
                "assistant" => ProjectKind::Assistant,
                "bots" => ProjectKind::Bots,
                _ => ProjectKind::Workspace,
            },
            id: row.id,
            name: row.name,
            path: row.path,
            logo: row.logo,
            snoozed_until: row.snoozed_until,
            host: None,
        }
    }
}

/// Creates the Personal project, or points it at this data directory. Its
/// folder is `<data>/personal`, and Claude finds sessions to resume by
/// folder, so it moves only with the data directory.
pub async fn ensure_personal_project(db: &Database, data_dir: &Path) -> AppResult<()> {
    let folder = data_dir.join("personal");
    patterm_platform::fs::create_private_dir(&folder)?;
    let now = crate::time::now_iso();
    sqlx::query(
        "insert into projects (id, name, path, kind, created_at, updated_at)
         values (?, 'Personal', ?, 'personal', ?, ?)
         on conflict(id) do update set path = excluded.path, kind = 'personal'",
    )
    .bind(PERSONAL_PROJECT_ID)
    .bind(utf8(&folder)?)
    .bind(&now)
    .bind(&now)
    .execute(db.write())
    .await?;
    Ok(())
}

/// The owner's projects, Personal first, then oldest first. Personal is
/// listed when the owner turned it on, when it's the only project, or while
/// a process runs there.
pub async fn list(db: &Database) -> AppResult<Vec<Project>> {
    let show_personal = crate::settings::read::<AppearanceSettings>(db)
        .await?
        .personal_project;
    let rows = sqlx::query_as::<_, Row>(
        "select id, name, path, logo, kind, snoozed_until from projects
         where kind in ('workspace', 'personal')
           and (kind <> 'personal' or ?
                or not exists (select 1 from projects workspaces where workspaces.kind = 'workspace')
                or exists (select 1 from processes where processes.project_id = projects.id
                             and processes.status = 'running'))
         order by kind = 'personal' desc, created_at asc",
    )
    .bind(show_personal)
    .fetch_all(db.read())
    .await?;
    Ok(rows.into_iter().map(Project::from).collect())
}

/// Hidden assistant and bot projects included in workbench snapshots.
pub async fn list_hidden(db: &Database) -> AppResult<Vec<Project>> {
    let rows = sqlx::query_as::<_, Row>(
        "select id, name, path, logo, kind, snoozed_until from projects
         where kind in ('assistant', 'bots')
         order by kind = 'assistant' desc, created_at asc",
    )
    .fetch_all(db.read())
    .await?;
    Ok(rows.into_iter().map(Project::from).collect())
}

/// Each project's context revision, by ID.
pub async fn context_revisions(db: &Database) -> AppResult<std::collections::HashMap<String, i64>> {
    let rows: Vec<(String, i64)> = sqlx::query_as("select id, context_revision from projects")
        .fetch_all(db.read())
        .await?;
    Ok(rows.into_iter().collect())
}

/// One of the owner's projects, or 404.
pub async fn find(db: &Database, project_id: &str) -> AppResult<Project> {
    sqlx::query_as::<_, Row>(
        "select id, name, path, logo, kind, snoozed_until from projects
         where id = ? and kind in ('workspace', 'personal')",
    )
    .bind(project_id)
    .fetch_optional(db.read())
    .await?
    .map(Project::from)
    .ok_or_else(|| unknown(project_id))
}

/// Adds a folder as a project. A folder that is already a project returns
/// that project.
pub async fn create(app: &App, input: NewProject, actor: &Actor) -> AppResult<CreatedProject> {
    let folder = resolve(&input.path)?;
    let created_directory = input.create_directory && create_directory(&folder)?;
    match std::fs::metadata(&folder) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(AppError::refused(format!(
                "path is not a directory: {}",
                folder.display()
            )));
        }
        Err(_) => {
            return Err(AppError::refused(format!(
                "path does not exist: {}",
                folder.display()
            )));
        }
    }
    let mut path = utf8(&folder)?.to_owned();
    let name = match input.name.trim() {
        "" => folder
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&path)
            .to_owned(),
        name => name.to_owned(),
    };

    let mut tx = app.db.begin().await?;
    // The same folder may be stored under another spelling.
    let paths: Vec<String> = sqlx::query_scalar("select path from projects")
        .fetch_all(&mut *tx)
        .await?;
    if let Some(stored) = paths
        .into_iter()
        .find(|stored| patterm_platform::path::same(stored, &path))
    {
        path = stored;
    }
    let existing = sqlx::query_as::<_, Row>(
        "select id, name, path, logo, kind, snoozed_until from projects where path = ?",
    )
    .bind(&path)
    .fetch_optional(&mut *tx)
    .await?;
    let internal = match &existing {
        Some(row) => !matches!(row.kind.as_str(), "workspace" | "personal"),
        None => is_internal_folder(&mut tx, &folder).await?,
    };
    if internal {
        return Err(AppError::refused(format!(
            "path belongs to Patterm's internal project: {path}"
        )));
    }
    if let Some(row) = existing {
        return Ok(CreatedProject {
            project: row.into(),
            existed: true,
            created_directory,
        });
    }
    let id = format!("project_{}", uuid::Uuid::new_v4());
    let now = crate::time::now_iso();
    sqlx::query(
        "insert into projects (id, name, path, created_at, updated_at)
         values (?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&name)
    .bind(&path)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;
    TimelineEvent {
        event_type: "project.created",
        project_id: Some(&id),
        session_id: None,
        process_id: None,
        actor,
        metadata: json!({ "name": name, "path": path, "created_directory": created_directory }),
    }
    .append_in(&mut tx)
    .await?;
    tx.commit().await?;
    changed(app).await;
    Ok(CreatedProject {
        project: Project {
            id,
            name,
            path,
            logo: None,
            kind: ProjectKind::Workspace,
            snoozed_until: None,
            host: None,
        },
        existed: false,
        created_directory,
    })
}

/// Changes the name Patterm shows. The folder keeps its name.
pub async fn rename(
    app: &App,
    project_id: &str,
    name: &ProjectName,
    actor: &Actor,
) -> AppResult<Project> {
    let mut tx = app.db.begin().await?;
    let mut project = find_for_update_in(&mut tx, project_id).await?;
    if project.name == name.as_str() {
        return Ok(project);
    }
    let new_name = name.as_str();
    let updated_at = crate::time::now_iso();
    sqlx::query(
        "update projects set name = ?, updated_at = ?
         where id = ?",
    )
    .bind(new_name)
    .bind(&updated_at)
    .bind(project_id)
    .execute(&mut *tx)
    .await?;
    TimelineEvent {
        event_type: "project.renamed",
        project_id: Some(project_id),
        session_id: None,
        process_id: None,
        actor,
        metadata: json!({ "from": project.name, "to": name.as_str() }),
    }
    .append_in(&mut tx)
    .await?;
    tx.commit().await?;
    changed(app).await;
    project.name = name.as_str().to_owned();
    Ok(project)
}

/// Deletes everything Patterm holds for a project. Its folder, worktrees,
/// branches and the CLIs' own transcripts stay on disk.
///
/// Records with a foreign key to `projects` cascade. As later milestones add
/// what removal must do first, such as stopping the project's agents, it
/// goes after the fence closes and before the delete, so a failure leaves the
/// project in place to try again.
pub async fn remove(app: &App, project_id: &str, actor: &Actor) -> AppResult<()> {
    let project = find(&app.db, project_id).await?;
    if project.kind == ProjectKind::Personal {
        return Err(AppError::refused(
            "The Personal project cannot be removed. Turn it off in Settings › Appearance to hide it."
                .to_owned(),
        ));
    }
    let unverified_sandboxes =
        crate::sandboxes::store::project_existing_unverified_count(&app.db, project_id).await?;
    if unverified_sandboxes > 0 {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "This project still has {unverified_sandboxes} active or unverified Sprites sandbox(es). Destroy them first so remote resources are not stranded."
            ),
        ));
    }
    let _closed = app.launch_fence.close(project_id).await?;
    crate::processes::stop_project(app, project_id).await?;
    // The queue purges history and then deletes the app records in one job,
    // so an import cannot start between the two. A failure before the app
    // delete leaves the project in place to try again.
    match app.history.get() {
        Ok(running) => {
            running
                .queue
                .run_now(crate::history::Action::RemoveProject {
                    project_id: project_id.to_owned(),
                    project_name: project.name.clone(),
                    actor: actor.clone(),
                })
                .await
                .map_err(AppError::msg)?;
        }
        Err(_) => delete_records(app, project_id, &project.name, actor).await?,
    }
    Ok(())
}

/// Deletes the project's app records after the history queue has purged its
/// conversations. The queue runs it in the same job as the purge.
pub(crate) async fn delete_records(
    app: &App,
    project_id: &str,
    project_name: &str,
    actor: &Actor,
) -> AppResult<()> {
    let removal = app.timers.lock_removal().await;
    let mut tx = app.db.begin().await?;
    // The process rows still exist here, so their durable timers can be
    // deleted in the same commit as the project and processes.
    let process_ids: Vec<String> = sqlx::query_scalar(
        "select id from processes where project_id = ?
         union
         select pty_process_id from processes
         where project_id = ? and pty_process_id is not null",
    )
    .bind(project_id)
    .bind(project_id)
    .fetch_all(&mut *tx)
    .await?;
    let timer_ids = app.timers.delete_owned_in(&mut tx, &process_ids).await?;
    crate::sandboxes::store::delete_verified_for_project_in(&mut tx, project_id).await?;
    crate::processes::record_id_high_water(&mut tx).await?;
    // Search rows don't cascade with the project.
    crate::search::forget_project_in(&mut tx, project_id).await?;
    sqlx::query("delete from projects where id = ?")
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
    // The timeline cascaded with the project, so this entry has none.
    TimelineEvent {
        event_type: "project.removed",
        project_id: None,
        session_id: None,
        process_id: None,
        actor,
        metadata: json!({ "project_id": project_id, "name": project_name }),
    }
    .append_in(&mut tx)
    .await?;
    tx.commit().await?;
    let _removal = removal;
    app.timers.finish_removal(&timer_ids, &process_ids).await?;
    changed(app).await;
    Ok(())
}

/// The project inside a write transaction, so what's read can't change
/// before the write.
async fn find_for_update_in(tx: &mut SqliteConnection, project_id: &str) -> AppResult<Project> {
    sqlx::query_as::<_, Row>(
        "select id, name, path, logo, kind, snoozed_until from projects
         where id = ? and kind in ('workspace', 'personal')",
    )
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await?
    .map(Project::from)
    .ok_or_else(|| unknown(project_id))
}

async fn changed(app: &App) {
    events::data_changed(app, &[ChangeTopic::Workbench]).await;
}

/// An absolute path, with `~/` expanded and `.` and `..` resolved.
fn resolve(requested: &str) -> AppResult<PathBuf> {
    let expanded = paths::expand_home(requested, &paths::home()?);
    // A relative path would resolve against the server's working directory.
    if !expanded.is_absolute() {
        return Err(AppError::refused(format!(
            "path must be absolute or start with ~/: {requested}"
        )));
    }
    let folder = paths::normalise(&expanded);
    Ok(PathBuf::from(patterm_platform::path::stored(utf8(
        &folder,
    )?)))
}

/// Creates the folder when it's missing. Its parent must exist, so a
/// mistyped parent fails instead of creating a stray tree.
fn create_directory(folder: &Path) -> AppResult<bool> {
    match std::fs::create_dir(folder) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(AppError::refused(format!(
                "parent directory does not exist: {}",
                folder.parent().unwrap_or(folder).display()
            )))
        }
        Err(error) => Err(AppError::refused(format!(
            "could not create {}: {error}",
            folder.display()
        ))),
    }
}

/// Compares real paths, so a symlink can't alias a hidden project's folder.
async fn is_internal_folder(tx: &mut SqliteConnection, folder: &Path) -> AppResult<bool> {
    let Ok(target) = patterm_platform::fs::canonicalize(folder) else {
        return Ok(false);
    };
    let internal: Vec<String> =
        sqlx::query_scalar("select path from projects where kind not in ('workspace', 'personal')")
            .fetch_all(&mut *tx)
            .await?;
    Ok(internal
        .iter()
        .any(|path| patterm_platform::fs::canonicalize(path).is_ok_and(|real| real == target)))
}

fn unknown(project_id: &str) -> AppError {
    AppError::http(
        StatusCode::NOT_FOUND,
        format!("unknown project {project_id}"),
    )
}
