//! Settings › Conversation history: local-only imports, reset, and the
//! semantic-search model/index lifecycle.
//!
//! Every request is fenced to the settings host choice and to this page's
//! session. Choosing another host, leaving the page, disconnecting or
//! requiring sign-in clears what this page holds and drops any reply still
//! owed. A write is never queued or replayed after a drop. A paired host only
//! shows the explanation Vue shows: imports and semantic search stay on this
//! host, so no local data or action falls through to a paired selection.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::super::hosts::{HostPin, HostScope};
use super::{AppState, ConnState, SettingsConfirm, SettingsSection, Tab};
use crate::net::NetCommand;

const POLL_SECS: f64 = 1.5;

/// Recent import results from `GET /api/history/import-status`. The queue is
/// read by the import notices, not this page.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryImportStatus {
    #[serde(default)]
    pub batches: Vec<HistoryImportBatch>,
    #[serde(default)]
    pub files: Vec<HistoryImportFile>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryImportBatch {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub conversations_imported: u64,
    #[serde(default)]
    pub error_count: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryImportFile {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub path: String,
}

/// `GET/PUT/POST /api/settings/semantic-search`: the Rust server's owner-local
/// status record. The TypeScript server's wider index-state names are parsed
/// too so an old desktop host still renders.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticSearchStatus {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub model: SemanticModelStatus,
    #[serde(default)]
    pub index: SemanticIndexStatus,
    #[serde(default)]
    pub threads: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticModelStatus {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub quantization: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub model_card_url: String,
    #[serde(default)]
    pub dimensions: usize,
    #[serde(default)]
    pub install: SemanticModelInstall,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SemanticModelInstall {
    #[default]
    Absent,
    Downloading {
        #[serde(rename = "receivedBytes", default)]
        received_bytes: u64,
        #[serde(rename = "totalBytes", default)]
        total_bytes: u64,
    },
    Verifying,
    Installed,
    Error {
        #[serde(default)]
        error: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticIndexStatus {
    #[serde(default)]
    pub state: SemanticIndexState,
    #[serde(default)]
    pub counts: Option<SemanticIndexCounts>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticIndexState {
    #[default]
    Off,
    Starting,
    Loading,
    Indexing,
    Waiting,
    Idle,
    SchemaMissing,
    Error,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticIndexCounts {
    #[serde(default)]
    pub conversations: i64,
    #[serde(default)]
    pub indexed: i64,
    #[serde(default)]
    pub pending: i64,
    #[serde(default)]
    pub failed: i64,
    #[serde(default)]
    pub passages: i64,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImportPhase {
    Idle,
    Loading,
    Action(ImportAction),
    Reloading,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImportAction {
    Import,
    Reset,
}

/// The Conversation history page's records and in-flight requests.
#[derive(Clone, Debug)]
pub struct HistorySettingsState {
    /// Bumped on every host/page/connection reset so a reply owed to an older
    /// page can never land on the current one.
    pub(super) session: u64,
    pub status: HistoryImportStatus,
    import_phase: ImportPhase,
    pub(super) import_seq: u64,
    pub import_error: Option<String>,
    pub recent_open: bool,
    pub semantic: Option<SemanticSearchStatus>,
    pub semantic_error: Option<String>,
    pub semantic_busy: bool,
    pub(super) semantic_seq: u64,
    semantic_inflight: Option<u64>,
    semantic_dirty: bool,
    pub(super) semantic_next_at: Option<f64>,
}

impl HistorySettingsState {
    pub fn live() -> Self {
        Self {
            session: 0,
            status: HistoryImportStatus::default(),
            import_phase: ImportPhase::Idle,
            import_seq: 0,
            import_error: None,
            recent_open: false,
            semantic: None,
            semantic_error: None,
            semantic_busy: false,
            semantic_seq: 0,
            semantic_inflight: None,
            semantic_dirty: false,
            semantic_next_at: None,
        }
    }

    pub fn demo() -> Self {
        let mut state = Self::live();
        state.status = demo_status();
        state.semantic = Some(SemanticSearchStatus {
            enabled: true,
            model: SemanticModelStatus {
                label: "EmbeddingGemma 2".into(),
                quantization: "Q8_0".into(),
                bytes: 309_855_456,
                license: "Apache-2.0".into(),
                model_card_url: "https://ai.google.dev/gemma/docs/embeddinggemma/model_card_2"
                    .into(),
                dimensions: 512,
                install: SemanticModelInstall::Installed,
            },
            index: SemanticIndexStatus {
                state: SemanticIndexState::Idle,
                counts: Some(SemanticIndexCounts {
                    conversations: 12,
                    indexed: 12,
                    pending: 0,
                    failed: 0,
                    passages: 48,
                    last_error: None,
                }),
                error: None,
            },
            threads: 2,
        });
        state
    }

    pub fn import_busy(&self) -> bool {
        matches!(
            self.import_phase,
            ImportPhase::Action(_) | ImportPhase::Reloading
        )
    }

    pub fn installed(&self) -> bool {
        self.semantic
            .as_ref()
            .is_some_and(|state| state.model.install == SemanticModelInstall::Installed)
    }

    pub fn enabled(&self) -> bool {
        self.semantic.as_ref().is_some_and(|state| state.enabled)
    }

    pub fn install(&self) -> Option<&SemanticModelInstall> {
        self.semantic.as_ref().map(|state| &state.model.install)
    }

    /// `index` row shows when the model is installed or old counts still exist.
    pub fn index_visible(&self) -> bool {
        self.installed()
            || self
                .semantic
                .as_ref()
                .and_then(|state| state.index.counts.as_ref())
                .is_some_and(|counts| counts.indexed > 0)
    }

    /// Rebuild needs an on worker with a verified model, as Vue's panel does.
    pub fn ready_to_rebuild(&self) -> bool {
        self.semantic.as_ref().is_some_and(|state| {
            state.enabled
                && matches!(
                    state.index.state,
                    SemanticIndexState::Loading
                        | SemanticIndexState::Indexing
                        | SemanticIndexState::Waiting
                        | SemanticIndexState::Idle
                )
        })
    }

    pub fn can_toggle(&self) -> bool {
        !self.semantic_busy && self.semantic.is_some() && (self.installed() || self.enabled())
    }

    pub fn percent(&self) -> u32 {
        match self.install() {
            Some(SemanticModelInstall::Downloading {
                received_bytes,
                total_bytes,
            }) if *total_bytes > 0 => {
                ((u128::from(*received_bytes) * 100) / u128::from(*total_bytes)) as u32
            }
            _ => 0,
        }
    }

    pub fn model_description(&self) -> String {
        let Some(state) = &self.semantic else {
            return "Loading…".into();
        };
        let model = &state.model;
        let name = format!(
            "{} ({}, {})",
            model.label, model.quantization, model.license
        );
        match &model.install {
            SemanticModelInstall::Downloading {
                received_bytes,
                total_bytes,
            } => format!(
                "Downloading {name}: {} of {}",
                format_bytes(*received_bytes),
                format_bytes(*total_bytes)
            ),
            SemanticModelInstall::Verifying => format!("Verifying {name}…"),
            SemanticModelInstall::Installed => {
                format!("{name}, {} on this host.", format_bytes(model.bytes))
            }
            SemanticModelInstall::Absent | SemanticModelInstall::Error { .. } => format!(
                "Downloads {name} from Hugging Face: {}. Nothing is sent to an external service when you search.",
                format_bytes(model.bytes)
            ),
        }
    }

    pub fn index_description(&self) -> String {
        let Some(state) = &self.semantic else {
            return String::new();
        };
        let counts = state.index.counts.as_ref();
        let summary = match counts {
            Some(counts) => format!(
                "{} of {} conversations indexed",
                grouped(counts.indexed),
                grouped(counts.conversations)
            ),
            None => "No index yet".into(),
        };
        let queued = counts
            .filter(|counts| counts.pending > 0)
            .map(|counts| format!(" · {} queued", grouped(counts.pending)))
            .unwrap_or_default();
        let failed = counts
            .filter(|counts| counts.failed > 0)
            .map(|counts| format!(" · {} failed, retrying later", grouped(counts.failed)))
            .unwrap_or_default();
        let phase = match state.index.state {
            SemanticIndexState::Off => "Paused while semantic search is off.",
            SemanticIndexState::Starting => "Starting…",
            SemanticIndexState::Loading => "Loading the model…",
            SemanticIndexState::Indexing => "Indexing in the background.",
            SemanticIndexState::Waiting => "Waiting for imports to finish.",
            SemanticIndexState::Idle => "Up to date.",
            SemanticIndexState::SchemaMissing => "Preparing conversation history…",
            SemanticIndexState::Error => "Stopped after an error.",
            SemanticIndexState::Unknown => "Starting…",
        };
        format!("{summary}{queued}{failed}. {phase}")
    }

    pub fn index_error(&self) -> Option<String> {
        let state = self.semantic.as_ref()?;
        state
            .index
            .error
            .clone()
            .or_else(|| {
                state
                    .index
                    .counts
                    .as_ref()
                    .and_then(|c| c.last_error.clone())
            })
            .filter(|error| !error.is_empty())
    }

    pub fn model_error(&self) -> Option<String> {
        match self.install()? {
            SemanticModelInstall::Error { error } => Some(error.clone()),
            _ => None,
        }
    }

    fn needs_poll(&self) -> bool {
        let Some(state) = &self.semantic else {
            return false;
        };
        if matches!(
            state.model.install,
            SemanticModelInstall::Downloading { .. } | SemanticModelInstall::Verifying
        ) {
            return true;
        }
        matches!(
            state.index.state,
            SemanticIndexState::Starting
                | SemanticIndexState::Loading
                | SemanticIndexState::Indexing
                | SemanticIndexState::Waiting
                | SemanticIndexState::SchemaMissing
        )
    }
}

pub(super) fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1_000_000_000.0)
    } else {
        format!("{} MB", (bytes as f64 / 1_000_000.0).round() as u64)
    }
}

fn grouped(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if value < 0 { format!("-{out}") } else { out }
}

fn demo_status() -> HistoryImportStatus {
    HistoryImportStatus {
        batches: vec![HistoryImportBatch {
            id: "batch_demo".into(),
            status: "succeeded".into(),
            conversations_imported: 12,
            error_count: 0,
        }],
        files: vec![HistoryImportFile {
            id: "file_demo".into(),
            status: "imported".into(),
            path: "/home/example/.claude/projects/example/session.jsonl".into(),
        }],
    }
}

// ---------------------------------------------------------------------------
// Pinned, fenced commands
// ---------------------------------------------------------------------------

pub(super) fn history_import_status_command(
    scope: &HostScope,
    session: u64,
    seq: u64,
) -> NetCommand {
    NetCommand::HttpGet {
        id: scope.fence(&format!("settings:history_import_status:{session}:{seq}")),
        path: "/api/history/import-status".into(),
    }
}

pub(super) fn history_import_command(scope: &HostScope, session: u64) -> NetCommand {
    NetCommand::HttpPost {
        id: scope.fence(&format!("settings:history_import:{session}")),
        path: "/api/history/import".into(),
        body: Some(json!({ "trigger": "manual" })),
    }
}

pub(super) fn history_reset_imports_command(scope: &HostScope, session: u64) -> NetCommand {
    NetCommand::HttpPost {
        id: scope.fence(&format!("settings:history_reset:{session}")),
        path: "/api/history/reset-imports".into(),
        body: Some(json!({ "reimport": true })),
    }
}

pub(super) fn history_semantic_read_command(
    scope: &HostScope,
    session: u64,
    seq: u64,
) -> NetCommand {
    NetCommand::HttpGet {
        id: scope.fence(&format!("settings:history_semantic_read:{session}:{seq}")),
        path: "/api/settings/semantic-search".into(),
    }
}

fn history_semantic_action_command(scope: &HostScope, session: u64, op: &str) -> NetCommand {
    let id = scope.fence(&format!("settings:history_semantic_write:{session}:{op}"));
    match op {
        "install" => NetCommand::HttpPost {
            id,
            path: "/api/settings/semantic-search/install".into(),
            body: Some(json!({})),
        },
        "cancel" => NetCommand::HttpPost {
            id,
            path: "/api/settings/semantic-search/cancel".into(),
            body: Some(json!({})),
        },
        "rebuild" => NetCommand::HttpPost {
            id,
            path: "/api/settings/semantic-search/rebuild".into(),
            body: Some(json!({})),
        },
        "remove" => NetCommand::HttpPost {
            id,
            path: "/api/settings/semantic-search/remove".into(),
            body: Some(json!({ "confirmed": true })),
        },
        _ => NetCommand::HttpPut {
            id,
            path: "/api/settings/semantic-search".into(),
            body: Some(json!({ "enabled": op == "enable" })),
        },
    }
}

pub(super) fn history_semantic_update_command(
    scope: &HostScope,
    session: u64,
    enabled: bool,
) -> NetCommand {
    history_semantic_action_command(scope, session, if enabled { "enable" } else { "disable" })
}

pub(super) fn history_semantic_install_command(scope: &HostScope, session: u64) -> NetCommand {
    history_semantic_action_command(scope, session, "install")
}

pub(super) fn history_semantic_cancel_command(scope: &HostScope, session: u64) -> NetCommand {
    history_semantic_action_command(scope, session, "cancel")
}

pub(super) fn history_semantic_rebuild_command(scope: &HostScope, session: u64) -> NetCommand {
    history_semantic_action_command(scope, session, "rebuild")
}

pub(super) fn history_semantic_remove_command(scope: &HostScope, session: u64) -> NetCommand {
    history_semantic_action_command(scope, session, "remove")
}

// ---------------------------------------------------------------------------
// State hooks and actions
// ---------------------------------------------------------------------------

impl AppState {
    /// Drop everything this page holds, including local import paths, and
    /// close its confirmations. Bumps the session so an owed reply is ignored.
    pub(crate) fn history_settings_reset(&mut self) {
        let session = self.settings.history.session.wrapping_add(1);
        self.settings.history = HistorySettingsState::live();
        self.settings.history.session = session;
        if matches!(
            self.settings.confirm,
            Some(
                SettingsConfirm::ResetHistoryImports { .. }
                    | SettingsConfirm::RemoveHistoryModel { .. }
                    | SettingsConfirm::RebuildHistoryIndex { .. }
            )
        ) {
            self.settings.confirm = None;
        }
    }

    fn history_local(&self) -> bool {
        self.settings.host.selected().is_none()
    }

    fn history_local_pin_ok(&self, pin: &HostPin) -> bool {
        pin.host.is_none() && self.history_local() && self.settings.host.holds(pin)
    }

    fn history_refusal(&self, pin: &HostPin) -> String {
        if !self.settings.host.holds(pin) || !pin.host.is_none() || !self.history_local() {
            "Settings moved to another host, so nothing was changed.".into()
        } else {
            "This host isn't connected, so nothing was changed.".into()
        }
    }

    fn history_load_import_status(&mut self) {
        if !self.settings_live() {
            return;
        }
        let seq = self.settings.history.import_seq.wrapping_add(1);
        self.settings.history.import_seq = seq;
        let session = self.settings.history.session;
        self.settings_send(history_import_status_command(
            &self.settings.host,
            session,
            seq,
        ));
    }

    fn history_load_semantic(&mut self) {
        if !self.settings_live() {
            return;
        }
        if self.settings.history.semantic_inflight.is_some() {
            self.settings.history.semantic_dirty = true;
            return;
        }
        let seq = self.settings.history.semantic_seq.wrapping_add(1);
        self.settings.history.semantic_seq = seq;
        self.settings.history.semantic_inflight = Some(seq);
        self.settings.history.semantic_dirty = false;
        let session = self.settings.history.session;
        self.settings_send(history_semantic_read_command(
            &self.settings.host,
            session,
            seq,
        ));
    }

    /// Read the page's two statuses when Settings › Conversation history is
    /// shown on this host. A paired host shows only Vue's local-only note.
    pub(crate) fn settings_history_enter(&mut self) {
        if !self.history_local() || !self.settings_live() {
            return;
        }
        if !self.settings.history.import_busy() {
            self.settings.history.import_phase = ImportPhase::Loading;
            self.history_load_import_status();
        }
        self.history_load_semantic();
    }

    /// A `semantic-search` topic announcement: refresh the visible status.
    pub(crate) fn settings_history_on_semantic_changed(&mut self) {
        if !self.history_local() || !self.settings_live() {
            return;
        }
        self.history_load_semantic();
    }

    /// Poll the model download or index while either is active (Vue's typed
    /// page polls every 1.5s until the state settles).
    pub(crate) fn history_settings_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let active = self.tab == Tab::Settings
            && self.settings.section == SettingsSection::History
            && self.history_local();
        if !active || !self.settings_live() {
            self.settings.history.semantic_next_at = None;
            return false;
        }
        let send = {
            let state = &mut self.settings.history;
            if !state.needs_poll() {
                state.semantic_next_at = None;
                return false;
            }
            if state.semantic_inflight.is_some() {
                return false;
            }
            let at = *state.semantic_next_at.get_or_insert(now);
            if now < at {
                tx.wake_after(Duration::from_secs_f64((at - now).max(0.01)));
                return false;
            }
            state.semantic_next_at = Some(now + POLL_SECS);
            true
        };
        if send {
            self.history_load_semantic();
        }
        false
    }

    pub fn settings_history_toggle_recent(&mut self) {
        self.settings.history.recent_open = !self.settings.history.recent_open;
    }

    pub fn settings_history_import_now(&mut self) {
        if self.conn == ConnState::Demo {
            if self.history_local() {
                self.settings.history.import_error = None;
                if self.settings.history.status.batches.is_empty()
                    && self.settings.history.status.files.is_empty()
                {
                    self.settings.history.status = demo_status();
                }
            }
            return;
        }
        if !matches!(self.conn, ConnState::Live) {
            return;
        }
        let pin = self.settings.host.pin();
        if !self.history_local_pin_ok(&pin) || !self.settings_live() {
            self.settings.history.import_error = Some(self.history_refusal(&pin));
            return;
        }
        if self.settings.history.import_busy() {
            return;
        }
        let session = self.settings.history.session;
        self.settings.history.import_error = None;
        self.settings.history.import_phase = ImportPhase::Action(ImportAction::Import);
        self.settings_send(history_import_command(&self.settings.host, session));
    }

    pub(crate) fn settings_history_reset_imports(&mut self, pin: &HostPin) {
        if self.conn == ConnState::Demo {
            if self.settings.host.selected().is_some()
                || pin.host.is_some()
                || !self.settings.host.holds(pin)
            {
                self.settings.history.import_error = Some(self.history_refusal(pin));
                return;
            }
            self.settings.history.status = HistoryImportStatus::default();
            self.settings.history.import_error = None;
            self.settings.history.recent_open = false;
            return;
        }
        if !self.history_local_pin_ok(pin) || !self.settings_live() {
            self.settings.history.import_error = Some(self.history_refusal(pin));
            return;
        }
        if self.settings.history.import_busy() {
            return;
        }
        let session = self.settings.history.session;
        self.settings.history.import_error = None;
        self.settings.history.import_phase = ImportPhase::Action(ImportAction::Reset);
        self.settings_send(history_reset_imports_command(&self.settings.host, session));
    }

    fn history_semantic_demo_install(&mut self) {
        if let Some(state) = self.settings.history.semantic.as_mut() {
            state.model.install = SemanticModelInstall::Installed;
        }
    }

    fn history_semantic_demo_cancel(&mut self) {
        if let Some(state) = self.settings.history.semantic.as_mut()
            && matches!(
                state.model.install,
                SemanticModelInstall::Downloading { .. }
            )
        {
            state.model.install = SemanticModelInstall::Absent;
        }
    }

    pub fn settings_history_model_action(&mut self) {
        if self.settings.history.semantic_busy {
            return;
        }
        let Some(install) = self.settings.history.install().cloned() else {
            return;
        };
        match install {
            SemanticModelInstall::Downloading { .. } => {
                if self.conn == ConnState::Demo {
                    if self.history_local() {
                        self.history_semantic_demo_cancel();
                    }
                    return;
                }
                if !self.settings_live() {
                    return;
                }
                let pin = self.settings.host.pin();
                if !self.history_local_pin_ok(&pin) {
                    self.settings.history.semantic_error = Some(self.history_refusal(&pin));
                    return;
                }
                let session = self.settings.history.session;
                self.settings.history.semantic_busy = true;
                self.settings.history.semantic_error = None;
                self.settings_send(history_semantic_cancel_command(
                    &self.settings.host,
                    session,
                ));
            }
            SemanticModelInstall::Installed => {
                let pin = self.settings.host.pin();
                self.settings_ask(SettingsConfirm::RemoveHistoryModel { pin });
            }
            SemanticModelInstall::Verifying => {}
            SemanticModelInstall::Absent | SemanticModelInstall::Error { .. } => {
                if self.conn == ConnState::Demo {
                    if self.history_local() {
                        self.history_semantic_demo_install();
                    }
                    return;
                }
                if !self.settings_live() {
                    return;
                }
                let pin = self.settings.host.pin();
                if !self.history_local_pin_ok(&pin) {
                    self.settings.history.semantic_error = Some(self.history_refusal(&pin));
                    return;
                }
                let session = self.settings.history.session;
                self.settings.history.semantic_busy = true;
                self.settings.history.semantic_error = None;
                self.settings_send(history_semantic_install_command(
                    &self.settings.host,
                    session,
                ));
            }
        }
    }

    pub fn settings_history_toggle_semantic(&mut self) {
        if self.settings.history.semantic_busy {
            return;
        }
        let Some(state) = self.settings.history.semantic.as_ref() else {
            return;
        };
        let desired = !state.enabled;
        if desired && state.model.install != SemanticModelInstall::Installed {
            return;
        }
        if self.conn == ConnState::Demo {
            if self.history_local()
                && let Some(state) = self.settings.history.semantic.as_mut()
            {
                state.enabled = desired;
                if !desired {
                    state.index.state = SemanticIndexState::Off;
                } else if state.index.state == SemanticIndexState::Off {
                    state.index.state = SemanticIndexState::Idle;
                }
            }
            return;
        }
        if !self.settings_live() {
            return;
        }
        let pin = self.settings.host.pin();
        if !self.history_local_pin_ok(&pin) {
            self.settings.history.semantic_error = Some(self.history_refusal(&pin));
            return;
        }
        let session = self.settings.history.session;
        self.settings.history.semantic_busy = true;
        self.settings.history.semantic_error = None;
        self.settings_send(history_semantic_update_command(
            &self.settings.host,
            session,
            desired,
        ));
    }

    fn history_semantic_demo_remove(&mut self) {
        if let Some(state) = self.settings.history.semantic.as_mut() {
            state.enabled = false;
            state.model.install = SemanticModelInstall::Absent;
            state.index.state = SemanticIndexState::Off;
            state.index.error = None;
            if let Some(counts) = state.index.counts.as_mut() {
                counts.indexed = 0;
                counts.pending = 0;
                counts.failed = 0;
                counts.passages = 0;
                counts.last_error = None;
            }
        }
    }

    fn history_semantic_demo_rebuild(&mut self) {
        if let Some(state) = self.settings.history.semantic.as_mut() {
            state.index.state = SemanticIndexState::Indexing;
            state.index.error = None;
            if let Some(counts) = state.index.counts.as_mut() {
                counts.pending = counts.conversations.saturating_sub(counts.indexed).max(1);
                counts.failed = 0;
                counts.indexed = 0;
                counts.passages = 0;
                counts.last_error = None;
            }
        }
    }

    fn history_semantic_write_allowed(&mut self, pin: &HostPin) -> bool {
        if self.conn == ConnState::Demo {
            if self.settings.host.selected().is_some()
                || pin.host.is_some()
                || !self.settings.host.holds(pin)
            {
                self.settings.history.semantic_error = Some(self.history_refusal(pin));
                return false;
            }
            return true;
        }
        if !self.history_local_pin_ok(pin) || !self.settings_live() {
            self.settings.history.semantic_error = Some(self.history_refusal(pin));
            return false;
        }
        true
    }

    pub(crate) fn settings_history_remove_model(&mut self, pin: &HostPin) {
        if !self.history_semantic_write_allowed(pin) {
            return;
        }
        if self.conn == ConnState::Demo {
            self.history_semantic_demo_remove();
            return;
        }
        if self.settings.history.semantic_busy {
            return;
        }
        let session = self.settings.history.session;
        self.settings.history.semantic_busy = true;
        self.settings.history.semantic_error = None;
        self.settings_send(history_semantic_remove_command(
            &self.settings.host,
            session,
        ));
    }

    pub(crate) fn settings_history_rebuild_index(&mut self, pin: &HostPin) {
        if !self.history_semantic_write_allowed(pin) {
            return;
        }
        if self.conn == ConnState::Demo {
            self.history_semantic_demo_rebuild();
            return;
        }
        if self.settings.history.semantic_busy {
            return;
        }
        let session = self.settings.history.session;
        self.settings.history.semantic_busy = true;
        self.settings.history.semantic_error = None;
        self.settings_send(history_semantic_rebuild_command(
            &self.settings.host,
            session,
        ));
    }

    /// Routes replies for this page after the shared host fence admitted them.
    /// Returns `false` for ids belonging to another settings page.
    pub(crate) fn settings_history_on_reply(
        &mut self,
        kind: &str,
        ok: bool,
        result: Option<&Value>,
        error: Option<&str>,
    ) -> bool {
        if !kind.starts_with("history_") {
            return false;
        }
        if let Some(rest) = kind.strip_prefix("history_import_status") {
            let (session, seq) = {
                let mut parts = rest.trim_start_matches(':').split(':');
                (
                    parts.next().and_then(|part| part.parse::<u64>().ok()),
                    parts.next().and_then(|part| part.parse::<u64>().ok()),
                )
            };
            let state = &mut self.settings.history;
            let session_ok = rest.is_empty() || session == Some(state.session);
            let seq_ok = rest.is_empty() || seq == Some(state.import_seq);
            if !session_ok || !seq_ok {
                return true;
            }
            match state.import_phase {
                ImportPhase::Loading | ImportPhase::Reloading => {
                    state.import_phase = ImportPhase::Idle;
                    if ok {
                        if let Some(status) = result.cloned().and_then(|value| {
                            serde_json::from_value::<HistoryImportStatus>(value).ok()
                        }) {
                            state.status = status;
                            state.import_error = None;
                        } else {
                            state.import_error = Some("Invalid history import status".into());
                        }
                    } else {
                        state.import_error =
                            Some(error.unwrap_or("History import status failed").to_owned());
                    }
                }
                ImportPhase::Idle | ImportPhase::Action(_) => {}
            }
            return true;
        }
        if let Some(rest) = kind
            .strip_prefix("history_import")
            .filter(|rest| rest.is_empty() || rest.starts_with(':'))
        {
            return self.history_import_action_reply(ImportAction::Import, rest, ok, error);
        }
        if let Some(rest) = kind
            .strip_prefix("history_reset")
            .filter(|rest| rest.is_empty() || rest.starts_with(':'))
        {
            return self.history_import_action_reply(ImportAction::Reset, rest, ok, error);
        }
        if let Some(rest) = kind.strip_prefix("history_semantic_write") {
            let session = rest
                .trim_start_matches(':')
                .split(':')
                .next()
                .and_then(|part| part.parse::<u64>().ok());
            let state = &mut self.settings.history;
            if !rest.is_empty() && session != Some(state.session) {
                return true;
            }
            if !state.semantic_busy {
                return true;
            }
            state.semantic_busy = false;
            state.semantic_seq = state.semantic_seq.wrapping_add(1);
            if !ok {
                state.semantic_error =
                    Some(error.unwrap_or("Semantic search request failed").to_owned());
            } else if let Some(status) = result
                .cloned()
                .and_then(|value| serde_json::from_value::<SemanticSearchStatus>(value).ok())
            {
                state.semantic = Some(status);
                state.semantic_error = None;
            } else {
                state.semantic_error = Some("Invalid semantic search status".into());
            }
            let reload = self.settings.history.semantic_dirty
                && self.settings.history.semantic_inflight.is_none()
                && self.settings_live();
            if reload {
                self.history_load_semantic();
            }
            return true;
        }
        if let Some(rest) = kind
            .strip_prefix("history_semantic_read")
            .or_else(|| (kind == "history_semantic").then_some(""))
        {
            let (session, seq) = {
                let mut parts = rest.trim_start_matches(':').split(':');
                (
                    parts.next().and_then(|part| part.parse::<u64>().ok()),
                    parts.next().and_then(|part| part.parse::<u64>().ok()),
                )
            };
            let session_ok = rest.is_empty() || session == Some(self.settings.history.session);
            if !session_ok {
                return true;
            }
            let seq_ok = rest.is_empty() || seq == Some(self.settings.history.semantic_seq);
            {
                let state = &mut self.settings.history;
                let inflight = state.semantic_inflight;
                if let Some(inflight_seq) = inflight {
                    if rest.is_empty() || seq == Some(inflight_seq) {
                        state.semantic_inflight = None;
                    } else if !seq_ok {
                        return true;
                    }
                }
                if seq_ok
                    && ok
                    && let Some(status) = result.cloned().and_then(|value| {
                        serde_json::from_value::<SemanticSearchStatus>(value).ok()
                    })
                {
                    state.semantic = Some(status);
                    state.semantic_error = None;
                }
            }
            let reload = self.settings.history.semantic_dirty
                && self.settings.history.semantic_inflight.is_none()
                && self.settings_live();
            if reload {
                self.history_load_semantic();
            }
            return true;
        }
        true
    }

    fn history_import_action_reply(
        &mut self,
        action: ImportAction,
        rest: &str,
        ok: bool,
        error: Option<&str>,
    ) -> bool {
        let session = rest
            .trim_start_matches(':')
            .split(':')
            .next()
            .and_then(|part| part.parse::<u64>().ok());
        let should_reload = {
            let state = &mut self.settings.history;
            if !rest.is_empty() && session != Some(state.session) {
                return true;
            }
            if state.import_phase != ImportPhase::Action(action) {
                return true;
            }
            if !ok {
                state.import_phase = ImportPhase::Idle;
                state.import_error = Some(error.unwrap_or("History import failed").to_owned());
                false
            } else {
                state.import_phase = ImportPhase::Reloading;
                true
            }
        };
        if should_reload {
            self.history_load_import_status();
        }
        true
    }
}
