//! The owner's tab layouts, one per scope, kept together in the
//! `ui.tab_layouts.v1` setting. A port of `TabLayouts.ts` and
//! `TabLayoutActions.ts`: a save names the revision it edited, and one made
//! on an older revision is refused rather than undoing another client's.

use std::collections::{BTreeMap, HashSet};

use axum::http::StatusCode;
use laravel::db;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::tab_layouts::{SaveTabLayout, StoredTabLayout, TabFolder};

use crate::database::{APP, APP_READ};
use crate::events::DataChanged;
use crate::mcp::refused;

const KEY: &str = "ui.tab_layouts.v1";
const FOLDER_LIMIT: usize = 50;
const KEY_LIMIT: usize = 4000;

type Layouts = BTreeMap<String, StoredTabLayout>;

/// The scope's layout, or an empty one at revision 0.
pub async fn get(scope: &str) -> laravel::Result<StoredTabLayout> {
    check_scope(scope)?;
    Ok(read().await?.remove(scope).unwrap_or_default())
}

/// Saves `layout` over the revision it names, normalised.
pub async fn save(scope: &str, layout: SaveTabLayout) -> laravel::Result<StoredTabLayout> {
    check_scope(scope)?;
    let layout = check(layout)?;
    let saved = db::transaction(async |_| {
        let mut layouts = read().await?;
        let current = layouts.get(scope).map_or(0, |stored| stored.revision);
        if current != layout.base_revision {
            return Err(laravel::abort_with(
                StatusCode::CONFLICT,
                "The tab layout changed elsewhere. Try again.",
            ));
        }
        let saved = normalise(current + 1, layout);
        layouts.insert(scope.to_owned(), saved.clone());
        db::connection(APP)?
            .query(
                "insert into settings (key, value, updated_at) values (?, ?, ?)
                 on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind(KEY)
            .bind(serde_json::to_string(&layouts)?)
            .bind(crate::time::now_iso())
            .statement()
            .await?;
        Ok(saved)
    })
    .await?;
    DataChanged {
        topics: vec![ChangeTopic::Layout],
    }
    .dispatch()
    .await?;
    Ok(saved)
}

/// Every scope's layout. An unreadable list reads as none saved, as in
/// TypeScript.
async fn read() -> laravel::Result<Layouts> {
    let stored: Option<String> = db::connection(APP_READ)?
        .query("select value from settings where key = ?")
        .bind(KEY)
        .scalar()
        .await?;
    Ok(stored.map_or_else(Layouts::new, |json| {
        serde_json::from_str(&json).unwrap_or_else(|error| {
            tracing::warn!(key = KEY, %error, "the saved tab layouts no longer read; using none");
            Layouts::new()
        })
    }))
}

fn invalid(field: &str, problem: &str) -> laravel::Error {
    refused(format!("invalid tab layout: {field} {problem}"))
}

fn check_scope(scope: &str) -> laravel::Result<()> {
    length("scope", scope, 1, 200)
}

fn length(field: &str, value: &str, min: usize, max: usize) -> laravel::Result<()> {
    // JavaScript's length: UTF-16 code units.
    let count = value.encode_utf16().count();
    if count < min {
        return Err(invalid(
            field,
            &format!("must be at least {min} characters"),
        ));
    }
    if count > max {
        return Err(invalid(field, &format!("must be at most {max} characters")));
    }
    Ok(())
}

/// TypeScript's schema: tab keys of 1 to 400 characters, at most 4000 in
/// the order and 50 folders, folder IDs of 1 to 64 letters, digits, `_` or
/// `-`, and trimmed names of 1 to 60 characters.
fn check(mut layout: SaveTabLayout) -> laravel::Result<SaveTabLayout> {
    if layout.base_revision < 0 {
        return Err(invalid("base_revision", "must be at least 0"));
    }
    if layout.order.len() > KEY_LIMIT {
        return Err(invalid(
            "order",
            &format!("must have at most {KEY_LIMIT} keys"),
        ));
    }
    if layout.folders.len() > FOLDER_LIMIT {
        return Err(invalid(
            "folders",
            &format!("must have at most {FOLDER_LIMIT} folders"),
        ));
    }
    for key in layout.order.iter().chain(layout.filed.keys()) {
        length("tab key", key, 1, 400)?;
    }
    for folder in layout.filed.values() {
        length("filed folder", folder, 1, 64)?;
    }
    for folder in &mut layout.folders {
        let id_fits = (1..=64).contains(&folder.id.len())
            && folder
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
        if !id_fits {
            return Err(invalid(
                "folder id",
                "must be 1 to 64 letters, digits, _ or -",
            ));
        }
        folder.name = folder.name.trim().to_owned();
        length("folder name", &folder.name, 1, 60)?;
        if let Some(project) = &folder.project {
            length("folder project", project, 1, 200)?;
        }
    }
    Ok(layout)
}

fn folder_key(id: &str) -> String {
    format!("folder:{id}")
}

/// One entry per key; every folder in the order once, and only folders
/// that exist; tabs filed only in folders that exist. A repeated folder ID
/// keeps its first place and its last name, as TypeScript's Map did.
fn normalise(revision: i64, layout: SaveTabLayout) -> StoredTabLayout {
    let mut folders: Vec<TabFolder> = Vec::new();
    for folder in layout.folders {
        match folders.iter_mut().find(|kept| kept.id == folder.id) {
            Some(kept) => *kept = folder,
            None => folders.push(folder),
        }
    }
    let ids: HashSet<&str> = folders.iter().map(|folder| folder.id.as_str()).collect();
    let mut seen = HashSet::new();
    let mut order: Vec<String> = layout
        .order
        .into_iter()
        .filter(|key| seen.insert(key.clone()))
        .filter(|key| {
            key.strip_prefix("folder:")
                .is_none_or(|id| ids.contains(id))
        })
        .collect();
    for folder in &folders {
        let key = folder_key(&folder.id);
        if !order.contains(&key) {
            order.push(key);
        }
    }
    let filed = layout
        .filed
        .into_iter()
        .filter(|(key, id)| ids.contains(id.as_str()) && !key.starts_with("folder:"))
        .collect();
    StoredTabLayout {
        revision,
        order,
        folders,
        filed,
    }
}
