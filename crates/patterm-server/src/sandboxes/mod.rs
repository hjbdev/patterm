//! Sprites sandboxed agent workspaces: settings, vault token management,
//! source eligibility, SQLite persistence, async provisioning, prompt gating,
//! native resume recovery, explicit change retrieval, and verified destroy.

pub mod git;
pub mod lifecycle;
pub mod runtime;
pub mod settings;
pub mod source;
pub mod store;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use crate::util::lock;

/// Default Sprites 2 API base URL. Can be overridden via `PATTERM_SPRITES_API_URL`
/// for offline mock verification.
pub const DEFAULT_SPRITES_API_URL: &str = patterm_sandbox::DEFAULT_API_URL;

/// Prefix enforced on all Patterm-owned Sprites.
pub const DEFAULT_OWNED_PREFIX: &str = patterm_sandbox::DEFAULT_OWNED_PREFIX;

/// Default remote workspace root inside a Sprite (writable & durable under the
/// Sprite user's home directory).
pub const DEFAULT_REMOTE_DIR: &str = "/home/sprite/patterm-workspace";

/// Server-owned state for live sandbox provisioning tasks and runtime bridges.
pub struct Sandboxes {
    data_dir: PathBuf,
    api_url: String,
    owned_prefix: String,
    /// In-flight provisioning cancellation triggers, keyed by `sandbox_id`.
    cancels: Mutex<HashMap<String, watch::Sender<bool>>>,
    /// Live host-side runtime bridges (Codex WS bridge or Claude Unix IPC server),
    /// keyed by `sandbox_id`.
    bridges: Mutex<HashMap<String, runtime::ActiveBridge>>,
    /// Per-sandbox async mutex serializing host Git mutations (import, push, PR)
    /// to prevent concurrent double submissions and ref update races.
    git_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Sandboxes {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        let api_url = std::env::var("PATTERM_SPRITES_API_URL")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_SPRITES_API_URL.to_owned());
        Self::with_api_url(data_dir, api_url)
    }

    pub fn with_api_url(data_dir: impl Into<PathBuf>, api_url: impl Into<String>) -> Self {
        Self {
            data_dir: data_dir.into(),
            api_url: api_url.into(),
            owned_prefix: DEFAULT_OWNED_PREFIX.to_owned(),
            cancels: Mutex::new(HashMap::new()),
            bridges: Mutex::new(HashMap::new()),
            git_locks: Mutex::new(HashMap::new()),
        }
    }

    pub fn sandboxes_dir(&self) -> PathBuf {
        self.data_dir.join("sandboxes")
    }

    pub fn api_url(&self) -> &str {
        &self.api_url
    }

    pub fn owned_prefix(&self) -> &str {
        &self.owned_prefix
    }

    pub(crate) fn register_cancel(&self, sandbox_id: &str) -> watch::Receiver<bool> {
        let (tx, rx) = watch::channel(false);
        lock(&self.cancels).insert(sandbox_id.to_owned(), tx);
        rx
    }

    pub(crate) fn trigger_cancel(&self, sandbox_id: &str) -> bool {
        if let Some(tx) = lock(&self.cancels).get(sandbox_id) {
            let _ = tx.send(true);
            true
        } else {
            false
        }
    }

    pub(crate) fn clear_cancel(&self, sandbox_id: &str) {
        lock(&self.cancels).remove(sandbox_id);
    }

    pub(crate) fn set_bridge(&self, sandbox_id: &str, bridge: runtime::ActiveBridge) {
        let previous = lock(&self.bridges).insert(sandbox_id.to_owned(), bridge);
        if let Some(previous) = previous {
            previous.close();
        }
    }

    pub(crate) fn close_bridge(&self, sandbox_id: &str) {
        if let Some(bridge) = lock(&self.bridges).remove(sandbox_id) {
            bridge.close();
        }
    }

    pub(crate) fn has_live_bridge(&self, sandbox_id: &str) -> bool {
        lock(&self.bridges)
            .get(sandbox_id)
            .is_some_and(runtime::ActiveBridge::is_connected)
    }

    pub(crate) fn git_lock(&self, sandbox_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = lock(&self.git_locks);
        Arc::clone(
            map.entry(sandbox_id.to_owned())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Closes all active runtime bridges when the server shuts down.
    pub fn shutdown(&self) {
        let bridges: Vec<runtime::ActiveBridge> =
            lock(&self.bridges).drain().map(|(_, b)| b).collect();
        for bridge in bridges {
            bridge.close();
        }
        let cancels: Vec<watch::Sender<bool>> =
            lock(&self.cancels).drain().map(|(_, tx)| tx).collect();
        for tx in cancels {
            let _ = tx.send(true);
        }
    }
}
