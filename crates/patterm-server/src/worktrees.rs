//! A project's Git worktrees: create one on a new branch, link one that
//! exists, list them, and abandon one. Abandoning forgets the record, and
//! for an agent removes the directory too. The branch always stays.

use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::worktrees::{
    AbandonedWorktree, CreateWorktree, CreatedWorktree, LinkWorktree, Worktree,
};
use serde_json::json;
use sqlx::SqliteConnection;

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::git::{self, GitError};
use crate::paths::utf8;
use crate::projects;
use crate::time::now_iso;
use crate::timeline::{Actor, TimelineEvent};

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Row {
    pub id: String,
    pub project_id: String,
    pub repo_path: String,
    pub worktree_path: String,
    pub branch: Option<String>,
}

impl From<Row> for Worktree {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            repo_path: row.repo_path,
            worktree_path: row.worktree_path,
            branch: row.branch,
            host: None,
        }
    }
}

macro_rules! select_rows {
    ($where:literal) => {
        concat!(
            "select id, project_id, repo_path, worktree_path, branch from worktrees ",
            $where
        )
    };
}

/// Adds a worktree on a new branch, `patterm/<slug>` unless named, at
/// `<repository>/.worktrees/<slug>` unless placed, and keeps `.worktrees/`
/// out of the repository's status.
pub async fn create(
    app: &App,
    project_id: &str,
    input: CreateWorktree,
    actor: &Actor,
) -> AppResult<CreatedWorktree> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(AppError::refused("A worktree needs a name".to_owned()));
    }
    let base_ref = input.base_ref.as_deref().unwrap_or("HEAD");
    let branch = input
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|branch| !branch.is_empty());
    // Git would read either as an option.
    if base_ref.is_empty() || base_ref.starts_with('-') {
        return Err(AppError::refused(
            "base_ref cannot start with \"-\"".to_owned(),
        ));
    }
    if branch.is_some_and(|branch| branch.starts_with('-')) {
        return Err(AppError::refused(
            "branch cannot start with \"-\"".to_owned(),
        ));
    }
    let project = projects::find(&app.db, project_id).await?;
    let requested = input.repo_path.unwrap_or(project.path);
    let repo_path = git::root(&absolute(&requested)?)
        .await
        .map_err(GitError::into_http)?;
    let friendly_id = slug(name);
    let branch = branch.map_or_else(|| format!("patterm/{friendly_id}"), str::to_owned);
    let worktree_path = match &input.worktree_path {
        Some(path) => absolute(path)?,
        None => Path::new(&repo_path).join(".worktrees").join(&friendly_id),
    };
    if tokio::fs::symlink_metadata(&worktree_path).await.is_ok() {
        return Err(AppError::refused(format!(
            "worktree path already exists: {}",
            worktree_path.display()
        )));
    }
    let worktree_path = utf8(&worktree_path)?.to_owned();
    let repo = Path::new(&repo_path);
    let row = Row {
        id: format!("worktree_{}", uuid::Uuid::new_v4()),
        project_id: project_id.to_owned(),
        repo_path: repo_path.clone(),
        worktree_path: worktree_path.clone(),
        branch: Some(branch.clone()),
    };
    // Recorded first, so a server stopped partway never leaves a folder
    // Patterm doesn't know about.
    let mut tx = app.db.begin().await?;
    insert_in(&mut tx, &row, actor).await?;
    tx.commit().await?;
    if let Err(error) = git::run(
        repo,
        &[
            "worktree",
            "add",
            "-b",
            &branch,
            "--",
            &worktree_path,
            base_ref,
        ],
    )
    .await
    {
        // Git can fail after making the folder, as when a hook does. It stays
        // listed then, rather than left on disk unseen.
        if tokio::fs::try_exists(&worktree_path).await? {
            changed(app).await;
        } else {
            forget(app, &row.id).await?;
        }
        return Err(error.into_http());
    }
    let finished = async {
        ignore_worktrees(repo).await?;
        let mut tx = app.db.begin().await?;
        record_in(&mut tx, &row, "worktree.created", actor).await?;
        tx.commit().await?;
        Ok(())
    };
    if let Err(error) = finished.await {
        // Nobody has been given this folder or branch yet.
        for undo in [
            ["worktree", "remove", "--force", &worktree_path].as_slice(),
            &["branch", "-D", &branch],
        ] {
            if let Err(error) = git::run(repo, undo).await {
                tracing::warn!(?error, worktree_path, "undoing a worktree failed");
            }
        }
        forget(app, &row.id).await?;
        return Err(error);
    }
    changed(app).await;
    Ok(CreatedWorktree {
        worktree: row.into(),
    })
}

/// Registers a worktree directory. One the project already registers,
/// directly or through a symlink, returns that registration.
pub async fn link(
    app: &App,
    project_id: &str,
    input: LinkWorktree,
    actor: &Actor,
) -> AppResult<CreatedWorktree> {
    projects::find(&app.db, project_id).await?;
    let path = absolute(&input.worktree_path)?;
    if !tokio::fs::metadata(&path)
        .await
        .is_ok_and(|metadata| metadata.is_dir())
    {
        return Err(AppError::refused(format!(
            "worktree path is not a directory: {}",
            path.display()
        )));
    }
    let real = tokio::fs::canonicalize(&path).await?;
    // One link at a time, so two for one checkout share its registration.
    static LINKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _linking = LINKING.lock().await;
    for row in list(&app.db, project_id).await? {
        let registered = Path::new(&row.worktree_path);
        if registered == path
            || tokio::fs::canonicalize(registered).await.ok().as_ref() == Some(&real)
        {
            return Ok(CreatedWorktree {
                worktree: row.into(),
            });
        }
    }
    let repo_path = match &input.repo_path {
        Some(repo) => git::root(&absolute(repo)?).await,
        None => git::root(&path).await,
    }
    .map_err(GitError::into_http)?;
    let branch = match input.branch {
        Some(branch) => branch,
        None => git::branch(&path).await.map_err(GitError::into_http)?,
    };
    let row = Row {
        id: format!("worktree_{}", uuid::Uuid::new_v4()),
        project_id: project_id.to_owned(),
        repo_path,
        worktree_path: utf8(&path)?.to_owned(),
        branch,
    };
    let mut tx = app.db.begin().await?;
    insert_in(&mut tx, &row, actor).await?;
    record_in(&mut tx, &row, "worktree.linked", actor).await?;
    tx.commit().await?;
    changed(app).await;
    Ok(CreatedWorktree {
        worktree: row.into(),
    })
}

/// A project's worktrees whose folders aren't gone, oldest first.
pub async fn list(db: &Database, project_id: &str) -> AppResult<Vec<Row>> {
    present(
        sqlx::query_as(select_rows!("where project_id = ? order by created_at"))
            .bind(project_id)
            .fetch_all(db.read())
            .await?,
    )
    .await
}

/// Every project's worktrees whose folders aren't gone, oldest first.
pub async fn list_all(db: &Database) -> AppResult<Vec<Row>> {
    present(
        sqlx::query_as(select_rows!("order by created_at"))
            .fetch_all(db.read())
            .await?,
    )
    .await
}

/// Leaves out worktrees deleted outside Patterm. Their records stay, because
/// history links old conversations through them. One whose repository is
/// missing too is kept: the drive may not be mounted. A linked worktree can be
/// recorded as its own repository, which says nothing about the drive.
async fn present(rows: Vec<Row>) -> AppResult<Vec<Row>> {
    tokio::task::spawn_blocking(move || {
        let gone = |path: &str| matches!(Path::new(path).try_exists(), Ok(false));
        rows.into_iter()
            .filter(|row| {
                !gone(&row.worktree_path)
                    || (row.repo_path != row.worktree_path && gone(&row.repo_path))
            })
            .collect()
    })
    .await
    .map_err(AppError::internal)
}

pub async fn find(db: &Database, worktree_id: &str) -> AppResult<Row> {
    sqlx::query_as::<_, Row>(select_rows!("where id = ?"))
        .bind(worktree_id)
        .fetch_optional(db.read())
        .await?
        .ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                format!("unknown worktree: {worktree_id}"),
            )
        })
}

/// Removes a finished worktree's directory, then forgets it. Refuses, and
/// changes nothing, while a process runs there or Git would lose work. A main
/// checkout, a path through a symlink, or a directory that's already gone is
/// only forgotten.
pub async fn remove(app: &App, worktree_id: &str, actor: &Actor) -> AppResult<AbandonedWorktree> {
    let row = find(&app.db, worktree_id).await?;
    let (app, actor) = (app.clone(), actor.clone());
    // Closing the caller can drop its MCP request, which would stop Git
    // partway through the directory.
    tokio::spawn(async move {
        let deleted = remove_directory(&app, Path::new(&row.worktree_path)).await?;
        Ok(AbandonedWorktree {
            deleted,
            ..abandon(&app, &row.id, &actor).await?
        })
    })
    .await
    .map_err(AppError::internal)?
}

async fn remove_directory(app: &App, path: &Path) -> AppResult<bool> {
    let path = match tokio::fs::canonicalize(path).await {
        Ok(real) if real == path => real,
        // A symlink may lead to another checkout than when this was linked.
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let dirs = git::run(
        &path,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ],
    )
    .await
    .map_err(GitError::into_http)?;
    let mut dirs = dirs.lines();
    let (own, common) = (dirs.next(), dirs.next().unwrap_or_default());
    if own == Some(common) {
        return Ok(false);
    }
    let name = path.display();
    if let Some(user) = user_of(app, &path).await? {
        return Err(AppError::refused(format!(
            "{name} is still in use by {user}. Stop it, then abandon the worktree again"
        )));
    }
    // Git refuses for uncommitted changes itself, except in files it was told
    // to assume unchanged (a lowercase tag) or skip (`S`).
    let files = git::run(&path, &["ls-files", "-v"])
        .await
        .map_err(GitError::into_http)?;
    if let Some(file) = files
        .lines()
        .find(|file| file.starts_with(|tag: char| tag == 'S' || tag.is_ascii_lowercase()))
    {
        return Err(AppError::refused(format!(
            "Git ignores changes to {} in {name}. Clear its assume-unchanged or skip-worktree flag, then abandon the worktree again",
            &file[2..]
        )));
    }
    // Nor does it check for commits only HEAD has.
    let kept = git::run(
        &path,
        &[
            "for-each-ref",
            "--count=1",
            "--contains",
            "HEAD",
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ],
    )
    .await
    .map_err(GitError::into_http)?;
    if kept.is_empty() {
        return Err(AppError::refused(format!(
            "{name} has commits that aren't on any branch. Put them on one, then abandon the worktree again"
        )));
    }
    git::run(
        Path::new(common),
        &["worktree", "remove", "--", utf8(&path)?],
    )
    .await
    .map_err(GitError::into_http)?;
    Ok(true)
}

/// What still works in a directory: a live agent or command started there,
/// asleep or not, or any other process of this user.
async fn user_of(app: &App, directory: &Path) -> AppResult<Option<String>> {
    let live: Vec<(String, String)> = sqlx::query_as(
        "select processes.name, coalesce(sessions.cwd, processes.cwd) from processes
         left join sessions on sessions.process_id = processes.id and sessions.exited_at is null
         where processes.status = 'running' and coalesce(sessions.cwd, processes.cwd) is not null",
    )
    .fetch_all(app.db.read())
    .await?;
    if let Some((name, _)) = live
        .into_iter()
        .find(|(_, cwd)| std::fs::canonicalize(cwd).is_ok_and(|cwd| cwd.starts_with(directory)))
    {
        return Ok(Some(name));
    }
    let directory = directory.to_owned();
    tokio::task::spawn_blocking(move || {
        for entry in std::fs::read_dir("/proc")?.flatten() {
            let process = entry.path();
            if std::fs::read_link(process.join("cwd")).is_ok_and(|cwd| cwd.starts_with(&directory))
            {
                let name = std::fs::read_to_string(process.join("comm")).unwrap_or_default();
                let pid = entry.file_name();
                return Ok(Some(format!("{} ({})", name.trim(), pid.display())));
            }
        }
        Ok(None)
    })
    .await
    .map_err(AppError::internal)?
}

/// Forgets a worktree. Sessions and processes that worked in it lose the
/// link; the directory and branch stay.
pub async fn abandon(app: &App, worktree_id: &str, actor: &Actor) -> AppResult<AbandonedWorktree> {
    let row = find(&app.db, worktree_id).await?;
    let mut tx = app.db.begin().await?;
    // `sessions.worktree_id` has no foreign key; process links and
    // session links clear with the row.
    sqlx::query("update sessions set worktree_id = null where worktree_id = ?")
        .bind(&row.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("delete from worktrees where id = ?")
        .bind(&row.id)
        .execute(&mut *tx)
        .await?;
    TimelineEvent {
        event_type: "worktree.abandoned",
        project_id: Some(&row.project_id),
        session_id: None,
        process_id: None,
        actor,
        metadata: json!({
            "worktree_id": row.id,
            "worktree_path": row.worktree_path,
            "branch": row.branch,
        }),
    }
    .append_in(&mut tx)
    .await?;
    tx.commit().await?;
    changed(app).await;
    Ok(AbandonedWorktree {
        worktree_id: row.id,
        abandoned: true,
        deleted: false,
    })
}

async fn insert_in(tx: &mut SqliteConnection, row: &Row, actor: &Actor) -> AppResult<()> {
    let created_by = actor
        .id
        .clone()
        .unwrap_or_else(|| actor.kind.as_str().to_owned());
    sqlx::query(
        "insert into worktrees (id, project_id, repo_path, worktree_path, branch, created_by, created_at)
         values (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.id)
    .bind(&row.project_id)
    .bind(&row.repo_path)
    .bind(&row.worktree_path)
    .bind(&row.branch)
    .bind(&created_by)
    .bind(now_iso())
    .execute(tx)
    .await?;
    Ok(())
}

async fn forget(app: &App, worktree_id: &str) -> AppResult<()> {
    sqlx::query("delete from worktrees where id = ?")
        .bind(worktree_id)
        .execute(app.db.write())
        .await?;
    Ok(())
}

/// Adds the event to the timeline, refusing if the project is gone.
async fn record_in(
    tx: &mut SqliteConnection,
    row: &Row,
    event_type: &str,
    actor: &Actor,
) -> AppResult<()> {
    TimelineEvent {
        event_type,
        project_id: Some(&row.project_id),
        session_id: None,
        process_id: None,
        actor,
        metadata: json!({
            "worktree_id": row.id,
            "repo_path": row.repo_path,
            "worktree_path": row.worktree_path,
            "branch": row.branch,
        }),
    }
    .append_in(tx)
    .await?;
    Ok(())
}

/// Adds `/.worktrees/` to the repository's `info/exclude`, shared by every
/// worktree of it.
async fn ignore_worktrees(repo: &Path) -> AppResult<()> {
    let common = git::run(repo, &["rev-parse", "--git-common-dir"])
        .await
        .map_err(GitError::into_http)?;
    let exclude = repo.join(common.trim()).join("info").join("exclude");
    if let Some(parent) = exclude.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let current = match tokio::fs::read_to_string(&exclude).await {
        Ok(current) => current,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    if current.lines().any(|line| line == "/.worktrees/") {
        return Ok(());
    }
    let separator = if current.is_empty() || current.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    tokio::fs::write(&exclude, format!("{current}{separator}/.worktrees/\n")).await?;
    Ok(())
}

/// A path as Node's `path.resolve` gives it: against the server's working
/// directory, with `.` and `..` resolved by name.
fn absolute(path: &str) -> AppResult<PathBuf> {
    Ok(crate::paths::normalise(
        &std::env::current_dir()?.join(path),
    ))
}

/// Lowercase letters and digits, with runs of anything else as one `-`.
fn slug(name: &str) -> String {
    let mut slug = String::new();
    for character in name.to_lowercase().chars() {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            slug.push(character);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "worktree".to_owned()
    } else {
        slug.to_owned()
    }
}

async fn changed(app: &App) {
    events::data_changed(app, &[ChangeTopic::Workbench, ChangeTopic::Context]).await;
}
