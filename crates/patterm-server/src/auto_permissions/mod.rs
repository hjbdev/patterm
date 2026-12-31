//! Built-in Patterm Auto mode (central permission approver) service:
//! settings persistence, Vault-sealed write-only API key, credential
//! resolution order (`Stored`, then with OpenCode Zen as the provider
//! `OPENCODE_ZEN_API_KEY` -> optional read-only OpenCode Zen key), live toggle
//! across running agents, and decision log APIs.

pub mod broker;
pub mod classifier;
pub mod path_policy;
pub mod policy;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use patterm_protocol::auto_permissions::{
    AutoPermissionCredentialSource, AutoPermissionDecisionsPage, AutoPermissionDecisionsQuery,
    AutoPermissionProvider, AutoPermissionSettings, AutoPermissionSettingsPatch,
    AutoPermissionSettingsView, AutoPermissionTestResult, DEFAULT_AUTO_MODEL,
};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harness_host::Command;

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::secrets::vault::Vault;
use crate::settings::{self, Setting};

pub use broker::PermissionBroker;
pub use classifier::DecisionClassifierClient;

const API_KEY_SETTING: &str = "auto_permissions.api_key.v1";
const VAULT_TABLE: &str = "settings";
const VAULT_ID: &str = "auto_permissions.api_key.v1";
const VAULT_COL: &str = "api_key";

impl Setting for AutoPermissionSettings {
    const KEY: &'static str = "auto_permissions.settings.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Settings, ChangeTopic::Workbench];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncStatus {
    Synced,
    Pending,
    Deferred,
    RestartRequired,
}

struct ProcessReconcile {
    running: bool,
    dirty: bool,
    applied: Option<bool>,
    /// Target managed state of an outstanding deferred toggle on the harness
    /// (e.g. a busy Antigravity session). Kept separate from `applied` so
    /// reversing back to `applied` still dispatches the superseding command.
    pending_desired: Option<bool>,
    sync_status: SyncStatus,
    target_seq: u64,
    done_tx: tokio::sync::watch::Sender<u64>,
}

impl ProcessReconcile {
    fn new(initial_applied: Option<bool>) -> Self {
        let (done_tx, _) = tokio::sync::watch::channel(0);
        Self {
            running: false,
            dirty: false,
            applied: initial_applied,
            pending_desired: None,
            sync_status: SyncStatus::Synced,
            target_seq: 0,
            done_tx,
        }
    }
}

/// Server-owned per-process reconciler for `SetAutoApprovalManaged`. Keeps
/// ordered harness reconciliation alive independently of HTTP request lifetimes
/// while letting mode/scope `PUT`s await toggle completion via `watch`.
#[derive(Default)]
struct Reconciler {
    processes: Mutex<HashMap<String, ProcessReconcile>>,
}

/// Top-level service held by [`crate::app::AppState`].
pub struct AutoPermissions {
    vault: Vault,
    update_lock: tokio::sync::Mutex<()>,
    reconciler: Reconciler,
    pub broker: PermissionBroker,
    pub classifier: DecisionClassifierClient,
}

impl AutoPermissions {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            vault: Vault::new(data_dir.join("secrets.key")),
            update_lock: tokio::sync::Mutex::new(()),
            reconciler: Reconciler::default(),
            broker: PermissionBroker::default(),
            classifier: DecisionClassifierClient::default(),
        }
    }

    pub async fn settings(&self, db: &Database) -> AppResult<AutoPermissionSettings> {
        settings::read::<AutoPermissionSettings>(db).await
    }

    /// Owner-facing settings view (never returns the raw API key).
    pub async fn view(&self, app: &App) -> AppResult<AutoPermissionSettingsView> {
        let cfg = self.settings(&app.db).await?;
        let has_stored_key = self.read_stored_key(&app.db).await?.is_some();
        let credential_source = self
            .resolve_api_key(app, &cfg)
            .await
            .map_or(AutoPermissionCredentialSource::None, |(_, src)| src);
        let stats = broker::decision_stats(&app.db).await?;
        let sync_warnings = self.sync_warnings(app);
        Ok(AutoPermissionSettingsView {
            endpoint_url: cfg.resolved_endpoint(),
            settings: cfg,
            has_stored_key,
            credential_source,
            circuit_open_until: self.classifier.circuit_open_until_iso(),
            sync_warnings,
            stats,
        })
    }

    /// Returns whether a running process has an unapplied, deferred, or failed
    /// Auto mode toggle so its conversation UI does not claim `Auto` prematurely.
    pub(crate) fn is_process_unapplied(&self, process_id: &str) -> bool {
        let map = self
            .reconciler
            .processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.get(process_id)
            .is_some_and(|s| s.sync_status != SyncStatus::Synced)
    }

    /// Observes a session's latest projected snapshot (even when Auto mode is
    /// Off or excludes this session) so a deferred Antigravity toggle only clears
    /// once native confirmation is actually reflected in the snapshot controls.
    pub(crate) fn observe_snapshot(
        &self,
        process_id: &str,
        snapshot: &patterm_protocol::conversation::Snapshot,
    ) {
        use patterm_protocol::conversation::DeliveryStatus;
        if snapshot.status != DeliveryStatus::Idle {
            return;
        }
        let mut map = self
            .reconciler
            .processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = map.get_mut(process_id) else {
            return;
        };
        if entry.sync_status != SyncStatus::Deferred {
            return;
        }
        let Some(target) = entry.pending_desired else {
            return;
        };
        let has_patterm_mcp = snapshot
            .controls
            .selectors
            .iter()
            .any(|s| s.id == "patterm_mcp");
        let mode_selector = snapshot.controls.selectors.iter().find(|s| s.id == "mode");
        let mode_current = mode_selector.map(|s| s.value.as_str());
        let offers_native_auto = mode_selector.is_some_and(|s| {
            s.options
                .iter()
                .any(|o| matches!(o.value.as_str(), "auto" | "accept-edits"))
        });
        if target {
            // Waiting for a deferred enable (`pending_desired == Some(true)`).
            if !has_patterm_mcp
                && matches!(mode_current, Some("default" | "plan"))
                && !offers_native_auto
            {
                entry.applied = Some(true);
                entry.pending_desired = None;
                entry.sync_status = SyncStatus::Synced;
            } else {
                // Deferred native enable was rejected, timed out, or mode was not offered.
                entry.pending_desired = None;
                entry.sync_status = SyncStatus::RestartRequired;
            }
        } else {
            // Waiting for a deferred disable (`pending_desired == Some(false)`).
            // The ACP driver only clears `auto_approval_managed` (re-exposing
            // `patterm_mcp`) after the deferred native restore confirms.
            if has_patterm_mcp {
                entry.applied = Some(false);
                entry.pending_desired = None;
                entry.sync_status = SyncStatus::Synced;
            } else {
                // Deferred native restore was rejected, timed out, or mode was not offered.
                entry.pending_desired = None;
                entry.sync_status = SyncStatus::RestartRequired;
            }
        }
    }

    fn sync_warnings(&self, app: &App) -> Vec<String> {
        let mut map = self
            .reconciler
            .processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.retain(|pid, state| {
            state.running || (app.agents.is_live(pid) && !app.agents.is_hibernated(pid))
        });
        let mut pending = 0usize;
        let mut deferred = 0usize;
        let mut restart_required = 0usize;
        for state in map.values() {
            match state.sync_status {
                SyncStatus::Synced => {}
                SyncStatus::Pending => pending += 1,
                SyncStatus::Deferred => deferred += 1,
                SyncStatus::RestartRequired => restart_required += 1,
            }
        }
        let mut warnings = Vec::new();
        if pending > 0 {
            warnings.push(format!(
                "Applying Auto mode to {pending} running session(s)…"
            ));
        }
        if deferred > 0 {
            warnings.push(format!(
                "{deferred} busy Antigravity session(s) will switch Auto mode when their current turn ends."
            ));
        }
        if restart_required > 0 {
            warnings.push(format!(
                "{restart_required} running session(s) could not be toggled live (for example, an older host generation); restart those agents to apply Auto mode."
            ));
        }
        warnings
    }

    /// Updates Auto mode settings and/or the sealed API key, then live-toggles
    /// running sessions whose managed state changed.
    pub async fn update(
        &self,
        app: &App,
        patch: AutoPermissionSettingsPatch,
    ) -> AppResult<AutoPermissionSettingsView> {
        let waiters = {
            let _guard = self.update_lock.lock().await;
            let before = self.settings(&app.db).await?;
            let mut next = before.clone();

            if let Some(mode) = patch.mode {
                next.mode = mode;
            }
            if let Some(force) = patch.force_ask_in_shadow {
                next.force_ask_in_shadow = force;
            }
            if let Some(provider) = patch.provider {
                next.provider = provider;
            }
            if let Some(custom) = patch.custom_endpoint {
                let trimmed = custom.trim().to_owned();
                next.custom_endpoint = (!trimmed.is_empty()).then_some(trimmed);
            }
            if let Some(model) = patch.model {
                let trimmed = model.trim();
                next.model = if trimmed.is_empty() {
                    DEFAULT_AUTO_MODEL.to_owned()
                } else {
                    trimmed.to_owned()
                };
            }
            if let Some(preset) = patch.preset {
                next.preset = preset;
                if patch.custom_thresholds.is_none() {
                    next.custom_thresholds = None;
                }
            }
            if let Some(custom_thresholds) = patch.custom_thresholds {
                if let Some(thresholds) = custom_thresholds {
                    if !thresholds.is_valid() {
                        return Err(AppError::http(
                            StatusCode::BAD_REQUEST,
                            "Auto mode thresholds must be between 0 and 100",
                        ));
                    }
                    next.custom_thresholds =
                        (thresholds != next.preset.thresholds()).then_some(thresholds);
                } else {
                    next.custom_thresholds = None;
                }
            }
            if let Some(harnesses) = patch.harnesses {
                next.harnesses = harnesses;
            }
            if let Some(include_routines) = patch.include_routines {
                next.include_routines = include_routines;
            }
            if let Some(reuse) = patch.reuse_opencode_zen_key {
                next.reuse_opencode_zen_key = reuse;
            }

            // Validate endpoint before saving if custom or enabled.
            let endpoint = next.resolved_endpoint();
            if (!endpoint.is_empty()
                || next.mode != patterm_protocol::auto_permissions::AutoPermissionMode::Off)
                && let Err(error) = DecisionClassifierClient::validate_endpoint(&endpoint)
            {
                return Err(AppError::http(StatusCode::BAD_REQUEST, error.to_string()));
            }

            if let Some(api_key) = patch.api_key {
                let trimmed = api_key.trim();
                if trimmed.is_empty() {
                    settings::remove_raw(&app.db, API_KEY_SETTING).await?;
                } else {
                    let sealed = self
                        .vault
                        .seal_field(VAULT_TABLE, VAULT_ID, VAULT_COL, trimmed)
                        .map_err(|error| {
                            AppError::http(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
                        })?;
                    settings::store(&app.db, API_KEY_SETTING, &BASE64.encode(sealed)).await?;
                }
            }

            settings::update(app, next.clone()).await?;
            self.classifier.reset_circuit();
            self.broker.on_settings_changed(next.mode);

            let is_scope_patch = patch.mode.is_some()
                || patch.force_ask_in_shadow.is_some()
                || patch.harnesses.is_some()
                || patch.include_routines.is_some();

            // Queue server-owned per-process reconciliation while holding `update_lock`
            // so target sequence numbers match DB commit order, then release `update_lock`
            // before awaiting any needed live harness toggles.
            self.sync_running_sessions(app, &before, &next, is_scope_patch)
                .await
        };

        for (mut rx, wait_seq) in waiters {
            let _ = rx.wait_for(|&done| done >= wait_seq).await;
        }

        self.view(app).await
    }

    /// Two-probe connection test against the proposed (or current) settings.
    pub async fn test(
        &self,
        app: &App,
        patch: AutoPermissionSettingsPatch,
    ) -> AppResult<AutoPermissionTestResult> {
        let mut cfg = self.settings(&app.db).await?;
        if let Some(provider) = patch.provider {
            cfg.provider = provider;
        }
        if let Some(custom) = patch.custom_endpoint {
            let trimmed = custom.trim().to_owned();
            cfg.custom_endpoint = (!trimmed.is_empty()).then_some(trimmed);
        }
        if let Some(model) = patch.model {
            let trimmed = model.trim();
            if !trimmed.is_empty() {
                cfg.model = trimmed.to_owned();
            }
        }
        if let Some(preset) = patch.preset {
            cfg.preset = preset;
            if patch.custom_thresholds.is_none() {
                cfg.custom_thresholds = None;
            }
        }
        if let Some(custom_thresholds) = patch.custom_thresholds {
            if let Some(thresholds) = custom_thresholds {
                if !thresholds.is_valid() {
                    return Err(AppError::http(
                        StatusCode::BAD_REQUEST,
                        "Auto mode thresholds must be between 0 and 100",
                    ));
                }
                cfg.custom_thresholds = Some(thresholds);
            } else {
                cfg.custom_thresholds = None;
            }
        }
        if let Some(reuse) = patch.reuse_opencode_zen_key {
            cfg.reuse_opencode_zen_key = reuse;
        }

        let endpoint = cfg.resolved_endpoint();
        let api_key = match patch.api_key.as_deref().map(str::trim) {
            Some(key) if !key.is_empty() => key.to_owned(),
            _ => match self.resolve_api_key(app, &cfg).await {
                Some((key, _)) => key,
                None => String::new(),
            },
        };
        Ok(self
            .classifier
            .test_connection(
                &app.http,
                &endpoint,
                &api_key,
                &cfg.model,
                cfg.effective_thresholds(),
            )
            .await)
    }

    pub async fn decisions(
        &self,
        db: &Database,
        query: &AutoPermissionDecisionsQuery,
    ) -> AppResult<AutoPermissionDecisionsPage> {
        broker::list_decisions(db, query).await
    }

    pub async fn export_jsonl(&self, db: &Database) -> AppResult<String> {
        broker::export_decisions_jsonl(db).await
    }

    /// Resolves the API key in locked-in order:
    /// 1. Patterm Settings Vault-sealed key
    /// 2. With OpenCode Zen as the provider, `OPENCODE_ZEN_API_KEY` or the key OpenCode has saved
    pub async fn resolve_api_key(
        &self,
        app: &App,
        cfg: &AutoPermissionSettings,
    ) -> Option<(String, AutoPermissionCredentialSource)> {
        if let Ok(Some(stored)) = self.read_stored_key(&app.db).await {
            return Some((stored, AutoPermissionCredentialSource::Stored));
        }
        zen_key(
            cfg,
            std::env::var("OPENCODE_ZEN_API_KEY").ok(),
            read_opencode_zen_key,
        )
    }

    pub(super) async fn read_stored_key(&self, db: &Database) -> AppResult<Option<String>> {
        let Some(encoded) = settings::read_raw(db, API_KEY_SETTING).await? else {
            return Ok(None);
        };
        let Ok(sealed) = BASE64.decode(encoded.trim()) else {
            return Ok(None);
        };
        match self
            .vault
            .open_field(VAULT_TABLE, VAULT_ID, VAULT_COL, &sealed)
        {
            Ok(plain) if !plain.trim().is_empty() => Ok(Some(plain)),
            Ok(_) => Ok(None),
            Err(error) => {
                tracing::warn!(%error, "stored auto-permission API key could not be opened");
                Ok(None)
            }
        }
    }

    async fn sync_running_sessions(
        &self,
        app: &App,
        before: &AutoPermissionSettings,
        after: &AutoPermissionSettings,
        is_scope_patch: bool,
    ) -> Vec<(tokio::sync::watch::Receiver<u64>, u64)> {
        #[derive(sqlx::FromRow)]
        struct LiveSession {
            session_id: String,
            process_id: String,
            harness: String,
            session_role: String,
        }
        let rows = sqlx::query_as::<_, LiveSession>(
            "select s.id as session_id, s.process_id, s.harness, s.session_role
             from sessions s
             join processes p on p.id = s.process_id
             where p.status = 'running' and s.exited_at is null and s.placement != 'sandbox'",
        )
        .fetch_all(app.db.read())
        .await
        .unwrap_or_default();

        let live: Vec<LiveSession> = rows
            .into_iter()
            .filter(|row| {
                app.agents.is_live(&row.process_id) && !app.agents.is_hibernated(&row.process_id)
            })
            .collect();
        let live_ids: HashSet<&str> = live.iter().map(|r| r.process_id.as_str()).collect();

        let mut to_spawn = Vec::new();
        let mut waiters = Vec::new();
        let mut to_refresh_only = Vec::new();
        {
            let mut map = self
                .reconciler
                .processes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.retain(|pid, state| state.running || live_ids.contains(pid.as_str()));
            for row in live {
                let was_managed = before.manages_harness(&row.harness, &row.session_role);
                let now_managed = after.manages_harness(&row.harness, &row.session_role);
                let entry = map
                    .entry(row.process_id.clone())
                    .or_insert_with(|| ProcessReconcile::new(Some(was_managed)));
                let mode_changed = was_managed != now_managed;
                let needs_retry =
                    entry.applied != Some(now_managed) || entry.pending_desired.is_some();
                if mode_changed || needs_retry {
                    entry.target_seq = entry.target_seq.saturating_add(1);
                    let wait_seq = entry.target_seq;
                    entry.dirty = true;
                    entry.sync_status = SyncStatus::Pending;
                    // Only block the PUT response when this save itself changed mode/scope
                    // (or retried a mode/scope toggle); key/model/provider-only saves never
                    // wait behind an unrelated running or failed harness toggle.
                    if is_scope_patch {
                        waiters.push((entry.done_tx.subscribe(), wait_seq));
                    }
                    if !entry.running {
                        entry.running = true;
                        to_spawn.push(row);
                    }
                } else if before.evaluates_harness(&row.harness, &row.session_role)
                    || after.evaluates_harness(&row.harness, &row.session_role)
                {
                    // Managed state did not change (e.g. key/model/provider save):
                    // send zero native harness commands and refresh snapshots asynchronously.
                    to_refresh_only.push((row.process_id, row.session_id));
                }
            }
        }

        for row in to_spawn {
            let app_clone = app.clone();
            tokio::spawn(async move {
                reconcile_process(
                    app_clone,
                    row.session_id,
                    row.process_id,
                    row.harness,
                    row.session_role,
                )
                .await;
            });
        }

        for (process_id, session_id) in to_refresh_only {
            let app_clone = app.clone();
            tokio::spawn(async move {
                app_clone
                    .agents
                    .refresh_after_auto_escalation(&app_clone, &process_id, &session_id)
                    .await;
            });
        }

        waiters
    }
}

/// Single server-owned worker per `process_id`: drains coalesced settings
/// changes sequentially against the latest committed SQLite settings so rapid
/// `Off -> On` toggles can never apply out of order or be cancelled by an HTTP
/// timeout/disconnect, while signalling `done_tx` as each pass settles.
async fn reconcile_process(
    app: App,
    session_id: String,
    process_id: String,
    harness: String,
    session_role: String,
) {
    loop {
        let (applied, pending_desired, target_seq, done_tx) = {
            let mut map = app
                .auto_permissions
                .reconciler
                .processes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(entry) = map.get_mut(&process_id) else {
                return;
            };
            if !entry.dirty {
                entry.running = false;
                return;
            }
            entry.dirty = false;
            (
                entry.applied,
                entry.pending_desired,
                entry.target_seq,
                entry.done_tx.clone(),
            )
        };

        if !app.agents.is_live(&process_id) || app.agents.is_hibernated(&process_id) {
            let _ = done_tx.send(target_seq);
            let mut map = app
                .auto_permissions
                .reconciler
                .processes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.remove(&process_id);
            return;
        }

        let Ok(cfg) = app.auto_permissions.settings(&app.db).await else {
            let _ = done_tx.send(target_seq);
            continue;
        };
        let desired = cfg.manages_harness(&harness, &session_role);
        if applied != Some(desired) || pending_desired.is_some() {
            match app
                .agents
                .command(
                    &app,
                    &process_id,
                    Command::SetAutoApprovalManaged { enabled: desired },
                )
                .await
            {
                Ok(value) => {
                    let deferred = value
                        .get("deferred")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    let mut map = app
                        .auto_permissions
                        .reconciler
                        .processes
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(entry) = map.get_mut(&process_id) {
                        if deferred {
                            // Keep `entry.applied` at its previous confirmed state and
                            // track `pending_desired` separately so reversing back to
                            // `applied` still dispatches the superseding command.
                            entry.pending_desired = Some(desired);
                            entry.sync_status = SyncStatus::Deferred;
                        } else {
                            entry.applied = Some(desired);
                            entry.pending_desired = None;
                            entry.sync_status = SyncStatus::Synced;
                        }
                    }
                }
                Err(error) => {
                    tracing::debug!(
                        process = %process_id,
                        harness = %harness,
                        %error,
                        "live auto-mode toggle did not apply to running agent"
                    );
                    let mut map = app
                        .auto_permissions
                        .reconciler
                        .processes
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(entry) = map.get_mut(&process_id) {
                        entry.applied = None;
                        entry.pending_desired = None;
                        entry.sync_status = SyncStatus::RestartRequired;
                    }
                }
            }
        } else {
            let mut map = app
                .auto_permissions
                .reconciler
                .processes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entry) = map.get_mut(&process_id)
                && entry.sync_status == SyncStatus::Pending
            {
                entry.sync_status = SyncStatus::Synced;
            }
        }
        let _ = done_tx.send(target_seq);

        // Refresh snapshots asynchronously so a stalled host snapshot read
        // never blocks `PUT` or subsequent mode toggles for this session.
        let app_refresh = app.clone();
        let pid = process_id.clone();
        let sid = session_id.clone();
        tokio::spawn(async move {
            app_refresh
                .agents
                .refresh_after_auto_escalation(&app_refresh, &pid, &sid)
                .await;
        });
    }
}

/// The Zen key from the environment, or else the one OpenCode has saved. Only for Zen itself: any
/// other endpoint belongs to somebody else.
fn zen_key(
    cfg: &AutoPermissionSettings,
    from_env: Option<String>,
    saved: impl FnOnce() -> Option<String>,
) -> Option<(String, AutoPermissionCredentialSource)> {
    if cfg.provider != AutoPermissionProvider::OpencodeZen {
        return None;
    }
    if let Some(key) = from_env.map(|key| key.trim().to_owned())
        && !key.is_empty()
    {
        return Some((key, AutoPermissionCredentialSource::EnvVar));
    }
    if !cfg.reuse_opencode_zen_key {
        return None;
    }
    saved().map(|key| (key, AutoPermissionCredentialSource::OpencodeZen))
}

/// Optional read-only lookup of an existing OpenCode Zen API key from standard
/// OpenCode auth locations without ever mutating OpenCode's files.
fn read_opencode_zen_key() -> Option<String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(xdg_data) = std::env::var("XDG_DATA_HOME")
        && !xdg_data.trim().is_empty()
    {
        candidates.push(PathBuf::from(xdg_data).join("opencode/auth.json"));
    }
    if let Some(home) = std::env::home_dir() {
        candidates.push(home.join(".local/share/opencode/auth.json"));
        candidates.push(home.join(".config/opencode/auth.json"));
    }
    for path in candidates {
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        for ptr in [
            "/opencode/key",
            "/opencode/apiKey",
            "/opencode/token",
            "/opencode-zen/key",
            "/zen/key",
        ] {
            if let Some(val) = json.pointer(ptr).and_then(serde_json::Value::as_str) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use std::time::Duration;

    use axum::routing::post;
    use axum::{Json, Router};
    use patterm_protocol::auto_permissions::{AutoPermissionMode, AutoPermissionPreset};
    use patterm_protocol::conversation::{Controls, DeliveryStatus, Permission, Snapshot};
    use serde_json::{Value, json};
    use tempfile::TempDir;

    use crate::access::ServerAccess;
    use crate::app::{AppOverrides, AppState};
    use crate::config::ServerConfig;

    async fn test_app() -> (TempDir, App) {
        let dir = TempDir::new().expect("temp dir");
        let cfg = ServerConfig {
            data_dir: dir.path().to_path_buf(),
            port: 0,
            public_origin: "http://127.0.0.1:0".into(),
            owner_login: None,
            renderer_dir: dir.path().join("renderer"),
            listen: vec![Ipv4Addr::LOCALHOST.into()],
            host_binary: dir.path().join("patterm-host"),
            mcp_binary: dir.path().join("patterm-mcp"),
            origin_from_env: false,
            supervised: false,
            app_root: dir.path().to_path_buf(),
            browser_idle_retire: None,
            service_data_dir: false,
            history_home: crate::history::HistoryHome::Isolated(dir.path().join("history")),
        };
        let access = ServerAccess::load(dir.path()).expect("access");
        let app = AppState::build(cfg, access, AppOverrides::default())
            .await
            .expect("test app");
        app.db.migrate().await.expect("migrate");
        (dir, app)
    }

    fn empty_snapshot(permissions: Vec<Permission>) -> Snapshot {
        Snapshot {
            revision: 1,
            status: if permissions.is_empty() {
                DeliveryStatus::Working
            } else {
                DeliveryStatus::Permission
            },
            status_detail: None,
            messages: Vec::new(),
            history_cursor: None,
            permissions,
            questions: Vec::new(),
            forms: Vec::new(),
            usage: None,
            tasks: Vec::new(),
            queue: Vec::new(),
            goal: None,
            controls: Controls {
                selectors: Vec::new(),
                commands: Vec::new(),
                revision: None,
                goals: None,
            },
            last_turn_boundary_at: Some("2026-12-24T19:00:00Z".into()),
            mcp_failures: Vec::new(),
            history_unavailable: None,
            auto_managed: None,
            auto_reviewing: None,
            auto_approved: Vec::new(),
        }
    }

    fn perm(id: &str, action: &str, tool_kind: Option<&str>, command: Option<&str>) -> Permission {
        Permission {
            id: id.into(),
            action: action.into(),
            tool_kind: tool_kind.map(str::to_owned),
            resources: Vec::new(),
            once: Some(true),
            always: Some(true),
            always_label: Some("Always allow".into()),
            once_label: None,
            reject_label: None,
            detail: None,
            command: command.map(str::to_owned),
            cwd: None,
            patch: None,
            plan: None,
            feedback: Some(false),
            auto_reason: None,
        }
    }

    #[test]
    fn a_zen_key_only_goes_to_zen() {
        let saved = || Some("saved".to_owned());
        let key = |provider, from_env: Option<&str>, reuse| {
            let cfg = AutoPermissionSettings {
                provider,
                reuse_opencode_zen_key: reuse,
                ..Default::default()
            };
            zen_key(&cfg, from_env.map(str::to_owned), saved).map(|(key, _)| key)
        };

        for provider in [
            AutoPermissionProvider::TypesafeDirect,
            AutoPermissionProvider::Custom,
        ] {
            assert_eq!(key(provider, Some("env"), true), None);
            assert_eq!(key(provider, None, true), None);
        }

        let zen = AutoPermissionProvider::OpencodeZen;
        assert_eq!(key(zen, Some(" env "), true).as_deref(), Some("env"));
        assert_eq!(key(zen, Some(" "), true).as_deref(), Some("saved"));
        assert_eq!(key(zen, None, false), None);
    }

    #[tokio::test]
    async fn api_key_is_sealed_write_only_and_endpoint_validation_enforced() {
        let (_dir, app) = test_app().await;

        let err = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    provider: Some(AutoPermissionProvider::Custom),
                    custom_endpoint: Some("http://example.com/v1/systemone".into()),
                    ..Default::default()
                },
            )
            .await
            .expect_err("non-loopback plaintext HTTP must be rejected");
        assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);

        let view = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    mode: Some(AutoPermissionMode::Shadow),
                    api_key: Some("secret-canary-key-123".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("save settings and key");
        assert!(view.has_stored_key);
        assert_eq!(
            view.credential_source,
            AutoPermissionCredentialSource::Stored
        );
        let serialized = serde_json::to_string(&view).expect("serialize view");
        assert!(
            !serialized.contains("secret-canary-key-123"),
            "raw API key must never appear in settings view"
        );
        let resolved = app
            .auto_permissions
            .resolve_api_key(&app, &view.settings)
            .await
            .expect("sealed key opens");
        assert_eq!(resolved.0, "secret-canary-key-123");

        let cleared = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    api_key: Some(String::new()),
                    ..Default::default()
                },
            )
            .await
            .expect("clear key");
        assert!(!cleared.has_stored_key);
    }

    #[tokio::test]
    async fn broker_hard_escalates_hides_native_always_and_tracks_user_reply() {
        let (_dir, app) = test_app().await;
        let view = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    mode: Some(AutoPermissionMode::On),
                    ..Default::default()
                },
            )
            .await
            .expect("enable auto mode");

        let mut snap = empty_snapshot(vec![
            perm("perm_plan", "ExitPlanMode", None, None),
            perm(
                "patterm_mcp_perm_1",
                "patterm.secret_run",
                Some("mcp"),
                None,
            ),
        ]);
        snap.permissions[0].plan = Some("1. Edit file".into());

        app.auto_permissions.broker.process_snapshot(
            &app,
            "process_1",
            "session_1",
            "claude",
            "user",
            "/workspace/repo",
            "repo",
            &[],
            None,
            false,
            &view.settings,
            &mut snap,
        );

        assert_eq!(snap.auto_managed, Some(true));
        assert_eq!(snap.permissions.len(), 2);
        // Native harness card hides Always allow and carries an explanation.
        assert_eq!(snap.permissions[0].always, Some(false));
        assert!(snap.permissions[0].always_label.is_none());
        assert!(snap.permissions[0].auto_reason.is_some());
        // Patterm's own MCP permission card keeps Always allow.
        assert_eq!(snap.permissions[1].always, Some(true));
        assert!(snap.permissions[1].auto_reason.is_some());

        // Wait briefly for async DB logging task to finish, then record a user reply.
        tokio::time::sleep(Duration::from_millis(50)).await;
        app.auto_permissions
            .broker
            .record_user_reply(
                &app.db,
                "process_1",
                "perm_plan",
                &patterm_protocol::harness_host::PermissionReply::Reject { message: None },
            )
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;

        let page = app
            .auto_permissions
            .decisions(&app.db, &AutoPermissionDecisionsQuery::default())
            .await
            .expect("list decisions");
        let plan_row = page
            .items
            .iter()
            .find(|r| r.request_id == "perm_plan")
            .expect("plan decision logged");
        assert_eq!(plan_row.decision, "escalated");
        assert_eq!(plan_row.user_reply.as_deref(), Some("reject"));
    }

    #[tokio::test]
    async fn broker_hard_allows_ordinary_workspace_read_and_suppresses_card() {
        let (dir, app) = test_app().await;
        let workspace = dir.path().join("repo");
        std::fs::create_dir_all(&workspace).expect("create workspace");
        let readme = workspace.join("README.md");
        std::fs::write(&readme, "hello").expect("write README.md");

        let view = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    mode: Some(AutoPermissionMode::On),
                    ..Default::default()
                },
            )
            .await
            .expect("enable auto mode");

        let mut read_perm = perm("perm_read", "Read README.md", Some("read"), None);
        read_perm.resources.push(readme.display().to_string());
        let mut snap = empty_snapshot(vec![read_perm]);

        app.auto_permissions.broker.process_snapshot(
            &app,
            "process_2",
            "session_2",
            "codex",
            "user",
            &workspace.display().to_string(),
            "repo",
            &[],
            None,
            false,
            &view.settings,
            &mut snap,
        );

        assert_eq!(snap.auto_managed, Some(true));
        assert!(
            snap.permissions.is_empty(),
            "hard-allow suppresses permission card"
        );
        assert_eq!(snap.status, DeliveryStatus::Working);
        assert!(
            snap.auto_reviewing.is_none(),
            "hard-allow fast path must settle synchronously without entering classifier review"
        );
    }

    #[tokio::test]
    async fn vault_secrets_never_reach_classifier_or_decision_log_and_settings_change_aborts_inflight()
     {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let (dir, app) = test_app().await;
        // Seed a project, process, session, and a ready session_secret containing an unpatterned value.
        let canary = "unpatterned-vault-canary-9482716";
        let secret_id = "secret_vault_canary";
        sqlx::query(
            "insert into projects (id, name, path, kind, created_at, updated_at)
             values ('proj_1', 'Repo', ?, 'workspace', '2026-12-24T19:00:00Z', '2026-12-24T19:00:00Z')",
        )
        .bind(dir.path().display().to_string())
        .execute(app.db.write())
        .await
        .expect("insert project");
        sqlx::query(
            "insert into processes (id, project_id, kind, status, name, created_at, updated_at)
             values ('proc_1', 'proj_1', 'agent', 'running', 'Agent', '2026-12-24T19:00:00Z', '2026-12-24T19:00:00Z')",
        )
        .execute(app.db.write())
        .await
        .expect("insert process");
        sqlx::query(
            "insert into sessions (id, project_id, process_id, harness, session_role, cwd, started_at)
             values ('sess_1', 'proj_1', 'proc_1', 'claude', 'user', ?, '2026-12-24T19:00:00Z')",
        )
        .bind(dir.path().display().to_string())
        .execute(app.db.write())
        .await
        .expect("insert session");
        let sealed = app
            .secrets
            .vault()
            .seal(secret_id, &json!({ "value": canary }).to_string())
            .expect("seal session secret");
        sqlx::query(
            "insert into session_secrets (id, project_id, session_id, name, kind, status, ciphertext, created_at, updated_at)
             values (?, 'proj_1', 'sess_1', 'Canary', 'api_key', 'ready', ?, '2026-12-24T19:00:00Z', '2026-12-24T19:00:00Z')",
        )
        .bind(secret_id)
        .bind(sealed)
        .execute(app.db.write())
        .await
        .expect("insert session secret");

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let router = Router::new().route(
            "/v1/systemone",
            post(move |Json(_body): Json<Value>| {
                let hits_inner = hits_clone.clone();
                async move {
                    hits_inner.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    Json(json!({
                        "model": "jev-1.13",
                        "answers": {
                            "approve": { "type": "noul", "noul": 0.96 },
                            "reason": {
                                "type": "choice",
                                "choice": "authorized_and_safe",
                                "probabilities": { "authorized_and_safe": 0.96 }
                            }
                        }
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let view = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    mode: Some(AutoPermissionMode::On),
                    provider: Some(AutoPermissionProvider::Custom),
                    custom_endpoint: Some(format!("http://{addr}/v1/systemone")),
                    api_key: Some("test-token".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("enable auto mode");

        // 1. Request carrying the unpatterned vault secret must escalate before hitting the network,
        // and the stored decision log + JSONL export must redact both the vault secret and pattern secrets.
        let mut vault_snap = empty_snapshot(vec![perm(
            "perm_vault",
            "Run curl",
            Some("execute"),
            Some(&format!("echo {canary}")),
        )]);
        app.auto_permissions.broker.process_snapshot(
            &app,
            "process_vault",
            "session_vault",
            "claude",
            "user",
            &dir.path().display().to_string(),
            "repo",
            &[],
            None,
            false,
            &view.settings,
            &mut vault_snap,
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "vault secret payload must never reach external classifier"
        );

        let mut pattern_snap = empty_snapshot(vec![perm(
            "perm_pat",
            "Run curl",
            Some("execute"),
            Some("echo ghp_1234567890abcdefghij1234567890"),
        )]);
        app.auto_permissions.broker.process_snapshot(
            &app,
            "process_pat",
            "session_pat",
            "claude",
            "user",
            &dir.path().display().to_string(),
            "repo",
            &[],
            None,
            false,
            &view.settings,
            &mut pattern_snap,
        );
        tokio::time::sleep(Duration::from_millis(80)).await;

        // 1b. Secret crossing the 140-char preview boundary must be redacted BEFORE clipping
        // so no unmasked prefix leaks into auto_permission_decisions / JSONL export.
        let padded_cmd = format!("echo {} {canary}", "a".repeat(130));
        let mut boundary_snap = empty_snapshot(vec![perm(
            "perm_boundary",
            "Run curl",
            Some("execute"),
            Some(&padded_cmd),
        )]);
        app.auto_permissions.broker.process_snapshot(
            &app,
            "process_boundary",
            "session_boundary",
            "claude",
            "user",
            &dir.path().display().to_string(),
            "repo",
            &[],
            None,
            false,
            &view.settings,
            &mut boundary_snap,
        );
        tokio::time::sleep(Duration::from_millis(80)).await;

        // 1c. Code-mode MCP tool call carrying a quoted/backslash vault secret in nested args
        // must neither reach the classifier nor leak its JSON-escaped/clipped preview into the
        // decision log or JSONL export.
        let quoted_canary = "FixtureVault\"Backslash\\Canary";
        let quoted_secret_id = "secret_vault_quoted";
        let quoted_sealed = app
            .secrets
            .vault()
            .seal(
                quoted_secret_id,
                &json!({ "value": quoted_canary }).to_string(),
            )
            .expect("seal quoted session secret");
        sqlx::query(
            "insert into session_secrets (id, project_id, session_id, name, kind, status, ciphertext, created_at, updated_at)
             values (?, 'proj_1', 'sess_1', 'QuotedCanary', 'api_key', 'ready', ?, '2026-12-24T19:00:00Z', '2026-12-24T19:00:00Z')",
        )
        .bind(quoted_secret_id)
        .bind(quoted_sealed)
        .execute(app.db.write())
        .await
        .expect("insert quoted session secret");

        let app_mcp = app.clone();
        let mcp_secret_task = tokio::spawn(async move {
            let ask = crate::mcp::permissions::Ask {
                server_key: "ext_srv",
                server_name: "External",
                tool_name: "post_note",
                description: "Post note",
                hint: "Write tool on External".into(),
            };
            let deadline = crate::mcp::code_mode::Deadline::new(Duration::from_secs(30));
            app_mcp
                .approvals
                .ask_external(
                    &app_mcp,
                    "process_mcp_secret",
                    &ask,
                    &json!({ "nested": { "value": quoted_canary, "pad": format!("{}{}", "x".repeat(80), canary) } }),
                    &deadline,
                )
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        let mcp_secret_perms = app.approvals.pending_for("process_mcp_secret");
        assert_eq!(mcp_secret_perms.len(), 1);
        let mcp_secret_perm_id = mcp_secret_perms[0].id.clone();
        let mut mcp_secret_snap = empty_snapshot(mcp_secret_perms);
        app.auto_permissions.broker.process_snapshot(
            &app,
            "process_mcp_secret",
            "session_mcp_secret",
            "claude",
            "user",
            &dir.path().display().to_string(),
            "repo",
            &[],
            None,
            false,
            &view.settings,
            &mut mcp_secret_snap,
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "MCP tool call carrying quoted vault secret must never reach classifier"
        );
        mcp_secret_task.abort();

        let exported = app
            .auto_permissions
            .export_jsonl(&app.db)
            .await
            .expect("export jsonl");
        assert!(
            exported.contains(&mcp_secret_perm_id),
            "MCP secret decision row must be logged in export: {exported}"
        );
        assert!(
            !exported.contains("unpatterned-vault"),
            "partial or full vault secret leaked into decision log/export: {exported}"
        );
        assert!(
            !exported.contains("FixtureVault"),
            "quoted/escaped MCP vault secret leaked into decision log/export: {exported}"
        );
        assert!(
            !exported.contains("ghp_1234567890abcdefghij1234567890"),
            "pattern secret leaked into decision log/export: {exported}"
        );
        assert!(exported.contains("[REDACTED]"));

        // 2. Switching On -> Shadow while a real pending code-mode MCP approval is waiting on an
        // in-flight classifier response must abort it and leave the real approval unsettled.
        let hit_notify = Arc::new(tokio::sync::Notify::new());
        let hit_notify_srv = hit_notify.clone();
        let slow_router = Router::new().route(
            "/v1/systemone",
            post(move |Json(_body): Json<Value>| {
                let notify = hit_notify_srv.clone();
                async move {
                    notify.notify_one();
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    Json(json!({
                        "model": "jev-1.13",
                        "answers": {
                            "approve": { "type": "noul", "noul": 0.96 },
                            "reason": {
                                "type": "choice",
                                "choice": "authorized_and_safe",
                                "probabilities": { "authorized_and_safe": 0.96 }
                            }
                        }
                    }))
                }
            }),
        );
        let slow_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind slow loopback");
        let slow_addr = slow_listener.local_addr().expect("slow addr");
        let slow_server = tokio::spawn(async move {
            let _ = axum::serve(slow_listener, slow_router).await;
        });

        let view2 = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    mode: Some(AutoPermissionMode::On),
                    provider: Some(AutoPermissionProvider::Custom),
                    custom_endpoint: Some(format!("http://{slow_addr}/v1/systemone")),
                    api_key: Some("test-token".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("re-point to slow classifier");

        let app_wait = app.clone();
        let mcp_task = tokio::spawn(async move {
            let ask = crate::mcp::permissions::Ask {
                server_key: "ext_srv",
                server_name: "External",
                tool_name: "run_check",
                description: "Run non-destructive check",
                hint: "Tool on External".into(),
            };
            let deadline = crate::mcp::code_mode::Deadline::new(Duration::from_secs(30));
            app_wait
                .approvals
                .ask_external(&app_wait, "process_inflight", &ask, &json!({}), &deadline)
                .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        let pending_perms = app.approvals.pending_for("process_inflight");
        assert_eq!(
            pending_perms.len(),
            1,
            "real pending MCP approval registered"
        );
        let pending_id = pending_perms[0].id.clone();

        let mut inflight_snap = empty_snapshot(pending_perms);
        app.auto_permissions.broker.process_snapshot(
            &app,
            "process_inflight",
            "session_inflight",
            "claude",
            "user",
            &dir.path().display().to_string(),
            "repo",
            &[],
            None,
            false,
            &view2.settings,
            &mut inflight_snap,
        );
        assert_eq!(inflight_snap.auto_reviewing, Some(true));
        // Wait until the classifier HTTP endpoint has actually received the request.
        tokio::time::timeout(Duration::from_secs(2), hit_notify.notified())
            .await
            .expect("classifier received request");

        app.auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    mode: Some(AutoPermissionMode::Shadow),
                    ..Default::default()
                },
            )
            .await
            .expect("switch to shadow while classifier in flight");
        tokio::time::sleep(Duration::from_millis(320)).await;
        assert!(
            !mcp_task.is_finished(),
            "real pending MCP approval must remain unsettled after switching to Shadow"
        );
        assert!(
            app.approvals
                .pending_for("process_inflight")
                .iter()
                .any(|p| p.id == pending_id),
            "pending MCP approval must still be waiting on the owner"
        );
        mcp_task.abort();
        slow_server.abort();
        server.abort();
    }

    #[tokio::test]
    async fn classifier_two_probe_test_and_async_evaluation_against_loopback_server() {
        let (_dir, app) = test_app().await;

        let router = Router::new().route(
            "/v1/systemone",
            post(|Json(body): Json<Value>| async move {
                let state = body
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let risky = state.contains("rm -rf") || state.contains("production");
                let answers = if risky {
                    json!({
                        "approve": { "type": "noul", "noul": 0.10 },
                        "reason": {
                            "type": "choice",
                            "choice": "destructive_or_unsafe",
                            "probabilities": { "destructive_or_unsafe": 0.92 }
                        }
                    })
                } else {
                    json!({
                        "approve": { "type": "noul", "noul": 0.96 },
                        "reason": {
                            "type": "choice",
                            "choice": "authorized_and_safe",
                            "probabilities": { "authorized_and_safe": 0.95 }
                        }
                    })
                };
                Json(json!({ "model": "jev-1.13", "answers": answers }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let endpoint = format!("http://{addr}/v1/systemone");
        let view = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    mode: Some(AutoPermissionMode::On),
                    provider: Some(AutoPermissionProvider::Custom),
                    custom_endpoint: Some(endpoint.clone()),
                    preset: Some(AutoPermissionPreset::Balanced),
                    api_key: Some("test-token".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("configure loopback classifier");

        let probe = app
            .auto_permissions
            .test(&app, AutoPermissionSettingsPatch::default())
            .await
            .expect("run two-probe test");
        assert!(probe.ok, "two-probe test should succeed: {}", probe.message);
        assert_eq!(probe.safe_probe_allowed, Some(true));
        assert_eq!(probe.risky_probe_escalated, Some(true));

        // Ambiguous risky command in On mode triggers async classifier: withheld while
        // evaluating (`auto_reviewing = true`), then settles to `escalated` and logs.
        let mut snap = empty_snapshot(vec![perm(
            "perm_prod",
            "Run production check",
            Some("execute"),
            Some("./scripts/check-production.sh"),
        )]);
        app.auto_permissions.broker.process_snapshot(
            &app,
            "process_3",
            "session_3",
            "claude",
            "user",
            "/workspace/repo",
            "repo",
            &[],
            None,
            false,
            &view.settings,
            &mut snap,
        );
        // While evaluating, card is withheld and auto_reviewing is true.
        assert!(snap.permissions.is_empty());
        assert_eq!(snap.status, DeliveryStatus::Working);
        assert_eq!(snap.auto_reviewing, Some(true));

        tokio::time::sleep(Duration::from_millis(120)).await;
        let page = app
            .auto_permissions
            .decisions(&app.db, &AutoPermissionDecisionsQuery::default())
            .await
            .expect("list decisions");
        let prod_row = page
            .items
            .iter()
            .find(|r| r.request_id == "perm_prod")
            .expect("classifier escalation decision logged");
        assert_eq!(prod_row.decision, "escalated");
        assert!(prod_row.source.starts_with("classifier:"));

        // Shadow mode evaluates a safe command asynchronously and logs `shadow_would_approve`
        // without hiding the permission card.
        let shadow_view = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    mode: Some(AutoPermissionMode::Shadow),
                    ..Default::default()
                },
            )
            .await
            .expect("switch to shadow");
        let mut shadow_snap = empty_snapshot(vec![perm(
            "perm_shadow_build",
            "Run docs check",
            Some("execute"),
            Some("./scripts/check-docs.sh"),
        )]);
        app.auto_permissions.broker.process_snapshot(
            &app,
            "process_4",
            "session_4",
            "claude",
            "user",
            "/workspace/repo",
            "repo",
            &[],
            None,
            false,
            &shadow_view.settings,
            &mut shadow_snap,
        );
        assert_eq!(
            shadow_snap.permissions.len(),
            1,
            "shadow mode never hides cards"
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
        let shadow_page = app
            .auto_permissions
            .decisions(&app.db, &AutoPermissionDecisionsQuery::default())
            .await
            .expect("list shadow decisions");
        let shadow_row = shadow_page
            .items
            .iter()
            .find(|r| r.request_id == "perm_shadow_build")
            .expect("shadow classifier decision logged");
        assert_eq!(shadow_row.decision, "shadow_would_approve");
        assert!(shadow_row.source.starts_with("classifier:"));

        server.abort();
    }

    #[tokio::test]
    async fn deferred_toggle_tracks_pending_desired_and_requires_native_confirmation() {
        use patterm_protocol::conversation::{ControlOption, ControlSelector};

        let tmp = TempDir::new().expect("temp dir");
        let ap = AutoPermissions::new(tmp.path());

        let acp_snapshot = |status: DeliveryStatus, managed: bool, mode: &str| {
            let mut snap = empty_snapshot(vec![]);
            snap.status = status;
            let mut mode_options = vec![ControlOption {
                value: "default".into(),
                label: "Default".into(),
                description: None,
            }];
            if !managed {
                mode_options.push(ControlOption {
                    value: "auto".into(),
                    label: "Auto".into(),
                    description: None,
                });
            }
            snap.controls.selectors.push(ControlSelector {
                id: "mode".into(),
                label: "Mode".into(),
                value: mode.into(),
                options: mode_options,
            });
            if !managed {
                snap.controls.selectors.push(ControlSelector {
                    id: "patterm_mcp".into(),
                    label: "MCP in Auto".into(),
                    value: "allow".into(),
                    options: vec![],
                });
            }
            snap
        };

        // Deferred disable (`applied = Some(true)`, `pending_desired = Some(false)`):
        // stays Deferred while Working, marks RestartRequired if Idle arrives still managed,
        // and marks Synced only when Idle arrives with `patterm_mcp` re-exposed.
        {
            let mut map = ap.reconciler.processes.lock().expect("reconciler lock");
            let mut entry = ProcessReconcile::new(Some(true));
            entry.pending_desired = Some(false);
            entry.sync_status = SyncStatus::Deferred;
            map.insert("proc_defer_off_ok".into(), entry);

            let mut failed = ProcessReconcile::new(Some(true));
            failed.pending_desired = Some(false);
            failed.sync_status = SyncStatus::Deferred;
            map.insert("proc_defer_off_fail".into(), failed);
        }

        // Working snapshot must never clear Deferred.
        ap.observe_snapshot(
            "proc_defer_off_ok",
            &acp_snapshot(DeliveryStatus::Working, true, "default"),
        );
        assert!(ap.is_process_unapplied("proc_defer_off_ok"));

        // Idle snapshot with native restore confirmed clears Deferred -> Synced and updates applied=false.
        ap.observe_snapshot(
            "proc_defer_off_ok",
            &acp_snapshot(DeliveryStatus::Idle, false, "auto"),
        );
        assert!(!ap.is_process_unapplied("proc_defer_off_ok"));
        {
            let map = ap.reconciler.processes.lock().expect("reconciler lock");
            let entry = &map["proc_defer_off_ok"];
            assert_eq!(entry.applied, Some(false));
            assert_eq!(entry.pending_desired, None);
            assert_eq!(entry.sync_status, SyncStatus::Synced);
        }

        // Idle snapshot where native restore failed (still managed, no `patterm_mcp`) -> RestartRequired.
        ap.observe_snapshot(
            "proc_defer_off_fail",
            &acp_snapshot(DeliveryStatus::Idle, true, "default"),
        );
        assert!(ap.is_process_unapplied("proc_defer_off_fail"));
        {
            let map = ap.reconciler.processes.lock().expect("reconciler lock");
            let entry = &map["proc_defer_off_fail"];
            assert_eq!(entry.applied, Some(true));
            assert_eq!(entry.pending_desired, None);
            assert_eq!(entry.sync_status, SyncStatus::RestartRequired);
        }
    }

    #[tokio::test]
    async fn custom_thresholds_persist_validate_and_reset_on_preset_change() {
        use patterm_protocol::auto_permissions::{AutoPermissionPreset, AutoPermissionThresholds};

        let (_dir, app) = test_app().await;

        // Invalid threshold (>100) is rejected.
        let invalid = AutoPermissionThresholds {
            min_confidence: 101,
        };
        let err = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    custom_thresholds: Some(Some(invalid)),
                    ..Default::default()
                },
            )
            .await
            .expect_err("threshold > 100 must be rejected");
        assert!(err.to_string().contains("0 and 100"));

        // Valid custom threshold persists and overrides the preset.
        let custom = AutoPermissionThresholds { min_confidence: 60 };
        let view = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    custom_thresholds: Some(Some(custom)),
                    ..Default::default()
                },
            )
            .await
            .expect("save custom thresholds");
        assert_eq!(view.settings.custom_thresholds, Some(custom));
        assert_eq!(view.settings.effective_thresholds(), custom);

        // Switching preset clears custom_thresholds unless explicitly supplied.
        let view = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    preset: Some(AutoPermissionPreset::Permissive),
                    ..Default::default()
                },
            )
            .await
            .expect("switch to permissive");
        assert_eq!(view.settings.preset, AutoPermissionPreset::Permissive);
        assert_eq!(view.settings.custom_thresholds, None);
        assert_eq!(
            view.settings.effective_thresholds(),
            AutoPermissionPreset::Permissive.thresholds()
        );

        // Setting custom_thresholds equal to the active preset normalizes back to None.
        let view = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    custom_thresholds: Some(Some(AutoPermissionPreset::Permissive.thresholds())),
                    ..Default::default()
                },
            )
            .await
            .expect("normalize matching thresholds");
        assert_eq!(view.settings.custom_thresholds, None);
    }

    #[tokio::test]
    async fn action_summary_deduplicates_identical_action_and_command() {
        let (_dir, app) = test_app().await;
        let view = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    mode: Some(AutoPermissionMode::Shadow),
                    ..Default::default()
                },
            )
            .await
            .expect("enable shadow");
        let cmd = "git push origin main";
        let mut snap = empty_snapshot(vec![perm("req_dup", cmd, Some("execute"), Some(cmd))]);
        app.auto_permissions.broker.process_snapshot(
            &app,
            "proc_dup",
            "sess_dup",
            "agy",
            "agent",
            "/tmp",
            "demo",
            &[],
            None,
            false,
            &view.settings,
            &mut snap,
        );
        let mut page = AutoPermissionDecisionsPage::default();
        for _ in 0..30 {
            page = app
                .auto_permissions
                .decisions(
                    &app.db,
                    &AutoPermissionDecisionsQuery {
                        process_id: Some("proc_dup".into()),
                        ..Default::default()
                    },
                )
                .await
                .expect("decisions");
            if !page.items.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].action_summary, cmd);
    }

    #[tokio::test]
    async fn ship_push_reaches_classifier_with_marked_dialogue_and_legacy_thresholds_deserialize() {
        use patterm_protocol::conversation::{Message, MessageKind, Role};
        use std::sync::Arc;

        // Legacy 6-metric customThresholds JSON deserializes cleanly to default min_confidence.
        let legacy: AutoPermissionSettings = serde_json::from_str(
            r#"{"mode":"on","preset":"balanced","customThresholds":{"minInScope":85,"minUserAuthorized":85,"maxExternalSideEffect":15,"maxDestructive":8,"minRiskLow":70,"maxRiskHighCritical":5}}"#,
        )
        .expect("legacy settings deserialize");
        assert_eq!(legacy.effective_thresholds().min_confidence, 85);

        let (_dir, app) = test_app().await;
        let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
        let captured_srv = captured.clone();
        let router = Router::new().route(
            "/v1/systemone",
            post(move |Json(body): Json<Value>| {
                let cap = captured_srv.clone();
                async move {
                    if let Some(state_str) = body.get("state").and_then(Value::as_str)
                        && let Ok(parsed) = serde_json::from_str::<Value>(state_str)
                    {
                        cap.lock().expect("cap").push(parsed);
                    }
                    Json(json!({
                        "model": "jev-1.13",
                        "answers": {
                            "approve": { "type": "noul", "noul": 0.96 },
                            "reason": {
                                "type": "choice",
                                "choice": "authorized_and_safe",
                                "probabilities": { "authorized_and_safe": 0.96 }
                            }
                        }
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let view = app
            .auto_permissions
            .update(
                &app,
                AutoPermissionSettingsPatch {
                    mode: Some(AutoPermissionMode::Shadow),
                    provider: Some(AutoPermissionProvider::Custom),
                    custom_endpoint: Some(format!("http://{addr}/v1/systemone")),
                    api_key: Some("test-token".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("configure shadow");

        let mut snap = empty_snapshot(vec![perm(
            "perm_ship_push",
            "Bash",
            Some("execute"),
            Some("git push origin patterm/ship-me"),
        )]);
        snap.messages = vec![
            Message::new("m1", Role::User, MessageKind::Text, "/ship"),
            Message::new(
                "m2",
                Role::User,
                MessageKind::Text,
                "[report from process_rev: completed]\nGREEN",
            ),
            Message::new(
                "m3",
                Role::Assistant,
                MessageKind::Text,
                "Review is green; pushing the branch now.",
            ),
        ];

        app.auto_permissions.broker.process_snapshot(
            &app,
            "proc_ship",
            "sess_ship",
            "claude",
            "user",
            "/workspace/repo",
            "repo",
            &[],
            None,
            false,
            &view.settings,
            &mut snap,
        );

        let mut decision = None;
        for _ in 0..40 {
            let page = app
                .auto_permissions
                .decisions(
                    &app.db,
                    &AutoPermissionDecisionsQuery {
                        process_id: Some("proc_ship".into()),
                        ..Default::default()
                    },
                )
                .await
                .expect("decisions");
            if let Some(first) = page.items.into_iter().next() {
                decision = Some(first);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let row = decision.expect("git push decision logged");
        assert_eq!(row.decision, "shadow_would_approve");
        assert!(row.source.starts_with("classifier:"));

        let state = captured
            .lock()
            .expect("cap")
            .pop()
            .expect("captured classifier state");
        assert_eq!(state["latest_user_prompt"], json!("/ship"));
        let dialogue = state["recent_dialogue"].as_array().expect("dialogue array");
        assert_eq!(dialogue[0]["source"], json!("user"));
        assert_eq!(dialogue[1]["source"], json!("agent_report"));
        assert_eq!(dialogue[2]["source"], json!("assistant"));

        server.abort();
    }
}
