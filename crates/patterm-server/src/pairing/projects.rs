//! Projects linked across paired hosts: the TypeScript
//! `ProjectLinkService`. Agents reach another host's agents only through a
//! linked project, and both hosts record each link.

use std::path::Path;

use axum::http::StatusCode;
use laravel::db;
use patterm_protocol::hosts::{LinkableProject, ProjectLink};

use crate::database::{APP, APP_READ};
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
pub async fn projects() -> laravel::Result<Vec<LinkableProject>> {
    #[derive(db::FromRow)]
    struct Row {
        id: String,
        name: String,
        path: String,
    }
    let rows = db::connection(APP_READ)?
        .query(
            "select id, name, path from projects where kind = 'workspace'
             order by name collate nocase",
        )
        .select_as::<Row>()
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
pub async fn links(host_id: Option<&str>) -> laravel::Result<Vec<ProjectLink>> {
    db::connection(APP_READ)?
        .query(
            "select project_links.host_id, project_links.project_id, projects.name as project_name,
                    project_links.remote_project_id, project_links.remote_project_name,
                    project_links.created_at
             from project_links join projects on projects.id = project_links.project_id
             where ?1 is null or project_links.host_id = ?1
             order by projects.name collate nocase",
        )
        .bind(host_id)
        .select_as::<LinkRow>()
        .await
        .map(|rows| rows.into_iter().map(LinkRow::into_link).collect())
}

#[derive(db::FromRow)]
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
pub async fn linked(host_id: &str, project_id: &str) -> laravel::Result<bool> {
    Ok(db::connection(APP_READ)?
        .query("select 1 from project_links where host_id = ? and project_id = ?")
        .bind(host_id)
        .bind(project_id)
        .scalar::<i64>()
        .await?
        .is_some())
}

/// The project on the other host a local project is linked to.
pub async fn remote_project(host_id: &str, project_id: &str) -> laravel::Result<Option<String>> {
    db::connection(APP_READ)?
        .query("select remote_project_id from project_links where host_id = ? and project_id = ?")
        .bind(host_id)
        .bind(project_id)
        .scalar()
        .await
}

/// Links a local project to one on the host, replacing its earlier link.
pub async fn link(
    host_id: &str,
    project_id: &str,
    remote_id: &str,
    remote_name: &str,
) -> laravel::Result<ProjectLink> {
    let connection = db::connection(APP)?;
    let exists = connection
        .query("select 1 from projects where id = ? and kind = 'workspace'")
        .bind(project_id)
        .scalar::<i64>()
        .await?
        .is_some();
    if !exists {
        return Err(laravel::abort_with(
            StatusCode::NOT_FOUND,
            "That project does not exist.",
        ));
    }
    let clash = connection
        .query(
            "select 1 from project_links
             where host_id = ? and remote_project_id = ? and project_id <> ?",
        )
        .bind(host_id)
        .bind(remote_id)
        .bind(project_id)
        .scalar::<i64>()
        .await?
        .is_some();
    if clash {
        return Err(laravel::abort_with(
            StatusCode::CONFLICT,
            format!("{remote_name} is already linked to another project here."),
        ));
    }
    connection
        .query(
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
        .statement()
        .await?;
    links(Some(host_id))
        .await?
        .into_iter()
        .find(|link| link.project_id == project_id)
        .ok_or_else(|| laravel::abort(StatusCode::INTERNAL_SERVER_ERROR))
}

pub async fn unlink(host_id: &str, project_id: &str) -> laravel::Result<bool> {
    Ok(db::connection(APP)?
        .query("delete from project_links where host_id = ? and project_id = ?")
        .bind(host_id)
        .bind(project_id)
        .statement()
        .await?
        .rows_affected()
        > 0)
}

/// Unlinks a local project only while it is linked to `remote_project_id`
/// there.
pub async fn unlink_from(
    host_id: &str,
    project_id: &str,
    remote_project_id: &str,
) -> laravel::Result<bool> {
    Ok(db::connection(APP)?
        .query(
            "delete from project_links
             where host_id = ? and project_id = ? and remote_project_id = ?",
        )
        .bind(host_id)
        .bind(project_id)
        .bind(remote_project_id)
        .statement()
        .await?
        .rows_affected()
        > 0)
}

/// The local project linked to a peer's project, if any.
pub async fn local_project_for(
    host_id: &str,
    remote_project_id: &str,
) -> laravel::Result<Option<String>> {
    db::connection(APP_READ)?
        .query("select project_id from project_links where host_id = ? and remote_project_id = ?")
        .bind(host_id)
        .bind(remote_project_id)
        .scalar()
        .await
}

/// Keeps remote names current when the peer lists its projects.
pub async fn refresh_remote_names(
    host_id: &str,
    projects: &[LinkableProject],
) -> laravel::Result<()> {
    let connection = db::connection(APP)?;
    for project in projects {
        let name = js_slice(&project.name, 200);
        connection
            .query(
                "update project_links set remote_project_name = ?
                 where host_id = ? and remote_project_id = ? and remote_project_name <> ?",
            )
            .bind(&name)
            .bind(host_id)
            .bind(&project.id)
            .bind(&name)
            .statement()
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
