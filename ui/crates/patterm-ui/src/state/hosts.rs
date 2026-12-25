//! Which host a page shows: this one or a connected paired host (`UsagePage.vue`,
//! `RoutinesPage.vue`, `SettingsPage.vue`'s host selector).
//!
//! A host is named by its peer `name`, as Vue's `?host=` query and the server relay use it
//! (`api/client.ts` `on()`); `None` is this host. Each page holds its own [`HostScope`].
//!
//! Fencing: every request a scoped page sends carries the scope's epoch in its id
//! ([`HostScope::fence`]); [`HostScope::admit`] drops a reply from before the latest host
//! change, so a late reply never lands on another host's page. A dialog or edit pins the host
//! it opened for ([`HostScope::pin`]); a write goes to the pinned host only while the pin is
//! still current and that host is connected ([`AppState::host_write_path`]). Nothing here adds
//! a relay route: requests go to the same paths Vue uses, which the server's allowlist relays.

use std::collections::HashMap;

use patterm_protocol::harnesses::{
    DefaultPresetIds, HarnessId, HarnessInstallation, HarnessList, HarnessModelCatalog,
    HarnessPreset, HarnessPresetSettings, HarnessStatus,
};
use patterm_protocol::hosts::{PeerHost, PeerLinkState};
use rune_kit::{SelectOption, SelectState};
use serde_json::Value;

use super::{AppState, ConnState, url_encode_component};

/// The picker value for this host; peer names are never empty.
pub const THIS_HOST: &str = "";

/// Which connected hosts a page offers, as each Vue page filters `peers`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostList {
    /// Every connected host (`UsagePage.vue`, `SettingsPage.vue`).
    Connected,
    /// Connected hosts that share their agents (`RoutinesPage.vue`, `RoutineLogPage.vue`).
    SharingAgents,
}

#[derive(Default)]
pub struct HostScope {
    selected: Option<String>,
    /// Bumped by each host change; pins hold to it.
    generation: u32,
    /// Bumped by host changes and reconnects; reply fences hold to it.
    epoch: u32,
    /// The chosen host's stable `host_id`, once `/api/hosts` has named it. Another paired
    /// host taking the same name later is not the host a dialog was opened for.
    bound_id: Option<String>,
    /// The page's host picker.
    pub picker: SelectState,
}

/// The host a dialog or edit was opened for, and the scope generation it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPin {
    pub host: Option<String>,
    generation: u32,
}

impl HostScope {
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Choose a host. Returns `true` when it changed: the page then drops what it shows,
    /// closes its dialogs and reloads. Replies to earlier requests are no longer admitted.
    pub fn select(&mut self, host: Option<String>) -> bool {
        let host = host.filter(|h| !h.is_empty());
        self.picker.close();
        if host == self.selected {
            return false;
        }
        self.selected = host;
        self.bound_id = None;
        self.generation = self.generation.wrapping_add(1);
        self.epoch = self.epoch.wrapping_add(1);
        true
    }

    /// Bind the chosen name to the `host_id` the server lists for it. When the name now
    /// belongs to a different host (unpaired and re-paired under the same name), void every
    /// pin and owed reply as a host change would; the page keeps its selection by name.
    /// Returns `true` when it voided them.
    pub fn observe(&mut self, peers: &[PeerHost]) -> bool {
        let Some(name) = self.selected.as_deref() else {
            return false;
        };
        let Some(id) = peers.iter().find(|p| p.name == name).map(|p| &p.host_id) else {
            return false;
        };
        match &self.bound_id {
            Some(bound) if bound == id => false,
            None => {
                self.bound_id = Some(id.clone());
                false
            }
            Some(_) => {
                self.bound_id = Some(id.clone());
                self.generation = self.generation.wrapping_add(1);
                self.epoch = self.epoch.wrapping_add(1);
                true
            }
        }
    }

    /// Keep the host but stop admitting replies to requests sent before now: after a
    /// reconnect, a reply still owed from the old connection must not land. Pins stay
    /// valid, so an open dialog still writes to its host; nothing earlier is resent.
    pub fn refence(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// `path` on the chosen host: `?host=<name>` appended, as Vue's `on()`.
    pub fn path(&self, path: &str) -> String {
        on_host(path, self.selected())
    }

    /// A request id fenced to the current host choice and connection: `{id}#h{n}`.
    pub fn fence(&self, id: &str) -> String {
        format!("{id}#h{}", self.epoch)
    }

    /// The unfenced id of a reply to a request sent for the current host choice; `None` for a
    /// stale or unfenced reply, which the page must drop.
    pub fn admit<'a>(&self, id: &'a str) -> Option<&'a str> {
        let (base, generation) = id.rsplit_once("#h")?;
        (generation.parse::<u32>().ok()? == self.epoch).then_some(base)
    }

    /// Pin the current host for a dialog or edit.
    pub fn pin(&self) -> HostPin {
        HostPin { host: self.selected.clone(), generation: self.generation }
    }

    /// The pin still names the page's host: no host change since it was taken.
    pub fn holds(&self, pin: &HostPin) -> bool {
        pin.generation == self.generation && pin.host == self.selected
    }
}

/// `path` with `?host=` (or `&host=`) for a paired host; unchanged for this host.
pub fn on_host(path: &str, host: Option<&str>) -> String {
    match host.filter(|h| !h.is_empty()) {
        None => path.to_owned(),
        Some(h) => {
            let sep = if path.contains('?') { '&' } else { '?' };
            format!("{path}{sep}host={}", url_encode_component(h))
        }
    }
}

/// A picker value back to a host: [`THIS_HOST`] is `None`.
pub fn host_from_value(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}

/// Paired hosts' presets and installed harnesses for the inline `@` menu.
///
/// Local presets stay in `SettingsUiState`; a paired host's are read from that host with
/// `?host=<name>` and cached by name. Each read carries the epoch in its id, so a reply sent
/// before a reconnect, a host change or a peer going offline never lands. Nothing here falls
/// back to this host's presets when a peer is offline or missing.
#[derive(Default)]
pub struct MentionPresetsState {
    epoch: u32,
    hosts_checked: bool,
    /// The paired host whose `@` menu is open. Opening one reads that host's presets again;
    /// closing it or moving to another host fences replies still owed.
    open_for: Option<String>,
    hosts: HashMap<String, MentionHostPresets>,
}

#[derive(Default)]
struct MentionHostPresets {
    /// The peer's permanent id when the read was made, so a name reused by another host
    /// never inherits its presets.
    bound_id: Option<String>,
    presets: Option<HarnessPresetSettings>,
    harnesses: Option<Vec<HarnessInstallation>>,
    catalog: Option<HarnessModelCatalog>,
    presets_pending: bool,
    harnesses_pending: bool,
    catalog_pending: bool,
    /// Loaded before this `@` menu opened: still shown, and read again once.
    presets_stale: bool,
    harnesses_stale: bool,
    presets_failed: bool,
    harnesses_failed: bool,
    catalog_failed: bool,
}

impl MentionPresetsState {
    pub(crate) fn reset(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.hosts_checked = false;
        self.open_for = None;
        self.hosts.clear();
    }

    /// Offline demo data for the paired host the demo project runs on. Never used live:
    /// `clear_demo_state_for_live` resets it.
    pub(crate) fn demo() -> Self {
        let harnesses = [HarnessId::Claude, HarnessId::Codex]
            .into_iter()
            .map(|harness| HarnessInstallation {
                id: format!("harness_{}", harness.as_str()),
                harness,
                executable_path: format!("/usr/bin/{}", harness.as_str()),
                version: Some("1.0.0".into()),
                status: HarnessStatus::Available,
                discovered_at: "2026-12-08T09:00:00Z".into(),
                last_checked_at: "2026-12-10T09:00:00Z".into(),
                capabilities: None,
            })
            .collect();
        let mut defaults = DefaultPresetIds::default();
        defaults.set(HarnessId::Claude, Some("preset_remote_opus".into()));
        defaults.set(HarnessId::Codex, Some("preset_remote_fast".into()));
        let presets = HarnessPresetSettings {
            presets: vec![
                HarnessPreset {
                    id: "preset_remote_opus".into(),
                    harness: HarnessId::Claude,
                    name: "Remote Opus".into(),
                    model: Some("claude-opus-4-6".into()),
                    reasoning: Some("high".into()),
                    service_tier: None,
                    look: None,
                },
                HarnessPreset {
                    id: "preset_remote_fast".into(),
                    harness: HarnessId::Codex,
                    name: "Remote Fast".into(),
                    model: Some("gpt-5.4".into()),
                    reasoning: Some("low".into()),
                    service_tier: Some("priority".into()),
                    look: None,
                },
            ],
            default_preset_id_by_harness: defaults,
        };
        let mut hosts = HashMap::new();
        hosts.insert(
            "mac-studio".into(),
            MentionHostPresets {
                bound_id: Some("host_mac".into()),
                presets: Some(presets),
                harnesses: Some(harnesses),
                ..Default::default()
            },
        );
        Self {
            epoch: 0,
            hosts_checked: true,
            open_for: None,
            hosts,
        }
    }
}

fn mention_presets_request_id(kind: &str, epoch: u32, host: &str) -> String {
    format!("mention_presets:{kind}:{epoch}:{host}")
}

fn parse_mention_presets_request(id: &str) -> Option<(&str, u32, &str)> {
    let rest = id.strip_prefix("mention_presets:")?;
    let (kind, rest) = rest.split_once(':')?;
    let (epoch, host) = rest.split_once(':')?;
    (!host.is_empty()).then_some((kind, epoch.parse().ok()?, host))
}

impl AppState {
    /// Drop in-flight and cached paired-host presets; a reconnect or sign-in change must not
    /// let an old host's reply land.
    pub(crate) fn reset_mention_presets(&mut self) {
        self.mention_hosts.reset();
    }

    /// Whether a paired host may be read for the `@` menu: known connected, or not listed
    /// yet while the first `/api/hosts` read is in flight (the relay still refuses a missing
    /// or offline host, leaving nothing to show).
    pub(crate) fn mention_host_allowed(&self, host: &str) -> bool {
        match &self.settings.hosts {
            Some(overview) => overview
                .peers
                .iter()
                .any(|peer| peer.name == host && peer.link.state == PeerLinkState::Connected),
            None => true,
        }
    }

    fn mention_host_entry(&self, host: &str) -> Option<&MentionHostPresets> {
        if !self.mention_host_allowed(host) {
            return None;
        }
        let entry = self.mention_hosts.hosts.get(host)?;
        if let Some(peer) = self
            .settings
            .hosts
            .as_ref()
            .and_then(|overview| overview.peers.iter().find(|peer| peer.name == host))
            && entry
                .bound_id
                .as_ref()
                .is_some_and(|bound| bound != &peer.host_id)
        {
            return None;
        }
        Some(entry)
    }

    /// The presets the `@` menu offers on the mention target's host: this host's saved
    /// presets, or a connected paired host's loaded presets. Never this host's for a peer.
    pub(crate) fn mention_presets_for(&self, host: Option<&str>) -> &[HarnessPreset] {
        match host {
            None => &self.settings.local_presets().presets,
            Some(host) => self
                .mention_host_entry(host)
                .and_then(|entry| entry.presets.as_ref())
                .map_or(&[], |settings| settings.presets.as_slice()),
        }
    }

    /// Installed harnesses on the mention target's host. A paired host's come only from that
    /// host's `/api/harnesses?host=`, never from this host's discovery.
    pub(crate) fn mention_installed_harnesses(&self, host: Option<&str>) -> Vec<HarnessId> {
        match host {
            None => self.launch_harnesses(),
            Some(host) => {
                let Some(harnesses) = self
                    .mention_host_entry(host)
                    .and_then(|entry| entry.harnesses.as_deref())
                else {
                    return Vec::new();
                };
                HarnessId::ALL
                    .into_iter()
                    .filter(|id| {
                        harnesses.iter().any(|installation| {
                            installation.harness == *id
                                && installation.status == HarnessStatus::Available
                        })
                    })
                    .collect()
            }
        }
    }

    /// Read a paired launch target's harnesses, presets and model catalogue once. Nothing
    /// falls back to this host's records when the read fails or is still pending.
    pub(crate) fn ensure_launch_host_data(&mut self) {
        if self.tab != super::Tab::NewConversation
            && !self.shell.new_agent_open
            && !self.nav.palette.open
        {
            return;
        }
        if self.conn != ConnState::Live {
            return;
        }
        self.ensure_launch_sandbox_data();
        if !self.mention_hosts.hosts_checked
            && (self.launch_target_host().is_some()
                || self.projects.iter().any(|project| !project.remotes.is_empty()))
        {
            self.ensure_hosts_loaded();
        }
        let Some(host) = self.launch_target_host() else {
            return;
        };
        // Wait for `/api/hosts` before reading a paired host: a reused name without its
        // permanent id could otherwise read another machine's data.
        if self.settings.hosts.is_none() {
            self.ensure_hosts_loaded();
            return;
        }
        if !self.mention_host_allowed(&host) {
            self.remove_mention_host(&host);
            return;
        }
        // A renamed or re-paired host is not the one this target pinned: read nothing.
        if let Some(expected) = self.launch_target_host_id()
            && self
                .settings
                .hosts
                .as_ref()
                .is_some_and(|overview| {
                    overview
                        .peers
                        .iter()
                        .find(|peer| peer.name == host)
                        .is_some_and(|peer| peer.host_id != expected)
                })
        {
            self.remove_mention_host(&host);
            return;
        }
        let Some(net) = self.net.clone() else {
            return;
        };
        let bound = self
            .settings
            .hosts
            .as_ref()
            .and_then(|overview| overview.peers.iter().find(|peer| peer.name == host))
            .map(|peer| peer.host_id.clone());
        let epoch = self.mention_hosts.epoch;
        let mut want_presets = false;
        let mut want_harnesses = false;
        let mut want_catalog = false;
        {
            let entry = self.mention_hosts.hosts.entry(host.clone()).or_default();
            if entry.bound_id.is_none() {
                entry.bound_id = bound;
            }
            if entry.presets.is_none() && !entry.presets_pending && !entry.presets_failed {
                entry.presets_pending = true;
                want_presets = true;
            }
            if entry.harnesses.is_none() && !entry.harnesses_pending && !entry.harnesses_failed {
                entry.harnesses_pending = true;
                want_harnesses = true;
            }
            if entry.catalog.is_none() && !entry.catalog_pending && !entry.catalog_failed {
                entry.catalog_pending = true;
                want_catalog = true;
            }
        }
        if want_presets {
            net.send(crate::net::NetCommand::HttpGet {
                id: mention_presets_request_id("presets", epoch, &host),
                path: on_host("/api/settings/harness-presets", Some(&host)),
            });
        }
        if want_harnesses {
            net.send(crate::net::NetCommand::HttpGet {
                id: mention_presets_request_id("harnesses", epoch, &host),
                path: on_host("/api/harnesses", Some(&host)),
            });
        }
        if want_catalog {
            net.send(crate::net::NetCommand::HttpGet {
                id: mention_presets_request_id("models", epoch, &host),
                path: on_host("/api/harnesses/models", Some(&host)),
            });
        }
    }

    /// Read the paired host's presets and harnesses when its `@` menu opens, and once per
    /// opening: that host doesn't say when its presets change. What was loaded before stays
    /// listed meanwhile. Safe to call on any change that may open, close or move the menu. A
    /// local target keeps the launch menu's existing settings reads.
    pub(crate) fn ensure_mention_host_data(&mut self) {
        if self.tab == super::Tab::NewConversation
            || self.shell.new_agent_open
            || self.nav.palette.open
        {
            self.ensure_launch_host_data();
        }
        let target = self
            .mention_target_host()
            .filter(|_| self.active_mention_query().is_some());
        if self.mention_hosts.open_for != target {
            self.invalidate_mention_requests();
            self.mention_hosts.open_for = target.clone();
            if let Some(entry) = target.as_ref().and_then(|host| self.mention_hosts.hosts.get_mut(host)) {
                entry.presets_stale = true;
                entry.harnesses_stale = true;
            }
        }
        if self.conn != ConnState::Live {
            return;
        }
        let Some(host) = target else {
            return;
        };
        if !self.mention_hosts.hosts_checked {
            self.ensure_hosts_loaded();
        }
        if !self.mention_host_allowed(&host) {
            self.remove_mention_host(&host);
            return;
        }
        let Some(net) = self.net.clone() else {
            return;
        };
        let bound = self
            .settings
            .hosts
            .as_ref()
            .and_then(|overview| overview.peers.iter().find(|peer| peer.name == host))
            .map(|peer| peer.host_id.clone());
        let epoch = self.mention_hosts.epoch;
        let mut want_presets = false;
        let mut want_harnesses = false;
        {
            let entry = self.mention_hosts.hosts.entry(host.clone()).or_default();
            if entry.bound_id.is_none() {
                entry.bound_id = bound;
            }
            if (entry.presets.is_none() || entry.presets_stale) && !entry.presets_pending && !entry.presets_failed {
                entry.presets_stale = false;
                entry.presets_pending = true;
                want_presets = true;
            }
            if (entry.harnesses.is_none() || entry.harnesses_stale)
                && !entry.harnesses_pending
                && !entry.harnesses_failed
            {
                entry.harnesses_stale = false;
                entry.harnesses_pending = true;
                want_harnesses = true;
            }
        }
        if want_presets {
            net.send(crate::net::NetCommand::HttpGet {
                id: mention_presets_request_id("presets", epoch, &host),
                path: on_host("/api/settings/harness-presets", Some(&host)),
            });
        }
        if want_harnesses {
            net.send(crate::net::NetCommand::HttpGet {
                id: mention_presets_request_id("harnesses", epoch, &host),
                path: on_host("/api/harnesses", Some(&host)),
            });
        }
    }

    /// Bind or drop cached paired-host presets after `/api/hosts` names the peers: a peer
    /// that went offline, went missing or was replaced under the same name loses its cache
    /// and any reply still owed. Unchanged connected hosts keep their loaded data.
    pub(crate) fn mention_presets_observe_hosts(&mut self) {
        let Some(overview) = self.settings.hosts.as_ref() else {
            return;
        };
        let connected: HashMap<&str, &str> = overview
            .peers
            .iter()
            .filter(|peer| peer.link.state == PeerLinkState::Connected)
            .map(|peer| (peer.name.as_str(), peer.host_id.as_str()))
            .collect();
        let mut remove = Vec::new();
        for (name, entry) in self.mention_hosts.hosts.iter_mut() {
            match connected.get(name.as_str()) {
                None => remove.push(name.clone()),
                Some(id) => match &entry.bound_id {
                    Some(bound) if bound != *id => remove.push(name.clone()),
                    None => entry.bound_id = Some((*id).to_owned()),
                    _ => {}
                },
            }
        }
        if remove.is_empty() {
            return;
        }
        for name in remove {
            self.mention_hosts.hosts.remove(&name);
        }
        self.invalidate_mention_requests();
    }

    fn launch_host_entry(&self, host: &str) -> Option<&MentionHostPresets> {
        if let Some(expected) = self.launch_target_host_id()
            && let Some(overview) = self.settings.hosts.as_ref()
            && let Some(peer) = overview.peers.iter().find(|peer| peer.name == host)
            && peer.host_id != expected
        {
            return None;
        }
        self.mention_host_entry(host)
    }

    /// The paired launch target's real presets, harnesses and model catalogue. `None` here
    /// means local settings; a paired host with no loaded data offers none of its own.
    pub(crate) fn launch_host_presets(&self, host: Option<&str>) -> Option<&HarnessPresetSettings> {
        match host {
            None => Some(self.settings.local_presets()),
            Some(host) => self
                .launch_host_entry(host)
                .and_then(|entry| entry.presets.as_ref()),
        }
    }

    pub(crate) fn launch_host_catalog(&self, host: Option<&str>) -> Option<&HarnessModelCatalog> {
        match host {
            None => Some(self.settings.local_catalog()),
            Some(host) => self
                .launch_host_entry(host)
                .and_then(|entry| entry.catalog.as_ref()),
        }
    }

    pub(crate) fn launch_host_harnesses(&self, host: &str) -> Option<Vec<HarnessId>> {
        let harnesses = self.launch_host_entry(host)?.harnesses.as_deref()?;
        Some(
            HarnessId::ALL
                .into_iter()
                .filter(|id| {
                    harnesses.iter().any(|installation| {
                        installation.harness == *id
                            && installation.status == HarnessStatus::Available
                    })
                })
                .collect(),
        )
    }

    fn remove_mention_host(&mut self, host: &str) {
        if self.mention_hosts.hosts.remove(host).is_some() {
            self.invalidate_mention_requests();
        }
    }

    fn invalidate_mention_requests(&mut self) {
        self.mention_hosts.epoch = self.mention_hosts.epoch.wrapping_add(1);
        for entry in self.mention_hosts.hosts.values_mut() {
            entry.presets_pending = false;
            entry.harnesses_pending = false;
            entry.catalog_pending = false;
            entry.presets_failed = false;
            entry.harnesses_failed = false;
            entry.catalog_failed = false;
        }
    }

    /// A `mention_presets:` read answered. Replies from before a reconnect, host change or
    /// peer invalidation are dropped, and failures leave no local fallback.
    pub(crate) fn on_mention_presets_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        _error: Option<String>,
    ) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some((kind, epoch, host)) = parse_mention_presets_request(id) else {
            return;
        };
        if epoch != self.mention_hosts.epoch {
            return;
        }
        if !self.mention_host_allowed(host) {
            self.remove_mention_host(host);
            return;
        }
        let bound = self
            .settings
            .hosts
            .as_ref()
            .and_then(|overview| overview.peers.iter().find(|peer| peer.name == host))
            .map(|peer| peer.host_id.clone());
        let Some(entry) = self.mention_hosts.hosts.get_mut(host) else {
            return;
        };
        if let Some(bound) = bound {
            if entry.bound_id.as_ref().is_some_and(|old| old != &bound) {
                return;
            }
            entry.bound_id.get_or_insert(bound);
        }
        let payload = result.filter(|_| ok);
        match kind {
            "presets" => {
                entry.presets_pending = false;
                let parsed = payload.and_then(|value| {
                    serde_json::from_value::<HarnessPresetSettings>(value).ok()
                });
                if let Some(settings) = parsed {
                    entry.presets = Some(settings);
                    entry.presets_failed = false;
                } else {
                    entry.presets = None;
                    entry.presets_failed = true;
                }
            }
            "harnesses" => {
                entry.harnesses_pending = false;
                let parsed = payload.and_then(|value| {
                    serde_json::from_value::<HarnessList>(value.clone())
                        .ok()
                        .map(|list| list.harnesses)
                        .or_else(|| {
                            serde_json::from_value::<Vec<HarnessInstallation>>(value).ok()
                        })
                });
                if let Some(harnesses) = parsed {
                    entry.harnesses = Some(harnesses);
                    entry.harnesses_failed = false;
                } else {
                    entry.harnesses = None;
                    entry.harnesses_failed = true;
                }
            }
            "models" => {
                entry.catalog_pending = false;
                let parsed = payload
                    .and_then(|value| serde_json::from_value::<HarnessModelCatalog>(value).ok());
                if let Some(catalog) = parsed {
                    entry.catalog = Some(catalog);
                    entry.catalog_failed = false;
                } else {
                    entry.catalog = None;
                    entry.catalog_failed = true;
                }
            }
            _ => {}
        }
        if kind == "harnesses"
            && (self.tab == super::Tab::NewConversation
                || self.shell.new_agent_open
                || self.nav.palette.open)
        {
            self.normalise_launch_harness();
        }
    }

    /// Read the paired hosts again, for a page that offers a host picker: on entering it, on
    /// a reconnect and on the `settings` topic, as Vue's `loadHosts`. Link states change, so a
    /// page never relies on a list read earlier. One read at a time.
    pub fn ensure_hosts_loaded(&mut self) {
        if self.conn != ConnState::Live || self.hosts_requested {
            return;
        }
        if let Some(net) = &self.net {
            self.hosts_requested = true;
            net.send(crate::net::NetCommand::HttpGet {
                id: "settings:hosts".into(),
                path: "/api/hosts".into(),
            });
        }
    }

    /// The `/api/hosts` reply has arrived (or failed): allow the next read, and bind each
    /// page's chosen host to its `host_id`, voiding pins if the name now names another host.
    pub(crate) fn hosts_on_reply(&mut self) {
        self.hosts_requested = false;
        // A change during the read may be newer than its answer, so one more read follows.
        let again = std::mem::take(&mut self.hosts_changed);
        self.mention_hosts.hosts_checked = !again;
        if again && matches!(self.tab, super::Tab::Usage | super::Tab::Routines) {
            self.ensure_hosts_loaded();
        }
        let Some(peers) = self.settings.hosts.as_ref().map(|h| h.peers.clone()) else {
            return;
        };
        for scope in [&mut self.usage.host, &mut self.routines.host] {
            scope.observe(&peers);
        }
        self.mention_presets_observe_hosts();
        self.sandboxes_observe_hosts();
        self.ensure_mention_host_data();
        self.refresh_launch_target_fence();
    }

    /// A `settings` change (pairing, renames, link changes or saved presets): pages showing a
    /// host picker read the hosts again. Settings reads them itself. The composer's cached
    /// paired presets are dropped so the next remote read gets fresh data and a failed read can
    /// recover; this host's conversations stay local and issue no host reads.
    pub(crate) fn hosts_on_data_changed(&mut self, payload: &serde_json::Value) {
        let settings = payload
            .get("topics")
            .and_then(|t| t.as_array())
            .is_some_and(|t| t.iter().any(|t| t == "settings"));
        if !settings {
            return;
        }
        self.hosts_changed |= self.hosts_requested;
        self.reset_mention_presets();
        if matches!(self.tab, super::Tab::Usage | super::Tab::Routines) {
            self.ensure_hosts_loaded();
        } else if matches!(self.tab, super::Tab::Conversation | super::Tab::NewConversation) {
            self.ensure_mention_host_data();
        }
        if self.tab == super::Tab::NewConversation
            || self.shell.new_agent_open
            || self.nav.palette.open
        {
            self.ensure_launch_host_data();
        }
    }

    /// Names of the paired hosts a page offers now, in the server's order.
    pub fn connected_hosts(&self, list: HostList) -> Vec<&str> {
        self.settings
            .hosts
            .iter()
            .flat_map(|h| &h.peers)
            .filter(|p| p.link.state == PeerLinkState::Connected)
            .filter(|p| list == HostList::Connected || p.show_agents)
            .map(|p| p.name.as_str())
            .collect()
    }

    pub fn host_connected(&self, list: HostList, name: &str) -> bool {
        self.connected_hosts(list).contains(&name)
    }

    /// The picker's options: This host, each connected host, and the chosen host marked
    /// offline when it is no longer connected. Empty when there is nothing to choose.
    pub fn host_options(&self, list: HostList, selected: Option<&str>) -> Vec<SelectOption> {
        let connected = self.connected_hosts(list);
        let mut options = vec![SelectOption::new(THIS_HOST, "This host")];
        options.extend(connected.iter().map(|&n| SelectOption::new(n, n)));
        if let Some(s) = selected.filter(|s| !connected.contains(s)) {
            options.push(SelectOption::new(s, format!("{s} (offline)")));
        }
        if options.len() > 1 { options } else { Vec::new() }
    }

    /// Where a write for `pin` goes: the pinned host's `path`, or `None` when the page has
    /// moved to another host since the pin, or the pinned host is not connected. Drop the
    /// write then, and keep the local data untouched.
    pub fn host_write_path(
        &self,
        list: HostList,
        scope: &HostScope,
        pin: &HostPin,
        path: &str,
    ) -> Option<String> {
        if !scope.holds(pin) {
            return None;
        }
        match pin.host.as_deref() {
            None => Some(path.to_owned()),
            Some(h) if self.host_connected(list, h) => Some(on_host(path, Some(h))),
            Some(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::conversation::{ChipTone, MentionKind, outgoing_text};
    use crate::state::Tab;
    use rune::TextEdit;
    use serde_json::json;

    #[test]
    fn demo_paired_host_presets_work_in_thread_and_new_agent_without_local_fallback() {
        let mut s = AppState::demo();

        // Paired host's presets and harnesses in a remote thread.
        s.select_session("sess_mobile");
        s.composer = TextEdit::new("@");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.on_composer_changed();
        let candidates = s.mention_candidates();
        let remote_opus = candidates
            .iter()
            .find(|c| c.name == "Remote Opus")
            .expect("paired host preset is offered");
        assert_eq!(remote_opus.id, "preset:preset_remote_opus");
        assert_eq!(remote_opus.token, "[patterm_preset:Remote Opus]");
        assert_eq!(remote_opus.detail.as_deref(), Some("Claude preset"));
        assert!(
            candidates.iter().all(|c| c.name != "Opus deep" && c.name != "Fast"),
            "this host's same-harness presets are not borrowed for the paired host"
        );
        assert!(
            candidates
                .iter()
                .any(|c| c.token == "[patterm_harness:claude]")
        );
        assert!(
            !candidates
                .iter()
                .any(|c| c.token == "[patterm_harness:opencode]"),
            "a harness missing on the paired host is hidden"
        );

        let selected = remote_opus.clone();
        s.complete_mention(&selected.token, &selected.label);
        assert_eq!(outgoing_text(&s.composer), "[patterm_preset:Remote Opus]");
        let chip = s.mention_chip(&selected.token).expect("launch chip");
        assert_eq!(chip.name, "Remote Opus");
        assert_eq!(chip.tone, ChipTone::Launch);
        assert_eq!(chip.harness.as_deref(), Some("claude"));

        // A local thread keeps this host's presets.
        s.select_session("sess_rune_spike");
        s.composer = TextEdit::new("@");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.on_composer_changed();
        let local_opus = s
            .mention_candidates()
            .into_iter()
            .find(|c| c.name == "Opus deep")
            .expect("local preset");
        assert_eq!(local_opus.id, "preset:preset_opus_high");
        assert_eq!(local_opus.token, "[patterm_preset:Opus deep]");

        assert_eq!(s.mention_chip(&local_opus.token).unwrap().harness.as_deref(), Some("claude"));

        // The new-agent composer uses the chosen remote project's host.
        s.selected_project_id = Some("proj_rune".into());
        s.tab = Tab::NewConversation;
        s.shell.new_agent_open = false;
        s.shell.launch_prompt = TextEdit::new("@");
        s.shell.launch_prompt.anchor = 1;
        s.shell.launch_prompt.focus = 1;
        s.on_composer_changed();
        assert!(s.mention_chip(&local_opus.token).unwrap().harness.is_none());
        let hero = s.mention_candidates();
        assert!(hero.iter().any(|c| c.id == "preset:preset_remote_opus"));
        assert!(hero.iter().any(|c| c.token == "[patterm_harness:claude]"));

        // Offline peer: no cached paired presets and no local fallback.
        if let Some(overview) = s.settings.hosts.as_mut()
            && let Some(peer) = overview.peers.iter_mut().find(|p| p.name == "mac-studio")
        {
            peer.link.state = PeerLinkState::Offline;
        }
        s.shell.launch_prompt = TextEdit::new("@");
        s.shell.launch_prompt.anchor = 1;
        s.shell.launch_prompt.focus = 1;
        s.on_composer_changed();
        let offline = s.mention_candidates();
        assert!(
            offline
                .iter()
                .all(|c| !matches!(c.kind, MentionKind::Preset(_) | MentionKind::Launcher(_))),
            "an offline paired host offers no launchers: {offline:?}"
        );

        // Missing peer under this name.
        if let Some(overview) = s.settings.hosts.as_mut() {
            overview.peers.retain(|p| p.name != "mac-studio");
        }
        s.shell.launch_prompt = TextEdit::new("@");
        s.shell.launch_prompt.anchor = 1;
        s.shell.launch_prompt.focus = 1;
        s.on_composer_changed();
        assert!(
            s.mention_candidates()
                .iter()
                .all(|c| !matches!(c.kind, MentionKind::Preset(_) | MentionKind::Launcher(_)))
        );
    }

    #[test]
    fn paired_host_same_name_preset_and_stale_replies_stay_fenced() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.reset_mention_presets();
        let stale_epoch = s.mention_hosts.epoch;
        let stale_presets = mention_presets_request_id("presets", stale_epoch, "mac-studio");

        // A reconnect drops the old read and accepts the fresh one.
        s.reset_mention_presets();
        s.mention_hosts.hosts.insert(
            "mac-studio".into(),
            MentionHostPresets {
                bound_id: Some("host_mac".into()),
                ..Default::default()
            },
        );
        s.on_mention_presets_reply(
            &stale_presets,
            true,
            Some(json!({
                "presets": [{ "id": "stale", "harness": "claude", "name": "Stale" }],
                "defaultPresetIdByHarness": {},
            })),
            None,
        );
        assert!(s.mention_hosts.hosts["mac-studio"].presets.is_none());

        let epoch = s.mention_hosts.epoch;
        s.on_mention_presets_reply(
            &mention_presets_request_id("presets", epoch, "mac-studio"),
            true,
            Some(json!({
                "presets": [{
                    "id": "remote_opus",
                    "harness": "claude",
                    "name": "Opus deep",
                    "model": null,
                    "reasoning": null,
                    "serviceTier": null,
                    "look": null
                }],
                "defaultPresetIdByHarness": { "claude": "remote_opus" },
            })),
            None,
        );
        s.on_mention_presets_reply(
            &mention_presets_request_id("harnesses", epoch, "mac-studio"),
            true,
            Some(json!({
                "harnesses": [{
                    "id": "h_claude",
                    "harness": "claude",
                    "executablePath": "/usr/bin/claude",
                    "version": "1.0.0",
                    "status": "available",
                    "discoveredAt": "2026-12-01T00:00:00Z",
                    "lastCheckedAt": "2026-12-01T00:00:00Z"
                }],
            })),
            None,
        );

        s.select_session("sess_mobile");
        s.composer = TextEdit::new("@");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.on_composer_changed();
        let remote_opus = s
            .mention_candidates()
            .into_iter()
            .find(|c| c.name == "Opus deep" && c.kind == MentionKind::Preset("claude".into()))
            .expect("paired host's same-name preset");
        assert_eq!(remote_opus.id, "preset:remote_opus");
        assert_eq!(remote_opus.token, "[patterm_preset:Opus deep]");
        s.complete_mention(&remote_opus.token, &remote_opus.label);
        assert_eq!(outgoing_text(&s.composer), "[patterm_preset:Opus deep]");

        // Switching to this host's thread fences a read still owed to the paired host.
        s.composer = TextEdit::new("@");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.on_composer_changed();
        let switched = mention_presets_request_id("presets", s.mention_hosts.epoch, "mac-studio");
        s.select_session("sess_rune_spike");
        s.composer = TextEdit::new("@");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.on_composer_changed();
        s.on_mention_presets_reply(
            &switched,
            true,
            Some(json!({
                "presets": [{ "id": "late", "harness": "claude", "name": "Late" }],
                "defaultPresetIdByHarness": {},
            })),
            None,
        );
        assert_eq!(
            s.mention_hosts.hosts["mac-studio"].presets.as_ref().unwrap().presets[0].name,
            "Opus deep"
        );
        let local_opus = s
            .mention_candidates()
            .into_iter()
            .find(|c| c.name == "Opus deep" && c.kind == MentionKind::Preset("claude".into()))
            .expect("local preset");
        assert_eq!(local_opus.id, "preset:preset_opus_high");
        assert_eq!(local_opus.token, "[patterm_preset:Opus deep]");

        // Re-pairing the same name to another host drops its cached presets and owed reply.
        let owed = mention_presets_request_id("presets", s.mention_hosts.epoch, "mac-studio");
        if let Some(overview) = s.settings.hosts.as_mut()
            && let Some(peer) = overview.peers.iter_mut().find(|p| p.name == "mac-studio")
        {
            peer.host_id = "host_mac_new".into();
        }
        s.hosts_on_reply();
        assert!(s.mention_hosts.hosts.get("mac-studio").is_none());
        s.mention_hosts.hosts.insert(
            "mac-studio".into(),
            MentionHostPresets {
                bound_id: Some("host_mac_new".into()),
                ..Default::default()
            },
        );
        s.on_mention_presets_reply(
            &owed,
            true,
            Some(json!({
                "presets": [{ "id": "owed", "harness": "claude", "name": "Owed" }],
                "defaultPresetIdByHarness": {},
            })),
            None,
        );
        assert!(s.mention_hosts.hosts["mac-studio"].presets.is_none());
    }

    #[test]
    fn paired_presets_are_read_once_each_time_the_menu_opens() {
        let mut s = AppState::demo();
        s.attach_net(crate::net::NetClient::connect("http://127.0.0.1:9".into(), std::sync::Arc::new(|_| {})));
        s.conn = ConnState::Live;
        let pending = |s: &AppState| {
            let entry = s.mention_hosts.hosts.get("mac-studio");
            entry.map(|e| (e.presets_pending, e.harnesses_pending))
        };
        let write = |s: &mut AppState, text: &str| {
            s.composer = TextEdit::new(text);
            (s.composer.anchor, s.composer.focus) = (text.len(), text.len());
            s.on_composer_changed();
        };

        // Opening the thread and typing prose read nothing.
        s.select_session("sess_mobile");
        write(&mut s, "Hello");
        assert_eq!(pending(&s), Some((false, false)));

        // `@` reads the peer again and lists what it had meanwhile; more keys read nothing.
        write(&mut s, "@");
        assert_eq!(pending(&s), Some((true, true)));
        assert!(s.mention_candidates().iter().any(|c| c.id == "preset:preset_remote_opus"));
        let epoch = s.mention_hosts.epoch;
        for (kind, reply) in [
            ("presets", json!({ "presets": [{ "id": "renamed", "harness": "claude", "name": "Renamed" }], "defaultPresetIdByHarness": {} })),
            ("harnesses", json!({ "harnesses": [] })),
        ] {
            s.on_mention_presets_reply(&mention_presets_request_id(kind, epoch, "mac-studio"), true, Some(reply), None);
        }
        assert_eq!(s.mention_presets_for(Some("mac-studio"))[0].name, "Renamed");
        write(&mut s, "@r");
        write(&mut s, "@re");
        assert_eq!(pending(&s), Some((false, false)), "one read per opening");
        write(&mut s, "");
        write(&mut s, "@");
        assert_eq!(pending(&s), Some((true, true)), "the next opening reads again");
        write(&mut s, "");

        // A settings change with the menu shut reads nothing. During a hosts read, however many
        // changes arrive, one more read follows it.
        s.hosts_requested = false;
        s.hosts_on_data_changed(&json!({ "topics": ["settings"] }));
        assert!(!s.hosts_requested && s.mention_hosts.hosts.is_empty());
        write(&mut s, "@");
        assert!(s.hosts_requested);
        s.hosts_on_data_changed(&json!({ "topics": ["settings"] }));
        s.hosts_on_data_changed(&json!({ "topics": ["settings"] }));
        s.hosts_on_reply();
        assert!(s.hosts_requested, "the answer may predate the change");
        s.hosts_on_reply();
        assert!(!s.hosts_requested, "two changes, one more read");
        assert_eq!(pending(&s), Some((true, true)));
    }

    #[test]
    fn settings_change_refreshes_paired_presets_and_recovers_failures() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.reset_mention_presets();
        s.mention_hosts.hosts.insert(
            "mac-studio".into(),
            MentionHostPresets {
                bound_id: Some("host_mac".into()),
                ..Default::default()
            },
        );
        let epoch = s.mention_hosts.epoch;
        s.on_mention_presets_reply(
            &mention_presets_request_id("presets", epoch, "mac-studio"),
            true,
            Some(json!({
                "presets": [{ "id": "old_remote", "harness": "claude", "name": "Old Remote" }],
                "defaultPresetIdByHarness": {},
            })),
            None,
        );
        s.on_mention_presets_reply(
            &mention_presets_request_id("harnesses", epoch, "mac-studio"),
            true,
            Some(json!({
                "harnesses": [{
                    "id": "h_claude",
                    "harness": "claude",
                    "executablePath": "/usr/bin/claude",
                    "version": "1.0.0",
                    "status": "available",
                    "discoveredAt": "2026-12-01T00:00:00Z",
                    "lastCheckedAt": "2026-12-01T00:00:00Z"
                }],
            })),
            None,
        );
        s.select_session("sess_mobile");
        s.composer = TextEdit::new("@");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.on_composer_changed();
        assert!(s.mention_candidates().iter().any(|c| c.name == "Old Remote"));

        // A settings change on the same connected host drops the old cache.
        s.hosts_on_data_changed(&json!({ "topics": ["settings"] }));
        assert!(s.mention_hosts.hosts.is_empty());
        s.composer = TextEdit::new("@");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.on_composer_changed();
        let refreshed = s.mention_candidates();
        assert!(refreshed.iter().all(|c| c.name != "Old Remote"));
        assert!(
            refreshed
                .iter()
                .all(|c| !matches!(c.kind, MentionKind::Preset(_) | MentionKind::Launcher(_))),
            "no local fallback while the paired read is fresh"
        );

        // A failed read does not fall back locally and can recover after settings change.
        s.mention_hosts.hosts.insert(
            "mac-studio".into(),
            MentionHostPresets {
                bound_id: Some("host_mac".into()),
                ..Default::default()
            },
        );
        let epoch = s.mention_hosts.epoch;
        s.on_mention_presets_reply(
            &mention_presets_request_id("presets", epoch, "mac-studio"),
            false,
            None,
            Some("peer unavailable".into()),
        );
        s.on_mention_presets_reply(
            &mention_presets_request_id("harnesses", epoch, "mac-studio"),
            false,
            None,
            Some("peer unavailable".into()),
        );
        assert!(s.mention_hosts.hosts["mac-studio"].presets_failed);
        assert!(s.mention_hosts.hosts["mac-studio"].harnesses_failed);
        s.composer = TextEdit::new("@");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.on_composer_changed();
        assert!(
            s.mention_candidates()
                .iter()
                .all(|c| !matches!(c.kind, MentionKind::Preset(_) | MentionKind::Launcher(_)))
        );

        s.hosts_on_data_changed(&json!({ "topics": ["settings"] }));
        assert!(s.mention_hosts.hosts.is_empty());
        s.mention_hosts.hosts.insert(
            "mac-studio".into(),
            MentionHostPresets {
                bound_id: Some("host_mac".into()),
                ..Default::default()
            },
        );
        let epoch = s.mention_hosts.epoch;
        s.on_mention_presets_reply(
            &mention_presets_request_id("presets", epoch, "mac-studio"),
            true,
            Some(json!({
                "presets": [{ "id": "new_remote", "harness": "claude", "name": "New Remote" }],
                "defaultPresetIdByHarness": {},
            })),
            None,
        );
        s.on_mention_presets_reply(
            &mention_presets_request_id("harnesses", epoch, "mac-studio"),
            true,
            Some(json!({
                "harnesses": [{
                    "id": "h_claude",
                    "harness": "claude",
                    "executablePath": "/usr/bin/claude",
                    "version": "1.0.0",
                    "status": "available",
                    "discoveredAt": "2026-12-01T00:00:00Z",
                    "lastCheckedAt": "2026-12-01T00:00:00Z"
                }],
            })),
            None,
        );
        s.composer = TextEdit::new("@");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.on_composer_changed();
        let recovered = s.mention_candidates();
        assert!(recovered.iter().any(|c| c.name == "New Remote"));
        assert!(recovered.iter().all(|c| c.name != "Old Remote"));
    }

    #[test]
    fn paired_launch_uses_only_the_target_hosts_presets_and_catalog() {
        let mut s = AppState::demo();
        s.settings.presets = HarnessPresetSettings::seeded();
        s.selected_project_id = Some("proj_rune".into());
        s.shell.launch_harness = HarnessId::Agy;
        s.shell.launch_preset = 0;
        s.tab = Tab::NewConversation;
        s.shell.new_agent_open = false;

        // The remote demo host has no Agy preset; never borrow this host's seeded default.
        let profiles = s.launch_profiles(HarnessId::Agy);
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].host.as_deref(), Some("mac-studio"));
        assert_eq!(profiles[0].id, None);
        assert_eq!(s.launch_selection().preset_id, None);
        assert!(!s.launch_harnesses().contains(&HarnessId::Agy));

        let mut defaults = DefaultPresetIds::default();
        defaults.set(HarnessId::Agy, Some("remote_agy_default".into()));
        let presets = HarnessPresetSettings {
            presets: vec![HarnessPreset {
                id: "remote_agy_default".into(),
                harness: HarnessId::Agy,
                name: "Remote Agy".into(),
                model: None,
                reasoning: None,
                service_tier: None,
                look: None,
            }],
            default_preset_id_by_harness: defaults,
        };
        let mut catalog = HarnessModelCatalog::default();
        catalog.providers.set(
            HarnessId::Agy,
            Some(patterm_protocol::harnesses::HarnessProviderCatalog {
                harness: HarnessId::Agy,
                source: patterm_protocol::harnesses::CatalogSource::Cli,
                refreshed_at: None,
                error: None,
                models: vec![patterm_protocol::harnesses::HarnessModel {
                    id: "gemini-4-neon".into(),
                    label: "Gemini 4 Neon".into(),
                    reasoning: vec!["low".into(), "medium".into(), "high".into()],
                    default_reasoning: Some("high".into()),
                    provider: None,
                    service_tiers: None,
                }],
            }),
        );
        let harnesses = vec![HarnessInstallation {
            id: "h_agy".into(),
            harness: HarnessId::Agy,
            executable_path: "/usr/bin/agy".into(),
            version: Some("1".into()),
            status: HarnessStatus::Available,
            discovered_at: "2026-12-01T00:00:00Z".into(),
            last_checked_at: "2026-12-01T00:00:00Z".into(),
            capabilities: None,
        }];
        let entry = s
            .mention_hosts
            .hosts
            .entry("mac-studio".into())
            .or_default();
        entry.presets = Some(presets);
        entry.harnesses = Some(harnesses);
        entry.catalog = Some(catalog);

        assert_eq!(
            s.launch_profiles(HarnessId::Agy)[0].id.as_deref(),
            Some("remote_agy_default")
        );
        assert!(s.launch_harnesses().contains(&HarnessId::Agy));
        assert_eq!(
            s.launch_selection().preset_id.as_deref(),
            Some("remote_agy_default")
        );
        s.open_palette();
        s.palette_push(crate::state::palette::PalettePage::Launch);
        assert!(
            s.palette_visible()
                .iter()
                .any(|row| row.label == "Preset" && row.hint.as_deref() == Some("Remote Agy")),
            "the palette launch page reads the target host's real preset"
        );
        s.close_palette();

        s.choose_launch_model("gemini-4-neon");
        s.choose_launch_reasoning("high");
        let selection = s.launch_selection();
        assert_eq!(selection.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(selection.reasoning.as_deref(), Some("high"));
        assert_eq!(selection.preset_id, None, "direct model launch sends no preset");
        assert_ne!(selection.preset_id.as_deref(), Some("preset_default_agy"));
        let payload = crate::state::shell::launch_agent_payload(
            HarnessId::Agy,
            selection.clone(),
            "proj_rune".into(),
            None,
            "hello".into(),
            true,
            Vec::new(),
        );
        assert_eq!(payload.preset, None);
        assert_eq!(payload.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(payload.reasoning.as_deref(), Some("high"));

        // Losing the remote presets must not replace the chosen model or fall back to local.
        s.mention_hosts
            .hosts
            .get_mut("mac-studio")
            .unwrap()
            .presets = None;
        let profiles = s.launch_profiles(HarnessId::Agy);
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].id, None);
        let selection = s.launch_selection();
        assert_eq!(selection.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(selection.reasoning.as_deref(), Some("high"));
        assert_eq!(selection.preset_id, None);
    }

    #[test]
    fn launch_host_data_loads_the_remote_catalogue_and_drops_stale_replies() {
        let mut s = AppState::demo();
        s.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        s.conn = ConnState::Live;
        s.selected_project_id = Some("proj_rune".into());
        s.tab = Tab::NewConversation;
        s.shell.new_agent_open = false;
        s.shell.launch_harness = HarnessId::Agy;
        s.settings.presets = HarnessPresetSettings::seeded();
        s.reset_mention_presets();
        s.ensure_launch_host_data();
        let epoch = s.mention_hosts.epoch;
        {
            let entry = &s.mention_hosts.hosts["mac-studio"];
            assert!(entry.presets_pending);
            assert!(entry.harnesses_pending);
            assert!(entry.catalog_pending);
        }
        s.on_mention_presets_reply(
            &mention_presets_request_id("models", epoch, "mac-studio"),
            true,
            Some(json!({
                "providers": {
                    "agy": {
                        "harness": "agy",
                        "source": "cli",
                        "models": [{
                            "id": "gemini-4-neon",
                            "label": "Gemini 4 Neon",
                            "reasoning": ["high"],
                            "defaultReasoning": "high"
                        }]
                    }
                }
            })),
            None,
        );
        assert_eq!(
            s.launch_models_for(HarnessId::Agy)[0].id,
            "gemini-4-neon"
        );
        assert_eq!(
            s.launch_model_display(HarnessId::Agy, Some("gemini-4-neon")),
            "Gemini 4 Neon"
        );
        assert_eq!(
            s.launch_reasoning_levels(HarnessId::Agy, Some("gemini-4-neon")),
            vec!["high".to_owned()]
        );
        let stale = mention_presets_request_id("harnesses", epoch, "mac-studio");
        s.mention_hosts.epoch = epoch.wrapping_add(1);
        s.on_mention_presets_reply(
            &stale,
            true,
            Some(json!({ "harnesses": [] })),
            None,
        );
        assert!(
            s.mention_hosts.hosts["mac-studio"].harnesses.is_none(),
            "a reply from the previous epoch is dropped"
        );
    }
}
