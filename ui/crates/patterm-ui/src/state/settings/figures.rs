//! Settings › Figures: the figures switch and saved native template versions.
//!
//! Requests follow the Settings host picker (`?host=`), carry the scope's
//! epoch so a reply from an earlier host or connection is dropped, and a
//! toggle writes only to the host it was pinned to. Nothing is replayed
//! after a disconnect or sign-in reset.

use patterm_protocol::figures::{
    FigureSettings, TemplateHistory, TemplatePublisher, TemplateVersion,
};
use serde_json::{Value, json};

use crate::net::NetCommand;
use crate::state::hosts::{HostList, HostPin};

use super::super::{AppState, ConnState};

/// One saved native template version as Settings lists it, with the count
/// and latest marker Vue computes over the history response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FigureTemplateRow {
    pub version: TemplateVersion,
    pub latest: bool,
    pub count: usize,
}

/// Settings › Figures page state. `None` means the host has not answered yet.
#[derive(Default)]
pub struct FiguresSettingsState {
    pub enabled: Option<bool>,
    pub templates: Option<Vec<FigureTemplateRow>>,
    /// Bumped by every toggle and host reset; only the latest reply lands.
    revision: u64,
}

impl FiguresSettingsState {
    pub fn reset(&mut self) {
        self.enabled = None;
        self.templates = None;
        self.revision = self.revision.wrapping_add(1);
    }
}

/// The publisher shown under a template version, matching `FigureSettings.vue`.
pub fn publisher_label(publisher: &TemplatePublisher) -> String {
    match publisher.role.as_str() {
        "assistant" => "the assistant".into(),
        "user" => "you".into(),
        role => match publisher.name.as_deref().filter(|name| !name.is_empty()) {
            Some(name) => format!("{role} \"{name}\""),
            None if role == "agent" => "an agent".into(),
            None => format!("a {role}"),
        },
    }
}

fn template_rows(versions: Vec<TemplateVersion>) -> Vec<FigureTemplateRow> {
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for version in &versions {
        *counts.entry(version.name.clone()).or_default() += 1;
    }
    let mut previous: Option<String> = None;
    versions
        .into_iter()
        .map(|version| {
            let latest = previous.as_deref() != Some(version.name.as_str());
            previous = Some(version.name.clone());
            let count = counts.get(&version.name).copied().unwrap_or(1);
            FigureTemplateRow {
                version,
                latest,
                count,
            }
        })
        .collect()
}

impl AppState {
    pub(super) fn settings_figures_read(&self) {
        if self.conn != ConnState::Live {
            return;
        }
        self.settings_send(NetCommand::HttpGet {
            id: self.settings.host.fence("settings:figures"),
            path: self.settings.host.path("/api/settings/figures"),
        });
        self.settings_send(NetCommand::HttpGet {
            id: self.settings.host.fence("settings:figure_templates"),
            path: self
                .settings
                .host
                .path("/api/settings/native-figure-templates"),
        });
    }

    /// Where a figures write pinned to `pin` goes, or `None` after refusing
    /// it: the page moved to another host or the pinned host is down.
    fn settings_figures_write_path(&mut self, pin: &HostPin, path: &str) -> Option<String> {
        let remote_down = pin.host.is_some() && !self.settings_live();
        let target = self
            .host_write_path(HostList::Connected, &self.settings.host, pin, path)
            .filter(|_| !remote_down);
        if target.is_none() {
            self.settings.error = Some(match pin.host.as_deref() {
                Some(host) if self.settings.host.holds(pin) => {
                    format!("{host} isn't connected, so nothing was changed.")
                }
                _ => "Settings moved to another host, so nothing was changed.".into(),
            });
        }
        target
    }

    /// Settings › Figures switch. Optimistically flips the local switch,
    /// then PUTs `{enabled}` to the pinned host. Only the latest revision's
    /// reply is adopted; a failure reloads the authoritative value.
    pub fn settings_toggle_figures(&mut self) {
        let Some(current) = self.settings.figures.enabled else {
            return;
        };
        let next = !current;
        let pin = self.settings.host.pin();
        let path = if self.conn == ConnState::Demo && pin.host.is_none() {
            "/api/settings/figures".to_owned()
        } else {
            match self.settings_figures_write_path(&pin, "/api/settings/figures") {
                Some(path) => path,
                None => return,
            }
        };
        let revision = self.settings.figures.revision.wrapping_add(1);
        self.settings.figures.revision = revision;
        self.settings.figures.enabled = Some(next);
        self.settings.error = None;
        if self.conn == ConnState::Demo {
            return;
        }
        self.settings_send(NetCommand::HttpPut {
            id: self
                .settings
                .host
                .fence(&format!("settings:figures_save:{revision}")),
            path,
            body: Some(json!({ "enabled": next })),
        });
    }

    pub(super) fn figures_settings_on_net_reply(
        &mut self,
        kind: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if let Some(raw_revision) = kind.strip_prefix("figures_save:") {
            let revision = raw_revision.parse::<u64>().unwrap_or(0);
            if revision != self.settings.figures.revision {
                return;
            }
            if !ok {
                self.settings.error =
                    Some(error.unwrap_or_else(|| "Settings request failed".into()));
                self.settings_figures_read();
                return;
            }
            match result.and_then(|value| serde_json::from_value::<FigureSettings>(value).ok()) {
                Some(saved) => self.settings.figures.enabled = Some(saved.enabled),
                None => {
                    self.settings.error = Some("Invalid figure settings".into());
                    self.settings_figures_read();
                }
            }
            return;
        }
        match kind {
            "figures" => {
                if !ok {
                    self.settings.error =
                        Some(error.unwrap_or_else(|| "Settings request failed".into()));
                    self.settings.loaded = false;
                    return;
                }
                match result.and_then(|value| serde_json::from_value::<FigureSettings>(value).ok())
                {
                    Some(settings) => {
                        self.settings.figures.enabled = Some(settings.enabled);
                    }
                    None => {
                        self.settings.error = Some("Invalid figure settings".into());
                        self.settings.figures.enabled = None;
                    }
                }
            }
            "figure_templates" => {
                if !ok {
                    self.settings.error =
                        Some(error.unwrap_or_else(|| "Settings request failed".into()));
                    self.settings.loaded = false;
                    return;
                }
                match result.and_then(|value| serde_json::from_value::<TemplateHistory>(value).ok())
                {
                    Some(history) => {
                        self.settings.figures.templates = Some(template_rows(history.versions));
                    }
                    None => {
                        self.settings.error =
                            Some("Could not read the figure template list.".into());
                        self.settings.figures.templates = None;
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::hosts::HostScope;
    use patterm_protocol::figures::TemplatePublisher;
    use patterm_protocol::hosts::{
        HostIdentity, HostOverview, PeerDirection, PeerHost, PeerLinkState, PeerLinkStatus,
    };

    fn template(name: &str, version: u32) -> TemplateVersion {
        TemplateVersion {
            name: name.into(),
            version,
            description: format!("{name} {version}"),
            sha256: "a".repeat(64),
            published_by: TemplatePublisher {
                role: "agent".into(),
                name: Some("Builder".into()),
            },
            published_at: "2026-12-10T10:00:00Z".into(),
        }
    }

    #[test]
    fn template_rows_mark_latest_and_count_versions_like_vue() {
        let rows = template_rows(vec![
            template("cards/verdict", 2),
            template("cards/verdict", 1),
            template("other", 1),
        ]);
        assert_eq!(rows.len(), 3);
        assert!(rows[0].latest && rows[0].count == 2);
        assert!(!rows[1].latest && rows[1].count == 2);
        assert!(rows[2].latest && rows[2].count == 1);
        assert_eq!(
            publisher_label(&rows[0].version.published_by),
            "agent \"Builder\""
        );
    }

    #[test]
    fn figures_toggle_writes_to_the_pinned_host_and_drops_stale_or_old_replies() {
        let mut s = AppState::live();
        s.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        s.conn = ConnState::Live;
        s.settings.hosts = Some(HostOverview {
            identity: HostIdentity {
                host_id: "host_local".into(),
                name: "workstation".into(),
            },
            accepts_pairing: true,
            pairing_blocked: None,
            password_set: true,
            peers: vec![PeerHost {
                host_id: "host_mac".into(),
                name: "mac-studio".into(),
                direction: PeerDirection::Outbound,
                url: Some("https://mac-studio.tailnet.example".into()),
                grant_id: None,
                show_agents: true,
                created_at: "2026-11-20T10:00:00Z".into(),
                last_connected_at: Some("2026-12-10T09:00:00Z".into()),
                last_error: None,
                link: PeerLinkStatus {
                    state: PeerLinkState::Connected,
                    error: None,
                    since: "2026-12-10T09:00:00Z".into(),
                },
                projects: Vec::new(),
            }],
        });
        s.settings.host = HostScope::default();
        s.settings.figures.enabled = Some(true);
        s.settings_figures_read();
        s.settings_choose_host(Some("mac-studio".into()));
        // A paired host's switch starts empty and reads on that host.
        assert_eq!(s.settings.figures.enabled, None);
        s.settings_on_net_reply(
            "settings:figures#h1",
            true,
            Some(json!({ "enabled": false })),
            None,
        );
        assert_eq!(s.settings.figures.enabled, Some(false));

        s.settings_toggle_figures();
        assert_eq!(s.settings.figures.enabled, Some(true));
        // A late reply for the old revision cannot overwrite the newer toggle.
        s.settings_toggle_figures();
        assert_eq!(s.settings.figures.enabled, Some(false));
        s.settings_on_net_reply(
            "settings:figures_save:1#h1",
            true,
            Some(json!({ "enabled": true })),
            None,
        );
        assert_eq!(s.settings.figures.enabled, Some(false));
        s.settings_on_net_reply(
            "settings:figures_save:2#h1",
            true,
            Some(json!({ "enabled": false })),
            None,
        );
        assert_eq!(s.settings.figures.enabled, Some(false));

        // Moving to another host drops the old host's figures state and fences replies.
        s.settings_choose_host(None);
        assert_eq!(s.settings.figures.enabled, None);
        s.settings_on_net_reply(
            "settings:figures_save:2#h1",
            true,
            Some(json!({ "enabled": false })),
            None,
        );
        assert_eq!(s.settings.figures.enabled, None);
    }
}
