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

use patterm_protocol::hosts::{PeerHost, PeerLinkState};
use rune_kit::{SelectOption, SelectState};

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

impl AppState {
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
        let Some(peers) = self.settings.hosts.as_ref().map(|h| h.peers.clone()) else {
            return;
        };
        for scope in [&mut self.usage.host, &mut self.routines.host, &mut self.settings.host] {
            scope.observe(&peers);
        }
    }

    /// A `settings` change (pairing, renames, link changes): pages showing a host picker
    /// read the hosts again. Settings reads them itself.
    pub(crate) fn hosts_on_data_changed(&mut self, payload: &serde_json::Value) {
        let settings = payload
            .get("topics")
            .and_then(|t| t.as_array())
            .is_some_and(|t| t.iter().any(|t| t == "settings"));
        if settings && matches!(self.tab, super::Tab::Usage | super::Tab::Routines) {
            self.ensure_hosts_loaded();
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
