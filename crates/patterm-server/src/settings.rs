//! Owner settings stored as JSON values in `app.db`'s `settings` table.
//!
//! Each setting type, from `patterm-protocol`, has one key. A missing or
//! unreadable value reads as the setting's defaults. `update` replaces the
//! whole value, as the TypeScript server's did; `modify` merges a partial
//! change inside the writer transaction that writes it.

use laravel::db::{self, AnyTransaction};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::settings::{
    AppearanceSettings, IdleCompactionSettings, SidebarState, WorkspaceLayout,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::database::{APP, APP_READ};
use crate::events::DataChanged;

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

pub async fn read<S: Setting>() -> laravel::Result<S> {
    read_on(APP_READ).await
}

pub(crate) async fn read_on<S: Setting>(connection: &str) -> laravel::Result<S> {
    Ok(read_raw_on(connection, S::KEY).await?.map_or_else(S::default, |json| {
        serde_json::from_str(&json).unwrap_or_else(|error| {
            tracing::warn!(key = S::KEY, %error, "a stored setting no longer reads; using its defaults");
            S::default()
        })
    }))
}

/// Changes part of a setting: reads it, applies `change` and writes it back
/// in one writer transaction, so a change made meanwhile is never
/// overwritten. Returns the value before and after; clients hear of it only
/// when it changed. Call it outside any open `APP` transaction: nested, it
/// commits only a savepoint, and clients would hear before the outer commit.
/// Inside one, use [`modify_within`].
pub async fn modify<S: Setting + PartialEq>(
    change: impl FnOnce(&S) -> S + Send,
) -> laravel::Result<(S, S)> {
    let (before, after) = db::transaction(async |_| modify_within(change).await).await?;
    announce_change(&before, &after).await?;
    Ok((before, after))
}

/// [`modify`] inside the caller's open `APP` transaction, for an action whose
/// other writes must commit with the setting. Announces nothing: once the
/// transaction commits, the caller calls [`announce_change`].
pub async fn modify_within<S: Setting + PartialEq>(
    change: impl FnOnce(&S) -> S + Send,
) -> laravel::Result<(S, S)> {
    let before = read_on::<S>(APP).await?;
    let after = change(&before);
    if after != before {
        store(S::KEY, &serde_json::to_string(&after)?).await?;
    }
    Ok((before, after))
}

/// Tells clients a setting changed, when it did.
pub async fn announce_change<S: Setting + PartialEq>(before: &S, after: &S) -> laravel::Result<()> {
    if after != before {
        announce(S::CHANGES).await?;
    }
    Ok(())
}

pub async fn update<S: Setting>(setting: S) -> laravel::Result<S> {
    write_raw(S::KEY, &serde_json::to_string(&setting)?, S::CHANGES).await?;
    Ok(setting)
}

/// The stored JSON text for `key`, for settings whose missing and
/// unreadable values read differently.
pub async fn read_raw(key: &str) -> laravel::Result<Option<String>> {
    read_raw_on(APP_READ, key).await
}

async fn read_raw_on(connection: &str, key: &str) -> laravel::Result<Option<String>> {
    db::connection(connection)?
        .query("select value from settings where key = ?")
        .bind(key)
        .scalar()
        .await
}

/// The stored JSON and its write time, so a queued result can tell whether a
/// setting was saved again even when its value is unchanged.
pub(crate) async fn read_raw_with_updated_at(
    key: &str,
) -> laravel::Result<(Option<String>, Option<String>)> {
    read_raw_with_updated_at_on(APP_READ, key).await
}

async fn read_raw_with_updated_at_on(
    connection: &str,
    key: &str,
) -> laravel::Result<(Option<String>, Option<String>)> {
    Ok(db::connection(connection)?
        .query("select value, updated_at from settings where key = ?")
        .bind(key)
        .select_one_as::<(Option<String>, Option<String>)>()
        .await?
        .unwrap_or((None, None)))
}

/// The stored JSON and its write time, read in an open writer transaction so
/// admission compares the same row it later commits against.
pub(crate) async fn read_raw_with_updated_at_in(
    tx: &mut AnyTransaction<'_>,
    key: &str,
) -> laravel::Result<(Option<String>, Option<String>)> {
    Ok(tx
        .query("select value, updated_at from settings where key = ?")
        .bind(key)
        .select_one_as::<(Option<String>, Option<String>)>()
        .await?
        .unwrap_or((None, None)))
}

/// The stored JSON text for `key`, read in the writer's transaction that
/// decides what to write.
pub async fn read_raw_in(
    tx: &mut AnyTransaction<'_>,
    key: &str,
) -> laravel::Result<Option<String>> {
    tx.query("select value from settings where key = ?")
        .bind(key)
        .scalar()
        .await
}

/// Sets the value for `key` in `tx`, unless it already holds `json`.
/// Returns whether it changed; the caller tells clients after the commit.
pub async fn write_raw_in(
    tx: &mut AnyTransaction<'_>,
    key: &str,
    json: &str,
) -> laravel::Result<bool> {
    let changed = tx
        .query(
            "insert into settings (key, value, updated_at) values (?, ?, ?)
             on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at
               where settings.value is not excluded.value",
        )
        .bind(key)
        .bind(json)
        .bind(crate::time::now_iso())
        .statement()
        .await?
        .rows_affected();
    Ok(changed > 0)
}

/// Forgets the value for `key`.
pub async fn remove_raw(key: &str) -> laravel::Result<()> {
    db::connection(APP)?
        .query("delete from settings where key = ?")
        .bind(key)
        .statement()
        .await?;
    Ok(())
}

/// Replaces the value for `key`, then tells clients what it made stale.
pub async fn write_raw(key: &str, json: &str, changes: &[ChangeTopic]) -> laravel::Result<()> {
    store(key, json).await?;
    announce(changes).await
}

pub(crate) async fn store(key: &str, json: &str) -> laravel::Result<()> {
    db::connection(APP)?
        .query(
            "insert into settings (key, value, updated_at) values (?, ?, ?)
             on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(key)
        .bind(json)
        .bind(crate::time::now_iso())
        .statement()
        .await?;
    Ok(())
}

/// Tells clients what a change made stale.
pub(crate) async fn announce(changes: &[ChangeTopic]) -> laravel::Result<()> {
    if !changes.is_empty() {
        DataChanged {
            topics: changes.to_vec(),
        }
        .dispatch()
        .await?;
    }
    Ok(())
}
