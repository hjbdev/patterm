//! A project's Git worktrees: create one on a new branch, link one that
//! exists, list them, and abandon one. Abandoning forgets the record only;
//! the directory and branch stay.

use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use laravel::db;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::worktrees::{
    AbandonedWorktree, CreateWorktree, CreatedWorktree, LinkWorktree, Worktree,
};
use serde_json::json;

use crate::database::{APP, APP_READ};
use crate::events::DataChanged;
use crate::git::{self, GitError};
use crate::paths::utf8;
use crate::projects;
use crate::time::now_iso;
use crate::timeline::{Actor, TimelineEvent};

#[derive(Clone, Debug, db::FromRow)]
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
    project_id: &str,
    input: CreateWorktree,
    actor: &Actor,
) -> laravel::Result<CreatedWorktree> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(refused("A worktree needs a name".to_owned()));
    }
    let base_ref = input.base_ref.as_deref().unwrap_or("HEAD");
    let branch = input
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|branch| !branch.is_empty());
    // Git would read either as an option.
    if base_ref.is_empty() || base_ref.starts_with('-') {
        return Err(refused("base_ref cannot start with \"-\"".to_owned()));
    }
    if branch.is_some_and(|branch| branch.starts_with('-')) {
        return Err(refused("branch cannot start with \"-\"".to_owned()));
    }
    let project = projects::find(project_id).await?;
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
        return Err(refused(format!(
            "worktree path already exists: {}",
            worktree_path.display()
        )));
    }
    let worktree_path = utf8(&worktree_path)?.to_owned();
    git::run(
        Path::new(&repo_path),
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
    .map_err(GitError::into_http)?;
    ignore_worktrees(Path::new(&repo_path)).await?;
    insert(
        Row {
            id: format!("worktree_{}", laravel::str::uuid()),
            project_id: project_id.to_owned(),
            repo_path,
            worktree_path,
            branch: Some(branch),
        },
        "worktree.created",
        actor,
    )
    .await
}

/// Registers a worktree directory. One the project already registers,
/// directly or through a symlink, returns that registration.
pub async fn link(
    project_id: &str,
    input: LinkWorktree,
    actor: &Actor,
) -> laravel::Result<CreatedWorktree> {
    projects::find(project_id).await?;
    let path = absolute(&input.worktree_path)?;
    if !tokio::fs::metadata(&path)
        .await
        .is_ok_and(|metadata| metadata.is_dir())
    {
        return Err(refused(format!(
            "worktree path is not a directory: {}",
            path.display()
        )));
    }
    let real = tokio::fs::canonicalize(&path).await?;
    // One link at a time, so two for one checkout share its registration.
    static LINKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _linking = LINKING.lock().await;
    for row in list(project_id).await? {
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
    insert(
        Row {
            id: format!("worktree_{}", laravel::str::uuid()),
            project_id: project_id.to_owned(),
            repo_path,
            worktree_path: utf8(&path)?.to_owned(),
            branch,
        },
        "worktree.linked",
        actor,
    )
    .await
}

/// A project's worktrees, oldest first.
pub async fn list(project_id: &str) -> laravel::Result<Vec<Row>> {
    db::connection(APP_READ)?
        .query(select_rows!("where project_id = ? order by created_at"))
        .bind(project_id)
        .select_as::<Row>()
        .await
}

/// Every project's worktrees, oldest first.
pub async fn list_all() -> laravel::Result<Vec<Row>> {
    db::connection(APP_READ)?
        .query(select_rows!("order by created_at"))
        .select_as::<Row>()
        .await
}

pub async fn find(worktree_id: &str) -> laravel::Result<Row> {
    db::connection(APP_READ)?
        .query(select_rows!("where id = ?"))
        .bind(worktree_id)
        .select_one_as::<Row>()
        .await?
        .ok_or_else(|| {
            laravel::abort_with(
                StatusCode::NOT_FOUND,
                format!("unknown worktree: {worktree_id}"),
            )
        })
}

/// Forgets a worktree. Sessions and processes that worked in it lose the
/// link; the directory and branch stay.
pub async fn abandon(worktree_id: &str, actor: &Actor) -> laravel::Result<AbandonedWorktree> {
    let row = find(worktree_id).await?;
    db::transaction(async |_| {
        // `sessions.worktree_id` has no foreign key; process links and
        // session links clear with the row.
        db::connection(APP)?
            .query("update sessions set worktree_id = null where worktree_id = ?")
            .bind(&row.id)
            .statement()
            .await?;
        db::connection(APP)?
            .query("delete from worktrees where id = ?")
            .bind(&row.id)
            .statement()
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
        .append()
        .await?;
        changed().await
    })
    .await?;
    Ok(AbandonedWorktree {
        worktree_id: row.id,
        abandoned: true,
        deleted: false,
    })
}

async fn insert(row: Row, event_type: &str, actor: &Actor) -> laravel::Result<CreatedWorktree> {
    let created_by = actor
        .id
        .clone()
        .unwrap_or_else(|| actor.kind.as_str().to_owned());
    db::transaction(async |_| {
        db::connection(APP)?
            .query(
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
            .statement()
            .await?;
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
        .append()
        .await?;
        changed().await
    })
    .await?;
    Ok(CreatedWorktree {
        worktree: row.into(),
    })
}

/// Adds `/.worktrees/` to the repository's `info/exclude`, shared by every
/// worktree of it.
async fn ignore_worktrees(repo: &Path) -> laravel::Result<()> {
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
fn absolute(path: &str) -> laravel::Result<PathBuf> {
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

async fn changed() -> laravel::Result<()> {
    DataChanged {
        topics: vec![ChangeTopic::Workbench, ChangeTopic::Context],
    }
    .dispatch()
    .await
}

fn refused(message: String) -> laravel::Error {
    laravel::abort_with(StatusCode::UNPROCESSABLE_ENTITY, message)
}
