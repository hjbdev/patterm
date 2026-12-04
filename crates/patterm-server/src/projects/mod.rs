//! Projects: the Personal project, and the owner's list, create, rename and
//! remove.

mod fence;
pub mod logo;

use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use laravel::container::Inject;
use laravel::db;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::projects::{CreatedProject, NewProject, Project, ProjectKind, ProjectName};
use patterm_protocol::settings::AppearanceSettings;
use serde_json::json;

pub use fence::{Closed, Entry, LaunchFence};

use crate::database::{APP, APP_READ};
use crate::events::DataChanged;
use crate::paths::{self, utf8};
use crate::timeline::{Actor, TimelineEvent};

pub const PERSONAL_PROJECT_ID: &str = "project_personal";

#[derive(db::FromRow)]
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
            kind: if row.kind == "personal" {
                ProjectKind::Personal
            } else {
                ProjectKind::Workspace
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
pub async fn ensure_personal_project(data_dir: &Path) -> laravel::Result<()> {
    let folder = data_dir.join("personal");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    let now = crate::time::now_iso();
    db::connection(APP)?
        .query(
            "insert into projects (id, name, path, kind, created_at, updated_at)
             values (?, 'Personal', ?, 'personal', ?, ?)
             on conflict(id) do update set path = excluded.path, kind = 'personal'",
        )
        .bind(PERSONAL_PROJECT_ID)
        .bind(utf8(&folder)?)
        .bind(&now)
        .bind(&now)
        .statement()
        .await?;
    Ok(())
}

/// The owner's projects, Personal first, then oldest first. Personal is
/// listed when the owner turned it on, when it's the only project, or while
/// a process runs there.
pub async fn list() -> laravel::Result<Vec<Project>> {
    let show_personal = crate::settings::read::<AppearanceSettings>()
        .await?
        .personal_project;
    let rows = db::connection(APP_READ)?
        .query(
            "select id, name, path, logo, kind, snoozed_until from projects
             where kind in ('workspace', 'personal')
               and (kind <> 'personal' or ?
                    or not exists (select 1 from projects workspaces where workspaces.kind = 'workspace')
                    or exists (select 1 from processes where processes.project_id = projects.id
                                 and processes.status = 'running'))
             order by kind = 'personal' desc, created_at asc",
        )
        .bind(show_personal)
        .select_as::<Row>()
        .await?;
    Ok(rows.into_iter().map(Project::from).collect())
}

/// Each project's context revision, by ID.
pub async fn context_revisions() -> laravel::Result<std::collections::HashMap<String, i64>> {
    let rows: Vec<(String, i64)> = db::connection(APP_READ)?
        .query("select id, context_revision from projects")
        .select_as()
        .await?;
    Ok(rows.into_iter().collect())
}

/// One of the owner's projects, or 404.
pub async fn find(project_id: &str) -> laravel::Result<Project> {
    db::connection(APP_READ)?
        .query(
            "select id, name, path, logo, kind, snoozed_until from projects
             where id = ? and kind in ('workspace', 'personal')",
        )
        .bind(project_id)
        .select_one_as::<Row>()
        .await?
        .map(Project::from)
        .ok_or_else(|| unknown(project_id))
}

/// Adds a folder as a project. A folder that is already a project returns
/// that project.
pub async fn create(input: NewProject, actor: &Actor) -> laravel::Result<CreatedProject> {
    let folder = resolve(&input.path)?;
    let created_directory = input.create_directory && create_directory(&folder)?;
    match std::fs::metadata(&folder) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(refused(format!(
                "path is not a directory: {}",
                folder.display()
            )));
        }
        Err(_) => {
            return Err(refused(format!(
                "path does not exist: {}",
                folder.display()
            )));
        }
    }
    let path = utf8(&folder)?.to_owned();
    let name = match input.name.trim() {
        "" => folder
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&path)
            .to_owned(),
        name => name.to_owned(),
    };

    let created = db::transaction(async |_| {
        let connection = db::connection(APP)?;
        let existing = connection
            .query("select id, name, path, logo, kind, snoozed_until from projects where path = ?")
            .bind(&path)
            .select_one_as::<Row>()
            .await?;
        let internal = match &existing {
            Some(row) => !matches!(row.kind.as_str(), "workspace" | "personal"),
            None => is_internal_folder(&folder).await?,
        };
        if internal {
            return Err(refused(format!(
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
        let id = format!("project_{}", laravel::str::uuid());
        let now = crate::time::now_iso();
        connection
            .query(
                "insert into projects (id, name, path, created_at, updated_at) values (?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(&name)
            .bind(&path)
            .bind(&now)
            .bind(&now)
            .statement()
            .await?;
        TimelineEvent {
            event_type: "project.created",
            project_id: Some(&id),
            session_id: None,
            process_id: None,
            actor,
            metadata: json!({ "name": name, "path": path, "created_directory": created_directory }),
        }
        .append()
        .await?;
        changed().await?;
        Ok(CreatedProject {
            project: Project {
                id,
                name: name.clone(),
                path: path.clone(),
                logo: None,
                kind: ProjectKind::Workspace,
                snoozed_until: None,
                host: None,
            },
            existed: false,
            created_directory,
        })
    })
    .await?;
    Ok(created)
}

/// Changes the name Patterm shows. The folder keeps its name.
pub async fn rename(
    project_id: &str,
    name: &ProjectName,
    actor: &Actor,
) -> laravel::Result<Project> {
    db::transaction(async |_| {
        let mut project = find_for_update(project_id).await?;
        if project.name == name.as_str() {
            return Ok(project);
        }
        db::connection(APP)?
            .query("update projects set name = ?, updated_at = ? where id = ?")
            .bind(name.as_str())
            .bind(crate::time::now_iso())
            .bind(project_id)
            .statement()
            .await?;
        TimelineEvent {
            event_type: "project.renamed",
            project_id: Some(project_id),
            session_id: None,
            process_id: None,
            actor,
            metadata: json!({ "from": project.name, "to": name.as_str() }),
        }
        .append()
        .await?;
        changed().await?;
        project.name = name.as_str().to_owned();
        Ok(project)
    })
    .await
}

/// Deletes everything Patterm holds for a project. Its folder, worktrees,
/// branches and the CLIs' own transcripts stay on disk.
///
/// Records with a foreign key to `projects` cascade. As later milestones add
/// what removal must do first, such as stopping the project's agents, it
/// goes after the fence closes and before the delete, so a failure leaves the
/// project in place to try again.
pub async fn remove(
    fence: &LaunchFence,
    terminals: &crate::terminals::Terminals,
    project_id: &str,
    actor: &Actor,
) -> laravel::Result<()> {
    let project = find(project_id).await?;
    if project.kind == ProjectKind::Personal {
        return Err(refused(
            "The Personal project cannot be removed. Turn it off in Settings › Appearance to hide it."
                .to_owned(),
        ));
    }
    let _closed = fence.close(project_id).await?;
    crate::processes::stop_project(terminals, project_id).await?;
    // The queue purges history and then deletes the app records in one job,
    // so an import cannot start between the two. A failure before the app
    // delete leaves the project in place to try again.
    let history = laravel::resolve::<crate::history::HistoryService>().await?;
    match history.get() {
        Ok(running) => {
            running
                .queue
                .run_now(crate::history::Action::RemoveProject {
                    project_id: project_id.to_owned(),
                    project_name: project.name.clone(),
                    actor: actor.clone(),
                })
                .await
                .map_err(laravel::Error::msg)?;
        }
        Err(_) => delete_records(project_id, &project.name, actor).await?,
    }
    Ok(())
}

/// Deletes the project's app records after the history queue has purged its
/// conversations. The queue runs it in the same job as the purge.
pub(crate) async fn delete_records(
    project_id: &str,
    project_name: &str,
    actor: &Actor,
) -> laravel::Result<()> {
    let timers = laravel::resolve::<crate::timers::Timers>().await?;
    let removal = timers.lock_removal().await;
    db::transaction(async move |tx| {
        // The process rows still exist here, so their durable timers can be
        // deleted in the same commit as the project and processes.
        let process_ids: Vec<String> = db::connection(APP)?
            .query(
                "select id from processes where project_id = ?
                 union
                 select pty_process_id from processes
                 where project_id = ? and pty_process_id is not null",
            )
            .bind(project_id)
            .bind(project_id)
            .select_as()
            .await?;
        let timer_ids = timers.delete_owned(&process_ids).await?;
        crate::processes::record_id_high_water().await?;
        // Search rows don't cascade with the project.
        crate::search::forget_project(project_id).await?;
        db::connection(APP)?
            .query("delete from projects where id = ?")
            .bind(project_id)
            .statement()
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
        .append()
        .await?;
        // The commit task owns both the write guard and the memory transition
        // if the caller drops while the independent APP commit is finishing.
        let cleanup = Inject::clone(&timers);
        tx.after_commit(move || async move {
            let _removal = removal;
            cleanup.finish_removal(&timer_ids, &process_ids).await
        })
        .await?;
        changed().await
    })
    .await
}

/// The project inside a write transaction, so what's read can't change
/// before the write.
async fn find_for_update(project_id: &str) -> laravel::Result<Project> {
    db::connection(APP)?
        .query(
            "select id, name, path, logo, kind, snoozed_until from projects
             where id = ? and kind in ('workspace', 'personal')",
        )
        .bind(project_id)
        .select_one_as::<Row>()
        .await?
        .map(Project::from)
        .ok_or_else(|| unknown(project_id))
}

async fn changed() -> laravel::Result<()> {
    DataChanged {
        topics: vec![ChangeTopic::Workbench],
    }
    .dispatch()
    .await
}

/// An absolute path, with `~/` expanded and `.` and `..` resolved.
fn resolve(requested: &str) -> laravel::Result<PathBuf> {
    let expanded = paths::expand_home(requested, &paths::home()?);
    // A relative path would resolve against the server's working directory.
    if !expanded.is_absolute() {
        return Err(refused(format!(
            "path must be absolute or start with ~/: {requested}"
        )));
    }
    Ok(paths::normalise(&expanded))
}

/// Creates the folder when it's missing. Its parent must exist, so a
/// mistyped parent fails instead of creating a stray tree.
fn create_directory(folder: &Path) -> laravel::Result<bool> {
    match std::fs::create_dir(folder) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(refused(format!(
            "parent directory does not exist: {}",
            folder.parent().unwrap_or(folder).display()
        ))),
        Err(error) => Err(refused(format!(
            "could not create {}: {error}",
            folder.display()
        ))),
    }
}

/// Compares real paths, so a symlink can't alias a hidden project's folder.
async fn is_internal_folder(folder: &Path) -> laravel::Result<bool> {
    let Ok(target) = std::fs::canonicalize(folder) else {
        return Ok(false);
    };
    let internal = db::connection(APP)?
        .query("select path from projects where kind not in ('workspace', 'personal')")
        .select_as::<String>()
        .await?;
    Ok(internal
        .iter()
        .any(|path| std::fs::canonicalize(path).is_ok_and(|real| real == target)))
}

fn unknown(project_id: &str) -> laravel::Error {
    laravel::abort_with(
        StatusCode::NOT_FOUND,
        format!("unknown project {project_id}"),
    )
}

fn refused(message: String) -> laravel::Error {
    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message)
}
