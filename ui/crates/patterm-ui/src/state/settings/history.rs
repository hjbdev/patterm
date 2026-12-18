//! Settings › Conversation history: local-only imports and reset.
//!
//! Every request is fenced to the settings host choice and to this page's
//! session. Choosing another host, leaving the page, disconnecting or
//! requiring sign-in clears what this page holds and drops any reply still
//! owed. A write is never queued or replayed after a drop. A paired host only
//! shows the explanation Vue shows: imports stay on this host, so no local
//! data or action falls through to a paired selection.

use serde::Deserialize;
use serde_json::{Value, json};

use super::super::hosts::{HostPin, HostScope};
use super::{AppState, ConnState, SettingsConfirm};
use crate::net::NetCommand;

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
        }
    }

    pub fn demo() -> Self {
        let mut state = Self::live();
        state.status = demo_status();
        state
    }

    pub fn import_busy(&self) -> bool {
        matches!(
            self.import_phase,
            ImportPhase::Action(_) | ImportPhase::Reloading
        )
    }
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
            Some(SettingsConfirm::ResetHistoryImports { .. })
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

    /// Read the import status when Settings › Conversation history is
    /// shown on this host. A paired host shows only Vue's local-only note.
    pub(crate) fn settings_history_enter(&mut self) {
        if !self.history_local() || !self.settings_live() {
            return;
        }
        if !self.settings.history.import_busy() {
            self.settings.history.import_phase = ImportPhase::Loading;
            self.history_load_import_status();
        }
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
