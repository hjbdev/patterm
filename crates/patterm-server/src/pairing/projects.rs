//! Projects linked across paired hosts: the TypeScript
//! `ProjectLinkService`. Agents reach another host's agents only through a
//! linked project, and both hosts record each link.

use std::path::Path;

use axum::http::StatusCode;
use patterm_protocol::hosts::{LinkableProject, ProjectLink};
use sqlx::{Executor, Sqlite};

use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::time::now_iso;

/// `git@github.com:Org/Repo.git`, `ssh://git@github.com/Org/Repo` and
/// `https://github.com/Org/Repo.git` all become `github.com/org/repo`.
pub fn normalise_git_remote(value: &str) -> Option<String> {
    let remote = crate::secrets::js_trim(value);
    if remote.is_empty() {
        return None;
    }
    let remote = match scp_like(remote) {
        Some((host, path)) => format!("{host}/{path}"),
        None => {
            let url = url::Url::parse(remote).ok()?;
            let host = url.host_str().unwrap_or_default();
            let port = url
                .port()
                .filter(|port| ![22, 443, 80].contains(port))
                .map(|port| format!(":{port}"))
                .unwrap_or_default();
            format!("{host}{port}{}", url.path())
        }
    };
    let remote = remote
        .strip_suffix(".git/")
        .or_else(|| remote.strip_suffix(".git"))
        .unwrap_or(&remote);
    let remote = remote.trim_end_matches('/').to_lowercase();
    (!remote.is_empty()).then_some(remote)
}

/// `[user@]host:path`, where the path doesn't start `//`, as TypeScript's
/// `/^(?:[^@/]+@)?([^:/]+):(?!\/\/)(.+)$/`.
fn scp_like(value: &str) -> Option<(&str, &str)> {
    let without_user = match value.split_once('@') {
        Some((user, rest)) if !user.is_empty() && !user.contains('/') => host_and_path(rest),
        _ => None,
    };
    without_user.or_else(|| host_and_path(value))
}

fn host_and_path(rest: &str) -> Option<(&str, &str)> {
    let (host, path) = rest.split_once(':')?;
    if host.is_empty() || host.contains('/') || path.is_empty() || path.starts_with("//") {
        return None;
    }
    Some((host, path))
}

/// Repository projects, which are the ones that link. Each host's Personal
/// project is its own folder, so it isn't linked.
pub async fn projects(db: &Database) -> AppResult<Vec<LinkableProject>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        id: String,
        name: String,
        path: String,
    }
    let rows = sqlx::query_as::<_, Row>(
        "select id, name, path from projects where kind = 'workspace'
         order by name collate nocase",
    )
    .fetch_all(db.read())
    .await?;
    let mut projects = Vec::with_capacity(rows.len());
    for row in rows {
        let remote = crate::git::query(Path::new(&row.path), &["remote", "get-url", "origin"])
            .await
            .ok()
            .flatten();
        projects.push(LinkableProject {
            git_remote: remote.as_deref().and_then(normalise_git_remote),
            id: row.id,
            name: row.name,
            path: row.path,
        });
    }
    Ok(projects)
}

/// The links with one host, or with every host.
pub async fn links(db: &Database, host_id: Option<&str>) -> AppResult<Vec<ProjectLink>> {
    sqlx::query_as::<_, LinkRow>(
        "select project_links.host_id, project_links.project_id, projects.name as project_name,
                project_links.remote_project_id, project_links.remote_project_name,
                project_links.created_at
         from project_links join projects on projects.id = project_links.project_id
         where ?1 is null or project_links.host_id = ?1
         order by projects.name collate nocase",
    )
    .bind(host_id)
    .fetch_all(db.read())
    .await
    .map(|rows| rows.into_iter().map(LinkRow::into_link).collect())
    .map_err(Into::into)
}

#[derive(sqlx::FromRow)]
struct LinkRow {
    host_id: String,
    project_id: String,
    project_name: String,
    remote_project_id: String,
    remote_project_name: String,
    created_at: String,
}

impl LinkRow {
    fn into_link(self) -> ProjectLink {
        ProjectLink {
            host_id: self.host_id,
            project_id: self.project_id,
            project_name: self.project_name,
            remote_project_id: self.remote_project_id,
            remote_project_name: self.remote_project_name,
            created_at: self.created_at,
        }
    }
}

/// Whether `project_id` is linked with the host.
pub async fn linked(db: &Database, host_id: &str, project_id: &str) -> AppResult<bool> {
    linked_on(db.read(), host_id, project_id).await
}

pub async fn linked_on<'e, E>(
    executor: E,
    host_id: &str,
    project_id: &str,
) -> AppResult<bool>
where
    E: Executor<'e, Database = Sqlite>,
{
    Ok(
        sqlx::query_scalar::<_, i64>(
            "select 1 from project_links where host_id = ? and project_id = ?",
        )
        .bind(host_id)
        .bind(project_id)
        .fetch_optional(executor)
        .await?
        .is_some(),
    )
}

/// The project on the other host a local project is linked to.
pub async fn remote_project_on<'e, E>(
    executor: E,
    host_id: &str,
    project_id: &str,
) -> AppResult<Option<String>>
where
    E: Executor<'e, Database = Sqlite>,
{
    Ok(sqlx::query_scalar(
        "select remote_project_id from project_links where host_id = ? and project_id = ?",
    )
    .bind(host_id)
    .bind(project_id)
    .fetch_optional(executor)
    .await?)
}

/// Links a local project to one on the host, replacing its earlier link.
pub async fn link(
    db: &Database,
    host_id: &str,
    project_id: &str,
    remote_id: &str,
    remote_name: &str,
) -> AppResult<ProjectLink> {
    let exists = sqlx::query_scalar::<_, i64>(
        "select 1 from projects where id = ? and kind = 'workspace'",
    )
    .bind(project_id)
    .fetch_optional(db.write())
    .await?
    .is_some();
    if !exists {
        return Err(AppError::http(
            StatusCode::NOT_FOUND,
            "That project does not exist.",
        ));
    }
    let clash = sqlx::query_scalar::<_, i64>(
        "select 1 from project_links
         where host_id = ? and remote_project_id = ? and project_id <> ?",
    )
    .bind(host_id)
    .bind(remote_id)
    .bind(project_id)
    .fetch_optional(db.write())
    .await?
    .is_some();
    if clash {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!("{remote_name} is already linked to another project here."),
        ));
    }
    sqlx::query(
        "insert into project_links
           (host_id, project_id, remote_project_id, remote_project_name, created_at)
         values (?, ?, ?, ?, ?)
         on conflict (host_id, project_id) do update set
           remote_project_id = excluded.remote_project_id,
           remote_project_name = excluded.remote_project_name",
    )
    .bind(host_id)
    .bind(project_id)
    .bind(remote_id)
    .bind(js_slice(remote_name, 200))
    .bind(now_iso())
    .execute(db.write())
    .await?;
    links(db, Some(host_id))
        .await?
        .into_iter()
        .find(|link| link.project_id == project_id)
        .ok_or_else(|| AppError::status(StatusCode::INTERNAL_SERVER_ERROR))
}

/// Unlinks a local project only while it is linked to `remote_project_id`
/// there.
pub async fn unlink_from(
    db: &Database,
    host_id: &str,
    project_id: &str,
    remote_project_id: &str,
) -> AppResult<bool> {
    Ok(sqlx::query(
        "delete from project_links
         where host_id = ? and project_id = ? and remote_project_id = ?",
    )
    .bind(host_id)
    .bind(project_id)
    .bind(remote_project_id)
    .execute(db.write())
    .await?
    .rows_affected()
        > 0)
}

/// Keeps remote names current when the peer lists its projects.
pub async fn refresh_remote_names(
    db: &Database,
    host_id: &str,
    projects: &[LinkableProject],
) -> AppResult<()> {
    for project in projects {
        let name = js_slice(&project.name, 200);
        sqlx::query(
            "update project_links set remote_project_name = ?
             where host_id = ? and remote_project_id = ? and remote_project_name <> ?",
        )
        .bind(&name)
        .bind(host_id)
        .bind(&project.id)
        .bind(&name)
        .execute(db.write())
        .await?;
    }
    Ok(())
}

/// The first `units` UTF-16 code units, as JavaScript's `slice(0, units)`,
/// never splitting a character.
pub fn js_slice(value: &str, units: usize) -> String {
    let mut count = 0;
    value
        .chars()
        .take_while(|character| {
            count += character.len_utf16();
            count <= units
        })
        .collect()
}
