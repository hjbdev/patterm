//! Lists a server folder's subfolders, so a browser can choose a project's
//! folder without a native dialog. Read-only.

use std::path::Path;

use axum::http::StatusCode;
use patterm_protocol::directories::{DirectoryEntry, DirectoryListing, DirectoryQuery};

use crate::error::{AppError, AppResult};
use crate::paths;

const MAX_ENTRIES: usize = 500;

/// A relative path is taken from the home folder, the listing's start.
pub async fn list(query: DirectoryQuery) -> AppResult<DirectoryListing> {
    let home = paths::home()?;
    tokio::task::spawn_blocking(move || read(&query, &home))
        .await
        .map_err(AppError::internal)?
}

fn read(query: &DirectoryQuery, home: &Path) -> AppResult<DirectoryListing> {
    let requested = paths::expand_home(query.path.trim(), home);
    let folder = paths::normalise(&home.join(requested));
    let refused = |message: String| AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message);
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

    let needle = query.filter.to_lowercase();
    let mut names: Vec<String> = std::fs::read_dir(&folder)
        .map_err(|error| refused(format!("could not read {}: {error}", folder.display())))?
        .filter_map(Result::ok)
        // Through symlinks, so a link to a folder counts.
        .filter(|entry| {
            entry
                .path()
                .metadata()
                .is_ok_and(|metadata| metadata.is_dir())
        })
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| query.show_hidden || !name.starts_with('.'))
        .filter(|name| name.to_lowercase().contains(&needle))
        .collect();
    names.sort_by(|a, b| paths::natural_order(a, b));
    let truncated = names.len() > MAX_ENTRIES;
    names.truncate(MAX_ENTRIES);
    // Only the listed entries are checked for a repository.
    let entries = names
        .into_iter()
        .map(|name| {
            let path = folder.join(&name);
            DirectoryEntry {
                git: path.join(".git").exists(),
                path: path.to_string_lossy().into_owned(),
                name,
            }
        })
        .collect();
    Ok(DirectoryListing {
        path: paths::utf8(&folder)?.to_owned(),
        parent: folder
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned()),
        home: home.to_string_lossy().into_owned(),
        entries,
        truncated,
    })
}
