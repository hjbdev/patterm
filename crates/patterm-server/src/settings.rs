//! Owner settings stored as JSON values in `app.db`'s `settings` table.
//!
//! Each setting type, from `patterm-protocol`, has one key. A missing or
//! unreadable value reads as the setting's defaults; writes replace the whole
//! value, as the TypeScript server's did.

use laravel::db;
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
    Ok(read_raw(S::KEY).await?.map_or_else(S::default, |json| {
        serde_json::from_str(&json).unwrap_or_else(|error| {
            tracing::warn!(key = S::KEY, %error, "a stored setting no longer reads; using its defaults");
            S::default()
        })
    }))
}

pub async fn update<S: Setting>(setting: S) -> laravel::Result<S> {
    write_raw(S::KEY, &serde_json::to_string(&setting)?, S::CHANGES).await?;
    Ok(setting)
}

/// The stored JSON text for `key`, for settings whose missing and
/// unreadable values read differently.
pub async fn read_raw(key: &str) -> laravel::Result<Option<String>> {
    db::connection(APP_READ)?
        .query("select value from settings where key = ?")
        .bind(key)
        .scalar()
        .await
}

/// Replaces the value for `key`, then tells clients what it made stale.
pub async fn write_raw(key: &str, json: &str, changes: &[ChangeTopic]) -> laravel::Result<()> {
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
    if !changes.is_empty() {
        DataChanged {
            topics: changes.to_vec(),
        }
        .dispatch()
        .await?;
    }
    Ok(())
}
