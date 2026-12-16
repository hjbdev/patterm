//! Settings › Figures: the figures switch and saved native template versions.
//!
//! Requests follow the Settings host picker (`?host=`), carry the scope's
//! epoch so a reply from an earlier host or connection is dropped, and a
//! toggle writes only to the host it was pinned to. Nothing is replayed
//! after a disconnect or sign-in reset.

use std::collections::HashMap;
use std::rc::Rc;

use patterm_protocol::figures::{
    FigureSettings, NativeTemplateExample, TemplateHistory, TemplatePublisher, TemplateVersion,
};
use serde_json::{Value, json};

use crate::figure::NativeFigureHost;
use crate::net::NetCommand;
use crate::state::hosts::{HostList, HostPin, on_host};

use super::super::{AppState, ConnState};

/// One saved native template version as Settings lists it, with the count
/// and latest marker Vue computes over the history response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FigureTemplateRow {
    pub version: TemplateVersion,
    pub latest: bool,
    pub count: usize,
}

/// What a Settings template example preview currently knows.
#[derive(Clone)]
pub enum FigureExampleStatus {
    Loading,
    Ready {
        host: Rc<NativeFigureHost>,
        data: Value,
        sha256: String,
    },
    Error(String),
}

/// The template version whose example is open in Settings, pinned to the
/// host and version selected when the user asked for it.
#[derive(Clone)]
pub struct FigureExamplePreview {
    pub name: String,
    pub version: u32,
    pub host: Option<String>,
    pub status: FigureExampleStatus,
}

/// Settings › Figures page state. `None` means the host has not answered yet.
#[derive(Default)]
pub struct FiguresSettingsState {
    pub enabled: Option<bool>,
    pub templates: Option<Vec<FigureTemplateRow>>,
    pub example: Option<FigureExamplePreview>,
    /// Bumped by every toggle and host reset; only the latest reply lands.
    revision: u64,
    /// Bumped by every example selection or close; stale example replies drop.
    example_revision: u64,
}

impl FiguresSettingsState {
    pub fn reset(&mut self) {
        self.enabled = None;
        self.templates = None;
        self.close_example();
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn close_example(&mut self) {
        self.example = None;
        self.example_revision = self.example_revision.wrapping_add(1);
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

fn figure_example_path(namespace: Option<&str>, name: &str, version: u32) -> String {
    let path = format!(
        "/api/native-figure-templates/example?name={}&version={version}",
        crate::state::url_encode_component(name)
    );
    on_host(&path, namespace)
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

    /// Show or hide one native template version's example in Settings. The
    /// request is pinned to the host selected now; its page data is rendered
    /// read-only with `patterm.answer` disabled and never executes HTML.
    pub fn settings_toggle_figure_example(&mut self, name: &str, version: u32) {
        let same = self
            .settings
            .figures
            .example
            .as_ref()
            .is_some_and(|example| example.name == name && example.version == version);
        self.settings.figures.example_revision =
            self.settings.figures.example_revision.wrapping_add(1);
        let revision = self.settings.figures.example_revision;
        if same {
            self.settings.figures.example = None;
            return;
        }
        let pin = self.settings.host.pin();
        let host = pin.host.clone();
        let mut preview = FigureExamplePreview {
            name: name.to_owned(),
            version,
            host: host.clone(),
            status: FigureExampleStatus::Loading,
        };
        if self.conn != ConnState::Live {
            preview.status = FigureExampleStatus::Error(
                "Connect to load this template's example.".into(),
            );
            self.settings.figures.example = Some(preview);
            return;
        }
        let allowed = self.settings.host.holds(&pin)
            && pin
                .host
                .as_deref()
                .is_none_or(|host| self.host_connected(HostList::Connected, host));
        if !allowed {
            preview.status = FigureExampleStatus::Error(match host.as_deref() {
                Some(host) => format!("{host} isn't connected, so its example cannot be shown."),
                None => "Settings moved to another host, so nothing was shown.".into(),
            });
            self.settings.figures.example = Some(preview);
            return;
        }
        let path = figure_example_path(host.as_deref(), name, version);
        self.settings.figures.example = Some(preview);
        self.settings_send(NetCommand::HttpGet {
            id: self
                .settings
                .host
                .fence(&format!("settings:figures_example:{revision}")),
            path,
        });
    }

    pub(crate) fn settings_figures_example_poll(
        &mut self,
        now: f64,
        tx: &mut rune::Tx,
    ) -> bool {
        let host = self
            .settings
            .figures
            .example
            .as_ref()
            .and_then(|example| match &example.status {
                FigureExampleStatus::Ready { host, .. } => Some(host.clone()),
                _ => None,
            });
        host.is_some_and(|host| host.poll(now, tx))
    }

    pub(super) fn figures_settings_on_net_reply(
        &mut self,
        kind: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if let Some(raw_revision) = kind.strip_prefix("figures_example:") {
            let revision = raw_revision.parse::<u64>().unwrap_or(0);
            if revision != self.settings.figures.example_revision {
                return;
            }
            let Some(example) = self.settings.figures.example.as_ref() else {
                return;
            };
            let (name, version) = (example.name.clone(), example.version);
            let status = if !ok {
                FigureExampleStatus::Error(
                    error.unwrap_or_else(|| "Could not load this template's example.".into()),
                )
            } else {
                match result.and_then(|value| {
                    serde_json::from_value::<NativeTemplateExample>(value).ok()
                }) {
                    Some(example) if example.name == name && example.version == version => {
                        let title = format!("{name} v{version}");
                        let source_text = format!(
                            "{name} version {version}\n\n{}",
                            serde_json::to_string_pretty(&example.data)
                                .unwrap_or_else(|_| example.data.to_string())
                        );
                        let host = Rc::new(NativeFigureHost::new(
                            &title,
                            &example.script,
                            &example.data,
                            source_text,
                            HashMap::new(),
                            false,
                        ));
                        self.figures.attach_waker(&host);
                        FigureExampleStatus::Ready {
                            host,
                            data: example.data,
                            sha256: example.sha256,
                        }
                    }
                    _ => FigureExampleStatus::Error(
                        "Could not read this template's example.".into(),
                    ),
                }
            };
            if let Some(current) = self.settings.figures.example.as_mut() {
                if current.name == name && current.version == version {
                    current.status = status;
                }
            }
            return;
        }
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

    fn live_with_mac_peer() -> AppState {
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
        s
    }

    #[test]
    fn figures_toggle_writes_to_the_pinned_host_and_drops_stale_or_old_replies() {
        let mut s = live_with_mac_peer();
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

    #[test]
    fn figure_examples_are_host_scoped_pinned_and_drop_stale_replies() {
        let script = "const ui = require(\"@rune/ui\"); const patterm = require(\"patterm\"); module.exports = { render() { return ui.col([], [ui.text(`can=${patterm.canAnswer}`)]); } };";
        let example_json = |version: u32| {
            json!({
                "name": "cards/verdict",
                "version": version,
                "script": script,
                "sha256": if version == 2 { "b".repeat(64) } else { "a".repeat(64) },
                "data": { "title": format!("Example {version}") }
            })
        };
        assert_eq!(
            figure_example_path(Some("mac-studio"), "cards/verdict", 2),
            "/api/native-figure-templates/example?name=cards%2Fverdict&version=2&host=mac-studio"
        );
        assert_eq!(
            figure_example_path(None, "cards/verdict", 1),
            "/api/native-figure-templates/example?name=cards%2Fverdict&version=1"
        );

        let mut s = live_with_mac_peer();
        s.settings_choose_host(Some("mac-studio".into()));
        s.settings_toggle_figure_example("cards/verdict", 2);
        let example = s.settings.figures.example.as_ref().expect("example open");
        assert_eq!(example.name, "cards/verdict");
        assert_eq!(example.version, 2);
        assert_eq!(example.host.as_deref(), Some("mac-studio"));
        assert!(matches!(example.status, FigureExampleStatus::Loading));
        let revision = s.settings.figures.example_revision;
        let paired_reply = s
            .settings
            .host
            .fence(&format!("settings:figures_example:{revision}"));
        s.settings_on_net_reply(&paired_reply, true, Some(example_json(2)), None);
        match &s.settings.figures.example.as_ref().unwrap().status {
            FigureExampleStatus::Ready {
                host,
                data,
                sha256,
            } => {
                assert_eq!(host.title(), "cards/verdict v2");
                assert_eq!(data["title"], "Example 2");
                assert_eq!(sha256, &"b".repeat(64));
            }
            _ => panic!("paired example did not become ready"),
        }

        // Choosing another version supersedes the open preview; an older
        // version's late reply cannot replace it.
        s.settings_toggle_figure_example("cards/verdict", 1);
        assert_eq!(s.settings.figures.example.as_ref().unwrap().version, 1);
        s.settings_on_net_reply(&paired_reply, true, Some(example_json(2)), None);
        assert!(matches!(
            s.settings.figures.example.as_ref().unwrap().status,
            FigureExampleStatus::Loading
        ));
        let local_revision = s.settings.figures.example_revision;
        let stale_local = s
            .settings
            .host
            .fence(&format!("settings:figures_example:{local_revision}"));
        s.settings_on_net_reply(&stale_local, true, Some(example_json(1)), None);
        assert!(matches!(
            s.settings.figures.example.as_ref().unwrap().status,
            FigureExampleStatus::Ready { .. }
        ));

        // Changing host drops the preview and drops an older host's reply.
        s.settings_choose_host(None);
        assert!(s.settings.figures.example.is_none());
        s.settings_on_net_reply(&stale_local, true, Some(example_json(1)), None);
        assert!(s.settings.figures.example.is_none());

        // A local example hides again on the same action, and a failed load
        // clears the loading state to an error.
        s.settings_toggle_figure_example("cards/verdict", 2);
        let local = s.settings.figures.example.as_ref().unwrap();
        assert_eq!(local.host, None);
        s.settings_toggle_figure_example("cards/verdict", 2);
        assert!(s.settings.figures.example.is_none());
        s.settings_toggle_figure_example("cards/verdict", 2);
        let revision = s.settings.figures.example_revision;
        let reply = s
            .settings
            .host
            .fence(&format!("settings:figures_example:{revision}"));
        s.settings_on_net_reply(&reply, false, None, Some("not saved".into()));
        match &s.settings.figures.example.as_ref().unwrap().status {
            FigureExampleStatus::Error(message) => assert_eq!(message, "not saved"),
            _ => panic!("failed example reply did not show its error"),
        }

        // Off a live connection the example is not requested or rendered.
        s.conn = ConnState::AuthRequired;
        s.settings_toggle_figure_example("cards/verdict", 1);
        match &s.settings.figures.example.as_ref().unwrap().status {
            FigureExampleStatus::Error(message) => assert!(message.contains("Connect")),
            _ => panic!("offline example should explain it needs a connection"),
        }
        s.settings_choose_host(Some("mac-studio".into()));
        s.settings.hosts.iter_mut().for_each(|hosts| {
            for peer in &mut hosts.peers {
                peer.link.state = PeerLinkState::Offline;
            }
        });
        s.conn = ConnState::Live;
        s.settings_toggle_figure_example("cards/verdict", 2);
        match &s.settings.figures.example.as_ref().unwrap().status {
            FigureExampleStatus::Error(message) => assert!(message.contains("isn't connected")),
            _ => panic!("offline peer example should be refused"),
        }
    }
}
