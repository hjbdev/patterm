//! Owner settings stored as JSON values in `app.db`'s `settings` table.
//!
//! Each setting type, from `patterm-protocol`, has one key. A missing or
//! unreadable value reads as the setting's defaults. `update` replaces the
//! whole value, as the TypeScript server's did; `modify` merges a partial
//! change inside the writer transaction that writes it.

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::settings::{
    AppearanceSettings, IdleCompactionSettings, SidebarState, WorkspaceLayout,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sqlx::{SqliteConnection, SqlitePool};

use crate::app::App;
use crate::database::Database;
use crate::error::AppResult;
use crate::events::{self, DataChanged};

/// A setting the client reads and writes whole.
pub trait Setting: Serialize + DeserializeOwned + Default + Send + Sync + 'static {
    const KEY: &'static str;
    /// What a change makes stale in clients.
    const CHANGES: &'static [ChangeTopic];
}

impl Setting for AppearanceSettings {
    const KEY: &'static str = "ui.appearance.v1";
    /// The Personal project setting changes the project list.
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Workbench];
}

impl Setting for WorkspaceLayout {
    const KEY: &'static str = "ui.workspace.layout.v1";
    /// Each browser keeps its own layout; the stored one is its fallback.
    const CHANGES: &'static [ChangeTopic] = &[];
}

impl Setting for SidebarState {
    const KEY: &'static str = "ui.sidebar.expanded.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Workbench];
}

impl Setting for IdleCompactionSettings {
    const KEY: &'static str = "idle_compaction.settings.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Settings];
}

pub async fn read<S: Setting>(db: &Database) -> AppResult<S> {
    read_on(db.read()).await
}

pub(crate) async fn read_on<S: Setting>(pool: &SqlitePool) -> AppResult<S> {
    Ok(read_raw_on(pool, S::KEY)
        .await?
        .map_or_else(S::default, |json| {
            serde_json::from_str(&json).unwrap_or_else(|error| {
                tracing::warn!(
                    key = S::KEY,
                    %error,
                    "a stored setting no longer reads; using its defaults"
                );
                S::default()
            })
        }))
}

/// Changes part of a setting: reads it, applies `change` and writes it back
/// in one writer transaction, so a change made meanwhile is never
/// overwritten. Returns the value before and after; clients hear of it only
/// when it changed. Call it outside any open writer transaction. Inside one,
/// use [`modify_within`].
pub async fn modify<S: Setting + PartialEq>(
    app: &App,
    change: impl FnOnce(&S) -> S + Send,
) -> AppResult<(S, S)> {
    let mut tx = app.db.begin().await?;
    let (before, after) = modify_within(&mut tx, change).await?;
    tx.commit().await?;
    announce_change(app, &before, &after).await;
    Ok((before, after))
}

/// [`modify`] inside the caller's open writer transaction, for an action whose
/// other writes must commit with the setting. Announces nothing: once the
/// transaction commits, the caller calls [`announce_change`].
pub async fn modify_within<S: Setting + PartialEq>(
    tx: &mut SqliteConnection,
    change: impl FnOnce(&S) -> S + Send,
) -> AppResult<(S, S)> {
    let before: S = read_raw_in(tx, S::KEY)
        .await?
        .map_or_else(S::default, |json| {
            serde_json::from_str(&json).unwrap_or_else(|error| {
                tracing::warn!(
                    key = S::KEY,
                    %error,
                    "a stored setting no longer reads; using its defaults"
                );
                S::default()
            })
        });
    let after = change(&before);
    if after != before {
        write_raw_in(tx, S::KEY, &serde_json::to_string(&after)?).await?;
    }
    Ok((before, after))
}

/// Tells clients a setting changed, when it did.
pub async fn announce_change<S: Setting + PartialEq>(app: &App, before: &S, after: &S) {
    if after != before {
        announce(app, S::CHANGES).await;
    }
}

pub async fn update<S: Setting>(app: &App, setting: S) -> AppResult<S> {
    write_raw(app, S::KEY, &serde_json::to_string(&setting)?, S::CHANGES).await?;
    Ok(setting)
}

/// The stored JSON text for `key`, for settings whose missing and
/// unreadable values read differently.
pub async fn read_raw(db: &Database, key: &str) -> AppResult<Option<String>> {
    read_raw_on(db.read(), key).await
}

pub(crate) async fn read_raw_on(pool: &SqlitePool, key: &str) -> AppResult<Option<String>> {
    Ok(
        sqlx::query_scalar("select value from settings where key = ?")
            .bind(key)
            .fetch_optional(pool)
            .await?,
    )
}

/// The stored JSON text for `key`, read in the writer's transaction that
/// decides what to write.
pub async fn read_raw_in(tx: &mut SqliteConnection, key: &str) -> AppResult<Option<String>> {
    Ok(
        sqlx::query_scalar("select value from settings where key = ?")
            .bind(key)
            .fetch_optional(tx)
            .await?,
    )
}

/// Sets the value for `key` in `tx`, unless it already holds `json`.
/// Returns whether it changed; the caller tells clients after the commit.
pub async fn write_raw_in(
    tx: &mut SqliteConnection,
    key: &str,
    json: &str,
) -> AppResult<bool> {
    let result = sqlx::query(
        "insert into settings (key, value, updated_at) values (?, ?, ?)
         on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at
           where settings.value is not excluded.value",
    )
    .bind(key)
    .bind(json)
    .bind(crate::time::now_iso())
    .execute(tx)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Forgets the value for `key`.
pub async fn remove_raw(db: &Database, key: &str) -> AppResult<()> {
    sqlx::query("delete from settings where key = ?")
        .bind(key)
        .execute(db.write())
        .await?;
    Ok(())
}

/// Replaces the value for `key`, then tells clients what it made stale.
pub async fn write_raw(
    app: &App,
    key: &str,
    json: &str,
    changes: &[ChangeTopic],
) -> AppResult<()> {
    store(&app.db, key, json).await?;
    announce(app, changes).await;
    Ok(())
}

pub(crate) async fn store(db: &Database, key: &str, json: &str) -> AppResult<()> {
    sqlx::query(
        "insert into settings (key, value, updated_at) values (?, ?, ?)
         on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(json)
    .bind(crate::time::now_iso())
    .execute(db.write())
    .await?;
    Ok(())
}

/// Tells clients what a change made stale.
pub(crate) async fn announce(app: &App, changes: &[ChangeTopic]) {
    if !changes.is_empty() {
        events::dispatch(
            app,
            DataChanged {
                topics: changes.to_vec(),
            },
        )
        .await;
    }
}
