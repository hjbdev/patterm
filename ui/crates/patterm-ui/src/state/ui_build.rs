//! Whether this window still runs the release its server runs. An update installs a whole new
//! release, this UI included, but only restarts the server: an open browser tab keeps the page
//! it loaded and a desktop window keeps the binary it started from. After each reconnect the
//! window reads the server's version; once it differs from the one it first connected to, the
//! window that asked for the update reloads (web) or restarts (desktop) itself, and any other
//! window offers to.

use patterm_protocol::updates::{UpdateState, UpdateStatus};
use serde_json::Value;

use super::{AppState, ConnState};
use crate::net::NetCommand;

pub(crate) const READ_ID: &str = "ui_build:";

#[derive(Debug, Default)]
pub struct UiBuild {
    /// The release the server ran when this window first connected to it.
    loaded: Option<String>,
    /// A different release the server runs now, which this window doesn't.
    pub installed: Option<String>,
    /// This window confirmed the update, so it restarts without asking.
    applied_here: bool,
    /// Restart (or reload) on the next poll, where the runtime is at hand.
    restart: bool,
    read: u64,
}

/// Whether this window can pick up an update its server installed: a browser page reloads from
/// that server, and a desktop window restarts from the release installed beside it, which is
/// the server's only when the server runs on this machine. The phone app updates on its own.
#[must_use]
pub fn can_restart() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        true
    }
    #[cfg(target_os = "android")]
    {
        false
    }
    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    {
        crate::desktop::server_is_local()
    }
}

impl AppState {
    /// After each connection, read the version the server runs now.
    pub(crate) fn ui_build_on_connected(&mut self) {
        if !can_restart() {
            return;
        }
        let Some(net) = &self.net else { return };
        self.ui_build.read = self.ui_build.read.wrapping_add(1);
        net.send(NetCommand::HttpGet {
            id: format!("{READ_ID}{}", self.ui_build.read),
            path: "/api/settings/updates".to_owned(),
        });
    }

    /// The window that confirmed an update on its own server restarts once that update lands.
    pub(crate) fn ui_build_update_applied(&mut self) {
        self.ui_build.applied_here = can_restart();
    }

    /// Handles the reply to read `seq` from [`Self::ui_build_on_connected`].
    pub(crate) fn ui_build_on_reply(&mut self, seq: &str, ok: bool, result: Option<Value>) {
        if seq.parse().ok() != Some(self.ui_build.read) || !ok || self.conn != ConnState::Live {
            return;
        }
        let Some(state) =
            result.and_then(|value| serde_json::from_value::<UpdateState>(value).ok())
        else {
            return;
        };
        // A copy built from source has no version, and nothing to compare.
        let Some(running) = state.current_version else {
            return;
        };
        let unsent = self.holds_unsent_work();
        let build = &mut self.ui_build;
        match &build.loaded {
            None => build.loaded = Some(running),
            Some(loaded) if *loaded != running => {
                // Restarting would lose what's typed here, so such a window only offers it.
                build.restart |= build.applied_here && !unsent;
                build.installed = Some(running);
            }
            // A reconnect while the update installs, before the server restarts.
            Some(_) if state.status == UpdateStatus::Installing => {}
            // The server restarted on the same release: an update that rolled back.
            Some(_) => build.applied_here = false,
        }
    }

    /// A draft or attachment not yet sent, which a restart would discard.
    fn holds_unsent_work(&self) -> bool {
        !self.composer.text.is_empty()
            || !self.conversation.attachments.is_empty()
            || !self.drafts.is_empty()
    }

    /// The Restart or Reload button beside "Patterm … is installed".
    pub fn ui_build_restart(&mut self) {
        if self.ui_build.installed.is_some() {
            self.ui_build.restart = true;
        }
    }

    /// Restarts or reloads the window once it has been asked to.
    pub(crate) fn ui_build_poll(&mut self, tx: &mut rune::Tx) {
        if !std::mem::take(&mut self.ui_build.restart) {
            return;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = tx;
            if let Some(window) = web_sys::window() {
                let _ = window.location().reload();
            }
        }
        #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
        crate::desktop::restart(tx);
        #[cfg(target_os = "android")]
        let _ = tx;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(s: &mut AppState, version: Option<&str>) {
        read_status(s, version, "idle");
    }

    fn read_status(s: &mut AppState, version: Option<&str>, status: &str) {
        s.ui_build.read += 1;
        let seq = s.ui_build.read.to_string();
        let state = serde_json::json!({
            "supported": version.is_some(),
            "currentVersion": version,
            "settings": { "autoCheck": true, "channel": "stable" },
            "status": status,
            "canApply": false,
            "requiresQuit": false,
            "restartDetail": "",
        });
        s.ui_build_on_reply(&seq, true, Some(state));
    }

    #[test]
    fn a_window_notices_when_its_server_runs_another_release() {
        let mut s = AppState::live();
        s.conn = ConnState::Live;
        read(&mut s, Some("1.0.0"));
        read(&mut s, Some("1.0.0"));
        assert_eq!(s.ui_build.installed, None);
        read(&mut s, Some("1.1.0"));
        assert_eq!(s.ui_build.installed.as_deref(), Some("1.1.0"));
        assert!(
            !s.ui_build.restart,
            "a window that didn't ask for the update only offers it"
        );
        s.ui_build_restart();
        assert!(s.ui_build.restart);
    }

    #[test]
    fn the_window_that_applied_the_update_restarts_unless_it_rolled_back() {
        let mut s = AppState::live();
        s.conn = ConnState::Live;
        read(&mut s, Some("1.0.0"));
        s.ui_build.applied_here = true;
        read(&mut s, Some("1.0.0"));
        assert!(!s.ui_build.applied_here && !s.ui_build.restart);
        s.ui_build.applied_here = true;
        read_status(&mut s, Some("1.0.0"), "installing");
        assert!(s.ui_build.applied_here, "a reconnect mid-install keeps the restart");
        read(&mut s, Some("1.1.0"));
        assert!(s.ui_build.restart);
    }

    #[test]
    fn a_window_holding_an_unsent_draft_asks_before_restarting() {
        let mut s = AppState::live();
        s.conn = ConnState::Live;
        read(&mut s, Some("1.0.0"));
        s.ui_build.applied_here = true;
        s.composer = rune::TextEdit::new("half a thought");
        read(&mut s, Some("1.1.0"));
        assert!(!s.ui_build.restart);
        assert_eq!(s.ui_build.installed.as_deref(), Some("1.1.0"));
    }

    #[test]
    fn a_source_checkout_never_asks_for_a_restart() {
        let mut s = AppState::live();
        s.conn = ConnState::Live;
        read(&mut s, None);
        read(&mut s, Some("1.1.0"));
        read(&mut s, None);
        assert_eq!(s.ui_build.installed, None);
    }
}
