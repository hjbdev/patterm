//! Settings › Hosts: editing paired hosts (`HostSettings.vue`).
//!
//! The overview (`GET /api/hosts`) is read by `state::settings`. This module owns the
//! per-peer controls layered on it: Show agents here, linked projects with both sides,
//! suggestions from the git remote, manual linking with choices, safe unlinking and their
//! inline errors. Everything is keyed by the peer's permanent `host_id`, never its name.
//!
//! Every request carries a monotonic sequence id (`settings:host_edit:{seq}`) and the peer
//! identity it was sent for. A reply is accepted only while that exact request is still
//! pending for the same host identity and (for project reads) the same link snapshot. A
//! changed overview, a reconnect or an unpair voids pending work, so a late reply can never
//! land on another host or on a re-paired host. Failed requests stay failed until the owner
//! asks again: nothing here retries.

use std::collections::{HashMap, HashSet};

use patterm_protocol::hosts::{
    HostOverview, HostProjects, LinkProject, LinkSuggestion, LinkableProject, PeerDirection,
    PeerHost, PeerLinkState, ProjectLink, ShowAgents,
};
use rune_kit::ComboboxState;
use serde_json::Value;

use crate::net::NetCommand;

use super::{AppState, ConnState, url_encode_component};

const REQUEST_PREFIX: &str = "settings:host_edit:";

/// The permanent identity of a paired host as the overview shows it. A name change is not a
/// different host; a new endpoint or pairing record is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PeerIdentity {
    pub host_id: String,
    pub created_at: String,
    pub url: Option<String>,
    pub direction: PeerDirection,
    pub grant_id: Option<String>,
}

impl PeerIdentity {
    fn of(peer: &PeerHost) -> Self {
        Self {
            host_id: peer.host_id.clone(),
            created_at: peer.created_at.clone(),
            url: peer.url.clone(),
            direction: peer.direction,
            grant_id: peer.grant_id.clone(),
        }
    }
}

/// What cached project lists depend on besides the peer's identity: link state and links.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PeerSnapshotKey {
    pub link_state: PeerLinkState,
    pub links: Vec<(String, String)>,
}

impl PeerSnapshotKey {
    fn of(peer: &PeerHost) -> Self {
        let mut links: Vec<(String, String)> = peer
            .projects
            .iter()
            .map(|link| (link.project_id.clone(), link.remote_project_id.clone()))
            .collect();
        links.sort();
        links.dedup();
        Self {
            link_state: peer.link.state,
            links,
        }
    }
}

#[derive(Clone, Debug)]
enum WriteOp {
    ShowAgents,
    Link { from_form: bool },
    Unlink,
}

#[derive(Clone, Debug)]
struct PendingWrite {
    seq: u64,
    op: WriteOp,
    identity: PeerIdentity,
}

#[derive(Clone, Debug)]
struct PendingProjects {
    seq: u64,
    identity: PeerIdentity,
    snapshot: PeerSnapshotKey,
}

/// The two project choices in the Link a project form.
#[derive(Clone, Debug, Default)]
pub(crate) struct LinkForm {
    pub local: Option<String>,
    pub remote: Option<String>,
    pub local_combo: ComboboxState,
    pub remote_combo: ComboboxState,
    pub from_suggestion: bool,
}

/// One peer's editing state, by `host_id`.
#[derive(Clone, Debug, Default)]
pub(crate) struct PeerUi {
    pub(crate) identity: Option<PeerIdentity>,
    pub(crate) expanded: bool,
    pub(crate) error: Option<String>,
    pub(crate) link_error: Option<String>,
    pending_write: Option<PendingWrite>,
    pending_projects: Option<PendingProjects>,
    pub(crate) projects: Option<HostProjects>,
    projects_attempted_for: Option<PeerSnapshotKey>,
    pub(crate) projects_want_form: bool,
    pub(crate) link_form: Option<LinkForm>,
}

impl PeerUi {
    pub(crate) fn busy(&self) -> bool {
        self.pending_write.is_some()
    }

    pub(crate) fn loading_link_form(&self) -> bool {
        self.projects_want_form && self.pending_projects.is_some()
    }

    /// The owner is choosing, or waiting to choose, projects to link.
    fn linking(&self) -> bool {
        self.link_form.is_some() || self.projects_want_form
    }

    /// Give up on linking, and say why when the owner had asked for it.
    fn stop_linking(&mut self, why: String) {
        if self.linking() {
            self.expanded = true;
            self.error = Some(why);
        }
        self.link_form = None;
        self.link_error = None;
        self.projects_want_form = false;
    }

    /// Clear choices that are gone or that another link took, and keep the rest.
    fn prune_link_form(&mut self, peer: &PeerHost) {
        let (Some(form), Some(projects)) = (&mut self.link_form, &self.projects) else {
            return;
        };
        let free = |id: &String, options: Vec<&LinkableProject>| options.iter().any(|p| &p.id == id);
        form.local.take_if(|id| !free(id, link_local_options(peer, projects)));
        form.remote.take_if(|id| !free(id, link_remote_options(peer, projects)));
    }

    /// Valid, still-unlinked suggestions from the loaded project lists.
    pub(crate) fn suggestions<'a>(&'a self, peer: &PeerHost) -> Vec<SuggestionRow<'a>> {
        if peer.link.state != PeerLinkState::Connected
            || peer.host_id != self.identity.as_ref().map_or("", |id| &id.host_id)
        {
            return Vec::new();
        }
        let Some(projects) = self.projects.as_ref().filter(|p| p.host_id == peer.host_id) else {
            return Vec::new();
        };
        let mut seen_local = HashSet::new();
        let mut seen_remote = HashSet::new();
        let mut rows = Vec::new();
        for suggestion in &projects.suggestions {
            let Some(local) = projects.local.iter().find(|p| p.id == suggestion.project_id) else {
                continue;
            };
            let Some(remote) = projects
                .remote
                .iter()
                .find(|p| p.id == suggestion.remote_project_id)
            else {
                continue;
            };
            if peer.projects.iter().any(|link| {
                link.project_id == local.id || link.remote_project_id == remote.id
            }) {
                continue;
            }
            if !seen_local.insert(local.id.as_str()) || !seen_remote.insert(remote.id.as_str()) {
                continue;
            }
            rows.push(SuggestionRow {
                local,
                remote,
                git_remote: local.git_remote.as_deref(),
            });
        }
        rows
    }
}

pub(crate) struct SuggestionRow<'a> {
    pub local: &'a LinkableProject,
    pub remote: &'a LinkableProject,
    pub git_remote: Option<&'a str>,
}

/// A destructive unlink waiting on the owner's confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnlinkConfirm {
    pub host_id: String,
    pub project_id: String,
    pub remote_project_id: String,
    pub project_name: String,
    pub remote_project_name: String,
    pub peer_name: String,
}

#[derive(Default)]
pub(crate) struct PeerEditState {
    pub(crate) local_host_id: Option<String>,
    pub(crate) next_seq: u64,
    pub(crate) peers: HashMap<String, PeerUi>,
    pub(crate) confirm_unlink: Option<UnlinkConfirm>,
}

impl PeerEditState {
    pub(crate) fn next_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1).max(1);
        self.next_seq
    }

    pub(crate) fn peer(&self, host_id: &str) -> Option<&PeerUi> {
        self.peers.get(host_id)
    }

    pub(crate) fn peer_mut_for(&mut self, peer: &PeerHost) -> &mut PeerUi {
        let identity = PeerIdentity::of(peer);
        let entry = self.peers.entry(peer.host_id.clone()).or_default();
        if entry.identity.as_ref().is_some_and(|old| old != &identity) {
            *entry = PeerUi::default();
        }
        entry.identity = Some(identity);
        entry
    }

    fn clear_all(&mut self) {
        self.local_host_id = None;
        self.peers.clear();
        self.confirm_unlink = None;
    }

    pub(crate) fn reset_connection(&mut self) {
        self.clear_all();
    }
}

pub(crate) fn link_local_options<'a>(
    peer: &PeerHost,
    projects: &'a HostProjects,
) -> Vec<&'a LinkableProject> {
    projects
        .local
        .iter()
        .filter(|project| {
            !project.id.is_empty()
                && !peer
                    .projects
                    .iter()
                    .any(|link| link.project_id == project.id)
        })
        .collect()
}

pub(crate) fn link_remote_options<'a>(
    peer: &PeerHost,
    projects: &'a HostProjects,
) -> Vec<&'a LinkableProject> {
    projects
        .remote
        .iter()
        .filter(|project| {
            !project.id.is_empty()
                && !peer
                    .projects
                    .iter()
                    .any(|link| link.remote_project_id == project.id)
        })
        .collect()
}

/// Why the link form closed when its peer dropped. Cleared once the peer is back.
fn link_lost_notice(peer: &PeerHost) -> String {
    format!("{} disconnected. Try linking again once it returns.", peer.name)
}

fn first_suggestion(peer: &PeerHost, projects: &HostProjects) -> Option<(String, String)> {
    let linked_local: HashSet<&str> = peer
        .projects
        .iter()
        .map(|link| link.project_id.as_str())
        .collect();
    let linked_remote: HashSet<&str> = peer
        .projects
        .iter()
        .map(|link| link.remote_project_id.as_str())
        .collect();
    let mut seen_local = HashSet::new();
    let mut seen_remote = HashSet::new();
    projects.suggestions.iter().find_map(|suggestion: &LinkSuggestion| {
        let local_ok = projects.local.iter().any(|p| p.id == suggestion.project_id)
            && !linked_local.contains(suggestion.project_id.as_str());
        let remote_ok = projects
            .remote
            .iter()
            .any(|p| p.id == suggestion.remote_project_id)
            && !linked_remote.contains(suggestion.remote_project_id.as_str());
        if local_ok
            && remote_ok
            && seen_local.insert(suggestion.project_id.as_str())
            && seen_remote.insert(suggestion.remote_project_id.as_str())
        {
            Some((
                suggestion.project_id.clone(),
                suggestion.remote_project_id.clone(),
            ))
        } else {
            None
        }
    })
}

// ── Requests (existing server routes and protocol DTOs) ─────────────────────

fn request_id(seq: u64) -> String {
    format!("{REQUEST_PREFIX}{seq}")
}

fn peer_path(host_id: &str) -> String {
    format!("/api/hosts/peers/{}", url_encode_component(host_id))
}

fn show_agents_command(seq: u64, host_id: &str, show_agents: bool) -> NetCommand {
    NetCommand::HttpPut {
        id: request_id(seq),
        path: format!("{}/show-agents", peer_path(host_id)),
        body: serde_json::to_value(ShowAgents { show_agents }).ok(),
    }
}

fn projects_command(seq: u64, host_id: &str) -> NetCommand {
    NetCommand::HttpGet {
        id: request_id(seq),
        path: format!("{}/projects", peer_path(host_id)),
    }
}

fn link_command(seq: u64, host_id: &str, project_id: &str, remote_project_id: &str) -> NetCommand {
    NetCommand::HttpPost {
        id: request_id(seq),
        path: format!("{}/links", peer_path(host_id)),
        body: serde_json::to_value(LinkProject {
            project_id: project_id.to_owned(),
            remote_project_id: remote_project_id.to_owned(),
        })
        .ok(),
    }
}

fn unlink_command(seq: u64, host_id: &str, project_id: &str) -> NetCommand {
    NetCommand::HttpDelete {
        id: request_id(seq),
        path: format!(
            "{}/links/{}",
            peer_path(host_id),
            url_encode_component(project_id)
        ),
    }
}

// ── AppState integration ───────────────────────────────────────────────────

impl AppState {
    fn host_edit_send(&self, cmd: NetCommand) {
        if self.conn != ConnState::Live {
            return;
        }
        if let Some(net) = &self.net {
            net.send(cmd);
        }
    }

    fn host_edit_peer(&self, host_id: &str) -> Option<PeerHost> {
        self.settings
            .hosts
            .as_ref()?
            .peers
            .iter()
            .find(|peer| peer.host_id == host_id)
            .cloned()
    }

    fn host_edit_live(&self) -> bool {
        self.conn == ConnState::Live
    }

    /// Auto-loading suggestions is only wanted while Settings › Hosts is showing. `/api/hosts`
    /// is also read for Usage, Routines and remote `@` pickers; those screens must not fetch
    /// every connected peer's project list.
    fn host_edit_hosts_page(&self) -> bool {
        self.tab == super::Tab::Settings
            && self.settings.section == super::settings::SettingsSection::Hosts
    }

    /// Reconcile the editing state with the current overview. Removes forgotten hosts,
    /// resets a changed host identity, and starts the one suggestion read for a connected
    /// peer whose link snapshot is new. A failed read is marked attempted for that snapshot,
    /// so this never retries it.
    pub(crate) fn host_edit_sync_overview(&mut self) {
        let Some(overview) = self.settings.hosts.clone() else {
            self.settings.peer_edit.clear_all();
            return;
        };
        let can_send = self.host_edit_live() && self.host_edit_hosts_page();
        let mut commands = Vec::new();
        {
            let pe = &mut self.settings.peer_edit;
            if pe
                .local_host_id
                .as_deref()
                .is_some_and(|old| old != overview.identity.host_id.as_str())
            {
                pe.peers.clear();
                pe.confirm_unlink = None;
            }
            pe.local_host_id = Some(overview.identity.host_id.clone());
            let present: HashSet<&str> = overview
                .peers
                .iter()
                .map(|peer| peer.host_id.as_str())
                .collect();
            pe.peers.retain(|host_id, _| present.contains(host_id.as_str()));
            if let Some(confirm) = &pe.confirm_unlink
                && !overview.peers.iter().any(|peer| {
                    peer.host_id == confirm.host_id
                        && peer.projects.iter().any(|link| {
                            link.project_id == confirm.project_id
                                && link.remote_project_id == confirm.remote_project_id
                        })
                })
            {
                pe.confirm_unlink = None;
            }

            let mut fetch = Vec::new();
            for peer in &overview.peers {
                let identity = PeerIdentity::of(peer);
                let snapshot = PeerSnapshotKey::of(peer);
                let entry = pe.peers.entry(peer.host_id.clone()).or_default();
                if entry
                    .identity
                    .as_ref()
                    .is_some_and(|old| old != &identity)
                {
                    let linking = entry.linking();
                    *entry = PeerUi::default();
                    if linking {
                        entry.expanded = true;
                        entry.error = Some(format!("The pairing with {} changed. Try linking again.", peer.name));
                    }
                }
                entry.identity = Some(identity.clone());
                if peer.link.state == PeerLinkState::Connected {
                    // Links changed elsewhere: keep the form and its list until the new one lands.
                    entry.prune_link_form(peer);
                    entry.error.take_if(|error| *error == link_lost_notice(peer));
                } else {
                    // Its return reads the projects again, even with the same links.
                    entry.projects = None;
                    entry.pending_projects = None;
                    entry.projects_attempted_for = None;
                    entry.stop_linking(link_lost_notice(peer));
                }
                if !can_send && entry.pending_projects.is_none() {
                    entry.projects_want_form = false;
                }
                if can_send
                    && peer.link.state == PeerLinkState::Connected
                    && !entry.busy()
                    && entry.pending_projects.is_none()
                    && entry.projects_attempted_for.as_ref() != Some(&snapshot)
                {
                    fetch.push((peer.host_id.clone(), identity, snapshot));
                }
            }
            for (host_id, identity, snapshot) in fetch {
                let seq = pe.next_seq();
                if let Some(entry) = pe.peers.get_mut(&host_id) {
                    entry.pending_projects = Some(PendingProjects {
                        seq,
                        identity,
                        snapshot: snapshot.clone(),
                    });
                    entry.projects_attempted_for = Some(snapshot);
                    commands.push(projects_command(seq, &host_id));
                }
            }
        }
        for cmd in commands {
            self.host_edit_send(cmd);
        }
    }

    /// Drop one peer's editing state when it is unpaired. Its late replies then find no
    /// pending request and are ignored.
    pub(crate) fn host_edit_forget_peer(&mut self, host_id: &str) {
        let pe = &mut self.settings.peer_edit;
        pe.peers.remove(host_id);
        if pe
            .confirm_unlink
            .as_ref()
            .is_some_and(|confirm| confirm.host_id == host_id)
        {
            pe.confirm_unlink = None;
        }
    }

    /// A new connection: no reply owed by the old one may land, and no old edit stays busy.
    pub(crate) fn host_edit_on_connected(&mut self) {
        self.settings.peer_edit.reset_connection();
    }

    /// The connection dropped: no request stays busy and no old reply can update an edit.
    pub(crate) fn host_edit_on_disconnect(&mut self) {
        let pe = &mut self.settings.peer_edit;
        pe.confirm_unlink = None;
        for ui in pe.peers.values_mut() {
            ui.pending_write = None;
            ui.pending_projects = None;
            ui.projects_want_form = false;
            ui.link_form = None;
            ui.link_error = None;
        }
    }

    fn apply_overview_from_hosts(&mut self, overview: HostOverview) {
        self.settings.hosts = Some(overview);
        self.host_edit_sync_overview();
        self.hosts_on_reply();
    }

    /// The reply of a host-edit request. Stale, wrong-host and already-superseded replies
    /// are dropped silently.
    pub(crate) fn host_edit_on_reply(
        &mut self,
        kind: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if !self.host_edit_live() {
            return;
        }
        let Some(seq) = kind
            .strip_prefix("host_edit:")
            .and_then(|rest| rest.parse::<u64>().ok())
        else {
            return;
        };
        let Some(host_id) = self.settings.peer_edit.peers.iter().find_map(|(id, ui)| {
            let write = ui
                .pending_write
                .as_ref()
                .is_some_and(|pending| pending.seq == seq);
            let projects = ui
                .pending_projects
                .as_ref()
                .is_some_and(|pending| pending.seq == seq);
            (write || projects).then(|| id.clone())
        }) else {
            return;
        };
        let Some(peer) = self.host_edit_peer(&host_id) else {
            self.host_edit_forget_peer(&host_id);
            return;
        };
        let identity = PeerIdentity::of(&peer);
        let snapshot = PeerSnapshotKey::of(&peer);
        let is_write = self
            .settings
            .peer_edit
            .peer(&host_id)
            .is_some_and(|ui| {
                ui.pending_write
                    .as_ref()
                    .is_some_and(|pending| pending.seq == seq)
            });

        if is_write {
            let Some(pending) = self
                .settings
                .peer_edit
                .peers
                .get_mut(&host_id)
                .and_then(|ui| ui.pending_write.take())
            else {
                return;
            };
            if pending.identity != identity {
                self.host_edit_forget_peer(&host_id);
                self.host_edit_sync_overview();
                return;
            }
            if !ok {
                let message = error.unwrap_or_else(|| "The request failed.".into());
                if let Some(ui) = self.settings.peer_edit.peers.get_mut(&host_id) {
                    match pending.op {
                        WriteOp::ShowAgents | WriteOp::Unlink => {
                            ui.error = Some(message);
                        }
                        WriteOp::Link { from_form, .. } => {
                            if from_form && ui.link_form.is_some() {
                                ui.link_error = Some(message);
                            } else {
                                ui.error = Some(message);
                            }
                        }
                    }
                }
                // A read skipped while a write was pending may start now; the failed write
                // itself is never retried.
                self.host_edit_sync_overview();
                return;
            }
            match pending.op {
                WriteOp::ShowAgents => {
                    let parsed = result
                        .and_then(|value| serde_json::from_value::<HostOverview>(value).ok());
                    let Some(overview) = parsed else {
                        if let Some(ui) = self.settings.peer_edit.peers.get_mut(&host_id) {
                            ui.error = Some("Unexpected host response.".into());
                        }
                        return;
                    };
                    let same_server = self
                        .settings
                        .hosts
                        .as_ref()
                        .is_some_and(|current| {
                            current.identity.host_id == overview.identity.host_id
                        });
                    let same_peer = overview.peers.iter().any(|peer| {
                        peer.host_id == host_id && PeerIdentity::of(peer) == identity
                    });
                    if !same_server || !same_peer {
                        if let Some(ui) = self.settings.peer_edit.peers.get_mut(&host_id) {
                            ui.error = Some("Unexpected host response.".into());
                        }
                        return;
                    }
                    if let Some(ui) = self.settings.peer_edit.peers.get_mut(&host_id) {
                        ui.error = None;
                    }
                    self.apply_overview_from_hosts(overview);
                }
                WriteOp::Link { .. } | WriteOp::Unlink => {
                    let parsed = result
                        .and_then(|value| serde_json::from_value::<Vec<ProjectLink>>(value).ok());
                    let Some(links) = parsed.filter(|links| {
                        links.iter().all(|link| link.host_id == host_id)
                    }) else {
                        let message = "Unexpected host response.".to_owned();
                        if let Some(ui) = self.settings.peer_edit.peers.get_mut(&host_id) {
                            ui.error = Some(message);
                        }
                        return;
                    };
                    let applied = self
                        .settings
                        .hosts
                        .as_mut()
                        .and_then(|overview| {
                            overview.peers.iter_mut().find(|peer| {
                                peer.host_id == host_id && PeerIdentity::of(peer) == identity
                            })
                        })
                        .map(|peer| peer.projects = links)
                        .is_some();
                    if !applied {
                        return;
                    }
                    if let Some(ui) = self.settings.peer_edit.peers.get_mut(&host_id) {
                        ui.error = None;
                        ui.link_error = None;
                        ui.link_form = None;
                    }
                    self.host_edit_sync_overview();
                }
            }
            return;
        }

        let Some(pending) = self
            .settings
            .peer_edit
            .peers
            .get_mut(&host_id)
            .and_then(|ui| ui.pending_projects.take())
        else {
            return;
        };
        if pending.identity != identity || pending.snapshot != snapshot {
            // The connectivity or links changed while the read was in flight; its list is
            // for a snapshot that no longer exists. Read the current one; a form the owner
            // asked for opens with it.
            self.host_edit_sync_overview();
            return;
        }
        let want_form = self
            .settings
            .peer_edit
            .peers
            .get(&host_id)
            .is_some_and(|ui| ui.projects_want_form);
        if !ok {
            let message = error.unwrap_or_else(|| "Could not load projects.".into());
            if let Some(ui) = self.settings.peer_edit.peers.get_mut(&host_id) {
                ui.projects_want_form = false;
                if want_form {
                    ui.error = Some(message);
                }
            }
            return;
        }
        let parsed = result
            .and_then(|value| serde_json::from_value::<HostProjects>(value).ok())
            .filter(|projects| {
                projects.host_id == host_id
                    && projects
                        .links
                        .iter()
                        .all(|link| link.host_id == host_id)
            });
        let Some(projects) = parsed else {
            if let Some(ui) = self.settings.peer_edit.peers.get_mut(&host_id) {
                ui.projects_want_form = false;
                if want_form {
                    ui.error = Some("Unexpected host response.".into());
                }
            }
            return;
        };
        let open_form = {
            let ui = self
                .settings
                .peer_edit
                .peers
                .get_mut(&host_id)
                .expect("peer state");
            ui.projects = Some(projects.clone());
            ui.projects_want_form = false;
            ui.prune_link_form(&peer);
            if want_form && peer.link.state == PeerLinkState::Connected {
                let suggestion = first_suggestion(&peer, &projects);
                ui.link_form = Some(LinkForm {
                    local: suggestion.as_ref().map(|(local, _)| local.clone()),
                    remote: suggestion.as_ref().map(|(_, remote)| remote.clone()),
                    from_suggestion: suggestion.is_some(),
                    local_combo: ComboboxState::default(),
                    remote_combo: ComboboxState::default(),
                });
                ui.link_error = None;
                true
            } else {
                false
            }
        };
        if want_form && !open_form {
            if let Some(ui) = self.settings.peer_edit.peers.get_mut(&host_id) {
                ui.error = Some(format!("Connect to {} to link projects.", peer.name));
            }
        }
    }

    // ── Controls ───────────────────────────────────────────────────────────

    pub fn host_edit_toggle_peer(&mut self, host_id: &str) {
        let Some(peer) = self.host_edit_peer(host_id) else {
            return;
        };
        let ui = self.settings.peer_edit.peer_mut_for(&peer);
        ui.expanded = !ui.expanded;
        if !ui.expanded {
            if !ui.busy() {
                ui.link_form = None;
                ui.link_error = None;
            }
            ui.projects_want_form = false;
        }
    }

    pub fn host_edit_toggle_show_agents(&mut self, host_id: &str) {
        let Some(peer) = self.host_edit_peer(host_id) else {
            return;
        };
        let seq = self.settings.peer_edit.next_seq();
        if !self.host_edit_live() {
            self.settings.peer_edit.peer_mut_for(&peer).error =
                Some("Patterm isn't connected. Try again when it reconnects.".into());
            return;
        }
        let show = !peer.show_agents;
        let identity = PeerIdentity::of(&peer);
        {
            let ui = self.settings.peer_edit.peer_mut_for(&peer);
            if ui.busy() {
                return;
            }
            ui.error = None;
            ui.pending_write = Some(PendingWrite {
                seq,
                op: WriteOp::ShowAgents,
                identity,
            });
        }
        self.host_edit_send(show_agents_command(seq, host_id, show));
    }

    pub fn host_edit_start_linking(&mut self, host_id: &str) {
        let Some(peer) = self.host_edit_peer(host_id) else {
            return;
        };
        let seq = self.settings.peer_edit.next_seq();
        if !self.host_edit_live() {
            let ui = self.settings.peer_edit.peer_mut_for(&peer);
            ui.expanded = true;
            ui.error = Some("Patterm isn't connected. Try again when it reconnects.".into());
            return;
        }
        let identity = PeerIdentity::of(&peer);
        let snapshot = PeerSnapshotKey::of(&peer);
        let command = {
            let ui = self.settings.peer_edit.peer_mut_for(&peer);
            if ui.busy() {
                return;
            }
            if peer.link.state != PeerLinkState::Connected {
                ui.expanded = true;
                ui.error = Some(format!("Connect to {} to link projects.", peer.name));
                return;
            }
            ui.expanded = true;
            if ui.link_form.is_some() {
                return;
            }
            if ui.loading_link_form() {
                return;
            }
            ui.error = None;
            ui.link_error = None;
            if ui.pending_projects.is_some() {
                // An automatic suggestion read is already in flight; use its answer.
                ui.projects_want_form = true;
                return;
            }
            if let Some(projects) = ui
                .projects
                .as_ref()
                .filter(|projects| projects.host_id == peer.host_id)
                .cloned()
            {
                let suggestion = first_suggestion(&peer, &projects);
                ui.link_form = Some(LinkForm {
                    local: suggestion.as_ref().map(|(local, _)| local.clone()),
                    remote: suggestion.as_ref().map(|(_, remote)| remote.clone()),
                    from_suggestion: suggestion.is_some(),
                    local_combo: ComboboxState::default(),
                    remote_combo: ComboboxState::default(),
                });
                ui.projects_want_form = false;
                return;
            }
            ui.projects_want_form = true;
            ui.pending_projects = Some(PendingProjects {
                seq,
                identity,
                snapshot: snapshot.clone(),
            });
            ui.projects_attempted_for = Some(snapshot);
            projects_command(seq, host_id)
        };
        self.host_edit_send(command);
    }

    pub fn host_edit_cancel_linking(&mut self, host_id: &str) {
        let Some(peer) = self.host_edit_peer(host_id) else {
            return;
        };
        let ui = self.settings.peer_edit.peer_mut_for(&peer);
        if ui.busy() {
            return;
        }
        ui.link_form = None;
        ui.link_error = None;
        ui.projects_want_form = false;
    }

    pub fn host_edit_pick_local(&mut self, host_id: &str, value: &str) {
        let Some(peer) = self.host_edit_peer(host_id) else {
            return;
        };
        let ui = self.settings.peer_edit.peer_mut_for(&peer);
        if ui.busy() {
            return;
        }
        let Some(projects) = ui.projects.as_ref().filter(|p| p.host_id == peer.host_id) else {
            return;
        };
        if !link_local_options(&peer, projects)
            .iter()
            .any(|project| project.id == value)
        {
            return;
        }
        if let Some(form) = ui.link_form.as_mut() {
            form.local = Some(value.to_owned());
        }
    }

    pub fn host_edit_pick_remote(&mut self, host_id: &str, value: &str) {
        let Some(peer) = self.host_edit_peer(host_id) else {
            return;
        };
        let ui = self.settings.peer_edit.peer_mut_for(&peer);
        if ui.busy() {
            return;
        }
        let Some(projects) = ui.projects.as_ref().filter(|p| p.host_id == peer.host_id) else {
            return;
        };
        if !link_remote_options(&peer, projects)
            .iter()
            .any(|project| project.id == value)
        {
            return;
        }
        if let Some(form) = ui.link_form.as_mut() {
            form.remote = Some(value.to_owned());
        }
    }

    fn link_pair_is_available(peer: &PeerHost, projects: &HostProjects, local: &str, remote: &str) -> bool {
        link_local_options(peer, projects)
            .iter()
            .any(|project| project.id == local)
            && link_remote_options(peer, projects)
                .iter()
                .any(|project| project.id == remote)
    }

    pub fn host_edit_submit_link(&mut self, host_id: &str) {
        let Some(peer) = self.host_edit_peer(host_id) else {
            return;
        };
        let seq = self.settings.peer_edit.next_seq();
        if !self.host_edit_live() {
            self.settings.peer_edit.peer_mut_for(&peer).link_error =
                Some("Patterm isn't connected. Try again when it reconnects.".into());
            return;
        }
        let identity = PeerIdentity::of(&peer);
        let command = {
            let ui = self.settings.peer_edit.peer_mut_for(&peer);
            if ui.busy() {
                return;
            }
            if peer.link.state != PeerLinkState::Connected {
                ui.link_error = Some(format!("Connect to {} to link projects.", peer.name));
                return;
            }
            let Some(projects) = ui
                .projects
                .as_ref()
                .filter(|projects| projects.host_id == peer.host_id)
                .cloned()
            else {
                ui.link_error = Some("Project lists are not loaded.".into());
                return;
            };
            let Some(form) = ui.link_form.as_ref() else {
                return;
            };
            let (Some(local), Some(remote)) = (form.local.clone(), form.remote.clone()) else {
                ui.link_error = Some("Choose a project on each host.".into());
                return;
            };
            if !Self::link_pair_is_available(&peer, &projects, &local, &remote) {
                ui.link_error = Some("Choose a project on each host that isn't linked yet.".into());
                return;
            }
            ui.link_error = None;
            ui.pending_write = Some(PendingWrite {
                seq,
                op: WriteOp::Link { from_form: true },
                identity,
            });
            link_command(seq, host_id, &local, &remote)
        };
        self.host_edit_send(command);
    }

    pub fn host_edit_link_suggestion(
        &mut self,
        host_id: &str,
        project_id: &str,
        remote_project_id: &str,
    ) {
        let Some(peer) = self.host_edit_peer(host_id) else {
            return;
        };
        let seq = self.settings.peer_edit.next_seq();
        if !self.host_edit_live() {
            self.settings.peer_edit.peer_mut_for(&peer).error =
                Some("Patterm isn't connected. Try again when it reconnects.".into());
            return;
        }
        let identity = PeerIdentity::of(&peer);
        let command = {
            let ui = self.settings.peer_edit.peer_mut_for(&peer);
            if ui.busy() {
                return;
            }
            if peer.link.state != PeerLinkState::Connected {
                ui.error = Some(format!("Connect to {} to link projects.", peer.name));
                return;
            }
            let Some(projects) = ui
                .projects
                .as_ref()
                .filter(|projects| projects.host_id == peer.host_id)
                .cloned()
            else {
                ui.error = Some("Project lists are not loaded.".into());
                return;
            };
            if !Self::link_pair_is_available(&peer, &projects, project_id, remote_project_id) {
                return;
            }
            ui.error = None;
            ui.link_error = None;
            ui.pending_write = Some(PendingWrite {
                seq,
                op: WriteOp::Link { from_form: false },
                identity,
            });
            link_command(seq, host_id, project_id, remote_project_id)
        };
        self.host_edit_send(command);
    }

    pub fn host_edit_ask_unlink(&mut self, host_id: &str, project_id: &str) {
        let Some(peer) = self.host_edit_peer(host_id) else {
            return;
        };
        if self
            .settings
            .peer_edit
            .peer(host_id)
            .is_some_and(PeerUi::busy)
        {
            return;
        }
        let Some(link) = peer
            .projects
            .iter()
            .find(|link| link.project_id == project_id)
        else {
            return;
        };
        self.settings.peer_edit.confirm_unlink = Some(UnlinkConfirm {
            host_id: peer.host_id,
            project_id: link.project_id.clone(),
            remote_project_id: link.remote_project_id.clone(),
            project_name: link.project_name.clone(),
            remote_project_name: link.remote_project_name.clone(),
            peer_name: peer.name,
        });
    }

    pub fn host_edit_cancel_unlink(&mut self) {
        self.settings.peer_edit.confirm_unlink = None;
    }

    pub fn host_edit_confirm_unlink(&mut self) {
        let Some(confirm) = self.settings.peer_edit.confirm_unlink.take() else {
            return;
        };
        let Some(peer) = self.host_edit_peer(&confirm.host_id) else {
            return;
        };
        let Some(link) = peer.projects.iter().find(|link| {
            link.project_id == confirm.project_id
                && link.remote_project_id == confirm.remote_project_id
        }) else {
            return;
        };
        let seq = self.settings.peer_edit.next_seq();
        if !self.host_edit_live() {
            self.settings.peer_edit.peer_mut_for(&peer).error =
                Some("Patterm isn't connected. Try again when it reconnects.".into());
            return;
        }
        let identity = PeerIdentity::of(&peer);
        let project_id = link.project_id.clone();
        {
            let ui = self.settings.peer_edit.peer_mut_for(&peer);
            if ui.busy() {
                return;
            }
            ui.error = None;
            ui.pending_write = Some(PendingWrite {
                seq,
                op: WriteOp::Unlink,
                identity,
            });
        }
        self.host_edit_send(unlink_command(seq, &confirm.host_id, &project_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::settings::SettingsSection;
    use crate::state::Tab;
    use serde_json::json;

    #[test]
    fn request_builders_use_existing_routes_dtos_and_encoded_ids() {
        match show_agents_command(7, "host_mac", false) {
            NetCommand::HttpPut { id, path, body } => {
                assert_eq!(id, "settings:host_edit:7");
                assert_eq!(path, "/api/hosts/peers/host_mac/show-agents");
                assert_eq!(body, Some(json!({ "show_agents": false })));
            }
            other => panic!("expected PUT, got {other:?}"),
        }
        match projects_command(8, "host_mac") {
            NetCommand::HttpGet { id, path } => {
                assert_eq!(id, "settings:host_edit:8");
                assert_eq!(path, "/api/hosts/peers/host_mac/projects");
            }
            other => panic!("expected GET, got {other:?}"),
        }
        match link_command(9, "host_mac", "proj a", "remote/b") {
            NetCommand::HttpPost { id, path, body } => {
                assert_eq!(id, "settings:host_edit:9");
                assert_eq!(path, "/api/hosts/peers/host_mac/links");
                assert_eq!(
                    body,
                    Some(json!({ "project_id": "proj a", "remote_project_id": "remote/b" }))
                );
            }
            other => panic!("expected POST, got {other:?}"),
        }
        match unlink_command(10, "host_mac", "proj a/b") {
            NetCommand::HttpDelete { id, path } => {
                assert_eq!(id, "settings:host_edit:10");
                assert_eq!(path, "/api/hosts/peers/host_mac/links/proj%20a%2Fb");
            }
            other => panic!("expected DELETE, got {other:?}"),
        }
        match projects_command(11, "host/../escape") {
            NetCommand::HttpGet { path, .. } => {
                assert_eq!(path, "/api/hosts/peers/host%2F..%2Fescape/projects");
            }
            other => panic!("expected GET, got {other:?}"),
        }
    }

    #[test]
    fn suggestions_only_load_on_settings_hosts_and_failures_are_not_retried() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.tab = Tab::Usage;
        let overview = s.settings.hosts.clone().unwrap();
        s.settings_on_net_reply(
            "settings:hosts",
            true,
            Some(serde_json::to_value(overview).unwrap()),
            None,
        );
        assert!(
            !s.settings
                .peer_edit
                .peer("host_mac")
                .is_some_and(|ui| ui.pending_projects.is_some()),
            "Usage reading /api/hosts must not fetch every peer's projects"
        );

        s.open_settings(SettingsSection::Hosts);
        let seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .and_then(|ui| ui.pending_projects.as_ref().map(|p| p.seq))
            .expect("connected peer read on Hosts");
        assert!(
            !s.settings
                .peer_edit
                .peer("host_laptop")
                .is_some_and(|ui| ui.pending_projects.is_some()),
            "offline peers are not read"
        );
        s.settings_on_net_reply(
            &format!("settings:host_edit:{seq}"),
            false,
            None,
            Some("remote offline".into()),
        );
        let ui = s.settings.peer_edit.peer("host_mac").unwrap();
        assert!(ui.projects.is_none() && ui.pending_projects.is_none());
        assert!(ui.error.is_none(), "background suggestion errors stay quiet");

        s.host_edit_sync_overview();
        assert!(
            !s.settings
                .peer_edit
                .peer("host_mac")
                .is_some_and(|ui| ui.pending_projects.is_some()),
            "the same snapshot is not retried"
        );

        s.host_edit_start_linking("host_mac");
        let seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_projects
            .as_ref()
            .unwrap()
            .seq;
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            false,
            None,
            Some("remote offline".into()),
        );
        assert_eq!(
            s.settings.peer_edit.peer("host_mac").unwrap().error.as_deref(),
            Some("remote offline")
        );

        // A project reply for another host is refused and shows an error.
        s.host_edit_start_linking("host_mac");
        let seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_projects
            .as_ref()
            .unwrap()
            .seq;
        let wrong = HostProjects {
            host_id: "host_other".into(),
            local: Vec::new(),
            remote: Vec::new(),
            links: Vec::new(),
            suggestions: Vec::new(),
        };
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(wrong).unwrap()),
            None,
        );
        let ui = s.settings.peer_edit.peer("host_mac").unwrap();
        assert!(ui.projects.is_none() && ui.error.as_deref() == Some("Unexpected host response."));
    }

    #[test]
    fn a_returning_or_relinked_peer_keeps_suggestions_and_the_link_form() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.open_settings(SettingsSection::Hosts);
        let project = |id: &str| LinkableProject { id: id.into(), name: id.into(), path: String::new(), git_remote: None };
        let projects = serde_json::to_value(HostProjects {
            host_id: "host_mac".into(),
            local: vec![project("proj_a"), project("proj_b")],
            remote: vec![project("remote_a"), project("remote_b")],
            links: Vec::new(),
            suggestions: Vec::new(),
        })
        .unwrap();
        let seq = |s: &AppState| s.settings.peer_edit.peers["host_mac"].pending_projects.as_ref().map(|p| p.seq);
        let connected = s.settings.hosts.clone().unwrap();
        let mut offline = connected.clone();
        offline.peers[0].link.state = PeerLinkState::Offline;

        // The peer drops and returns with the same links: its projects are read again.
        s.host_edit_sync_overview();
        let first = seq(&s).expect("a read for the connected peer");
        s.host_edit_on_reply(&format!("host_edit:{first}"), true, Some(projects.clone()), None);
        s.settings.hosts = Some(offline.clone());
        s.host_edit_sync_overview();
        assert!(seq(&s).is_none());
        s.settings.hosts = Some(connected.clone());
        s.host_edit_sync_overview();
        let second = seq(&s).expect("a read after the peer returns");

        // Links change while the owner waits for the form: it opens from the current read.
        s.host_edit_start_linking("host_mac");
        let mut link = connected.peers[0].projects[0].clone();
        (link.project_id, link.remote_project_id) = ("proj_a".into(), "remote_a".into());
        s.settings.hosts.as_mut().unwrap().peers[0].projects.push(link.clone());
        s.host_edit_sync_overview();
        s.host_edit_on_reply(&format!("host_edit:{second}"), true, Some(projects.clone()), None);
        let third = seq(&s).expect("the old answer asks for the current one");
        assert!(third != second && s.settings.peer_edit.peers["host_mac"].loading_link_form());
        s.host_edit_on_reply(&format!("host_edit:{third}"), true, Some(projects.clone()), None);
        assert!(s.settings.peer_edit.peers["host_mac"].link_form.is_some());

        // Another link takes one choice: the other stays picked in the same open form.
        s.settings.hosts = Some(connected.clone());
        s.host_edit_sync_overview();
        s.host_edit_pick_local("host_mac", "proj_a");
        s.host_edit_pick_remote("host_mac", "remote_b");
        s.settings.hosts.as_mut().unwrap().peers[0].projects.push(link);
        s.host_edit_sync_overview();
        let form = s.settings.peer_edit.peers["host_mac"].link_form.as_ref().expect("the form stays open");
        assert_eq!((form.local.as_deref(), form.remote.as_deref()), (None, Some("remote_b")));

        // Losing the peer, or its pairing, says why the form went away.
        s.settings.hosts = Some(offline);
        s.host_edit_sync_overview();
        let ui = &s.settings.peer_edit.peers["host_mac"];
        assert!(ui.link_form.is_none());
        assert_eq!(ui.error.as_deref(), Some("mac-studio disconnected. Try linking again once it returns."));
        s.settings.hosts = Some(connected.clone());
        s.host_edit_sync_overview();
        assert!(s.settings.peer_edit.peers["host_mac"].error.is_none(), "the peer is back");
        // Any other error outlasts a reconnect.
        s.settings.peer_edit.peers.get_mut("host_mac").unwrap().error = Some("Other host refused".into());
        s.settings.hosts.as_mut().unwrap().peers[0].link.state = PeerLinkState::Offline;
        s.host_edit_sync_overview();
        s.settings.hosts = Some(connected);
        s.host_edit_sync_overview();
        assert_eq!(s.settings.peer_edit.peers["host_mac"].error.as_deref(), Some("Other host refused"));
        s.host_edit_start_linking("host_mac");
        s.settings.hosts.as_mut().unwrap().peers[0].created_at = "2026-12-15T00:00:00Z".into();
        s.host_edit_sync_overview();
        let ui = &s.settings.peer_edit.peers["host_mac"];
        assert!(ui.error.as_deref().is_some_and(|e| e.contains("pairing with mac-studio changed")));
        assert!(!ui.linking());
    }

    #[test]
    fn show_agents_is_busy_guarded_and_ignores_stale_identity_replies() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.host_edit_toggle_show_agents("host_mac");
        let seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_write
            .as_ref()
            .unwrap()
            .seq;
        let ui = s.settings.peer_edit.peer("host_mac").unwrap();
        assert!(ui.busy());
        assert!(matches!(
            ui.pending_write.as_ref().unwrap().op,
            WriteOp::ShowAgents
        ));
        s.host_edit_toggle_show_agents("host_mac");
        assert_eq!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .pending_write
                .as_ref()
                .unwrap()
                .seq,
            seq
        );
        assert!(s.settings.hosts.as_ref().unwrap().peers[0].show_agents);

        // A renamed peer is still the same host: the reply applies by host_id.
        let mut next = s.settings.hosts.clone().unwrap();
        let renamed = next
            .peers
            .iter_mut()
            .find(|peer| peer.host_id == "host_mac")
            .unwrap();
        renamed.name = "studio".into();
        renamed.show_agents = false;
        s.settings_on_net_reply(
            &format!("settings:host_edit:{seq}"),
            true,
            Some(serde_json::to_value(next).unwrap()),
            None,
        );
        let renamed = s
            .settings
            .hosts
            .as_ref()
            .unwrap()
            .peers
            .iter()
            .find(|peer| peer.host_id == "host_mac")
            .unwrap();
        assert_eq!(renamed.name, "studio");
        assert!(!renamed.show_agents);
        assert!(!s.settings.peer_edit.peer("host_mac").unwrap().busy());

        // A stale success after Unpair is ignored.
        s.host_edit_toggle_show_agents("host_mac");
        let stale = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_write
            .as_ref()
            .unwrap()
            .seq;
        s.settings_ask(crate::state::settings::SettingsConfirm::Unpair {
            host_id: "host_mac".into(),
            name: "studio".into(),
        });
        s.settings_run_confirm();
        assert!(s.settings.peer_edit.peer("host_mac").is_none());
        let mut old = s.settings.hosts.clone().unwrap();
        old.peers.push(PeerHost {
            host_id: "host_mac".into(),
            name: "studio".into(),
            direction: PeerDirection::Outbound,
            url: Some("https://mac-studio.tailnet.example".into()),
            grant_id: None,
            show_agents: false,
            created_at: "2026-11-20T10:00:00Z".into(),
            last_connected_at: Some("2026-12-10T09:00:00Z".into()),
            last_error: None,
            link: patterm_protocol::hosts::PeerLinkStatus {
                state: PeerLinkState::Connected,
                error: None,
                since: "2026-12-10T09:00:00Z".into(),
            },
            projects: Vec::new(),
        });
        s.host_edit_on_reply(
            &format!("host_edit:{stale}"),
            true,
            Some(serde_json::to_value(old).unwrap()),
            None,
        );
        assert!(s.settings.peer_edit.peer("host_mac").is_none());
        assert!(
            !s.settings
                .hosts
                .as_ref()
                .unwrap()
                .peers
                .iter()
                .any(|peer| peer.host_id == "host_mac")
        );

        // A success whose overview drops the host is refused and leaves the row alone.
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.host_edit_toggle_show_agents("host_mac");
        let seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_write
            .as_ref()
            .unwrap()
            .seq;
        let mut missing = s.settings.hosts.clone().unwrap();
        missing.peers.retain(|peer| peer.host_id != "host_mac");
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(missing).unwrap()),
            None,
        );
        assert!(
            s.settings
                .hosts
                .as_ref()
                .unwrap()
                .peers
                .iter()
                .any(|peer| peer.host_id == "host_mac")
        );
        assert_eq!(
            s.settings.peer_edit.peer("host_mac").unwrap().error.as_deref(),
            Some("Unexpected host response.")
        );

        // Same name under a new permanent id removes the old state and ignores its reply.
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.host_edit_toggle_show_agents("host_mac");
        let seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_write
            .as_ref()
            .unwrap()
            .seq;
        let mut replaced = s.settings.hosts.clone().unwrap();
        for peer in &mut replaced.peers {
            if peer.host_id == "host_mac" {
                peer.host_id = "host_new".into();
                peer.show_agents = true;
            }
        }
        s.settings.hosts = Some(replaced);
        s.host_edit_sync_overview();
        assert!(s.settings.peer_edit.peer("host_mac").is_none());
        let mut stale = s.settings.hosts.clone().unwrap();
        for peer in &mut stale.peers {
            if peer.host_id == "host_new" {
                peer.show_agents = false;
            }
        }
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(stale).unwrap()),
            None,
        );
        assert!(
            s.settings
                .hosts
                .as_ref()
                .unwrap()
                .peers
                .iter()
                .find(|peer| peer.host_id == "host_new")
                .unwrap()
                .show_agents
        );
    }

    #[test]
    fn manual_and_suggested_links_refresh_suggestions_and_guard_busy_requests() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.open_settings(SettingsSection::Hosts);
        let seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_projects
            .as_ref()
            .unwrap()
            .seq;
        let projects = HostProjects {
            host_id: "host_mac".into(),
            local: vec![
                LinkableProject {
                    id: "proj_0".into(),
                    name: "project-0".into(),
                    path: "/src/project-0".into(),
                    git_remote: Some("git@github.com:example/project-0.git".into()),
                },
                LinkableProject {
                    id: "proj_alpha".into(),
                    name: "alpha".into(),
                    path: "/src/alpha".into(),
                    git_remote: Some("git@github.com:example/alpha.git".into()),
                },
                LinkableProject {
                    id: "proj_b".into(),
                    name: "beta".into(),
                    path: "/src/beta".into(),
                    git_remote: None,
                },
            ],
            remote: vec![
                LinkableProject {
                    id: "remote_0".into(),
                    name: "project-0".into(),
                    path: "/remote/project-0".into(),
                    git_remote: Some("git@github.com:example/project-0.git".into()),
                },
                LinkableProject {
                    id: "remote_alpha".into(),
                    name: "alpha".into(),
                    path: "/remote/alpha".into(),
                    git_remote: Some("git@github.com:example/alpha.git".into()),
                },
                LinkableProject {
                    id: "remote_b".into(),
                    name: "beta".into(),
                    path: "/remote/beta".into(),
                    git_remote: None,
                },
            ],
            links: Vec::new(),
            suggestions: vec![
                LinkSuggestion {
                    project_id: "proj_0".into(),
                    remote_project_id: "remote_0".into(),
                },
                LinkSuggestion {
                    project_id: "proj_alpha".into(),
                    remote_project_id: "remote_alpha".into(),
                },
            ],
        };
        s.settings_on_net_reply(
            &format!("settings:host_edit:{seq}"),
            true,
            Some(serde_json::to_value(projects.clone()).unwrap()),
            None,
        );
        let peer = &s.settings.hosts.as_ref().unwrap().peers[0];
        assert_eq!(
            s.settings.peer_edit.peer("host_mac").unwrap().suggestions(peer).len(),
            1,
            "the already linked suggestion is filtered out"
        );

        s.host_edit_start_linking("host_mac");
        let form = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .link_form
            .clone()
            .unwrap();
        assert_eq!(form.local.as_deref(), Some("proj_alpha"));
        assert_eq!(form.remote.as_deref(), Some("remote_alpha"));
        assert!(form.from_suggestion);

        s.host_edit_pick_local("host_mac", "proj_0");
        assert_eq!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .link_form
                .as_ref()
                .unwrap()
                .local
                .as_deref(),
            Some("proj_alpha")
        );
        s.host_edit_pick_local("host_mac", "proj_b");
        s.host_edit_pick_remote("host_mac", "remote_b");

        s.host_edit_submit_link("host_mac");
        let seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_write
            .as_ref()
            .unwrap()
            .seq;
        assert!(matches!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .pending_write
                .as_ref()
                .unwrap()
                .op,
            WriteOp::Link { from_form: true }
        ));
        s.host_edit_submit_link("host_mac");
        s.host_edit_link_suggestion("host_mac", "proj_alpha", "remote_alpha");
        s.host_edit_toggle_show_agents("host_mac");
        assert_eq!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .pending_write
                .as_ref()
                .unwrap()
                .seq,
            seq
        );

        // A reply naming another host is rejected and keeps the form.
        let wrong = vec![ProjectLink {
            host_id: "host_other".into(),
            project_id: "proj_b".into(),
            project_name: "beta".into(),
            remote_project_id: "remote_b".into(),
            remote_project_name: "beta".into(),
            created_at: "2026-11-20T10:00:00Z".into(),
        }];
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(wrong).unwrap()),
            None,
        );
        assert!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .link_form
                .is_some()
        );
        assert_eq!(s.settings.hosts.as_ref().unwrap().peers[0].projects.len(), 2);

        // A real failure shows inline and keeps the form for another explicit try.
        s.host_edit_submit_link("host_mac");
        let seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_write
            .as_ref()
            .unwrap()
            .seq;
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            false,
            None,
            Some("The link closed; try again.".into()),
        );
        let ui = s.settings.peer_edit.peer("host_mac").unwrap();
        assert_eq!(ui.link_error.as_deref(), Some("The link closed; try again."));
        assert!(ui.link_form.is_some() && !ui.busy());

        // Success replaces the links, closes the form and refreshes suggestions once.
        s.host_edit_submit_link("host_mac");
        let seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_write
            .as_ref()
            .unwrap()
            .seq;
        let links = vec![
            ProjectLink {
                host_id: "host_mac".into(),
                project_id: "proj_0".into(),
                project_name: "project-0".into(),
                remote_project_id: "remote_0".into(),
                remote_project_name: "project-0".into(),
                created_at: "2026-11-20T10:00:00Z".into(),
            },
            ProjectLink {
                host_id: "host_mac".into(),
                project_id: "proj_b".into(),
                project_name: "beta".into(),
                remote_project_id: "remote_b".into(),
                remote_project_name: "beta".into(),
                created_at: "2026-11-20T10:00:00Z".into(),
            },
        ];
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(links).unwrap()),
            None,
        );
        assert_eq!(
            s.settings
                .hosts
                .as_ref()
                .unwrap()
                .peers
                .iter()
                .find(|peer| peer.host_id == "host_mac")
                .unwrap()
                .projects
                .len(),
            2
        );
        assert!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .link_form
                .is_none()
        );
        let refresh = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_projects
            .as_ref()
            .unwrap()
            .seq;
        s.host_edit_on_reply(
            &format!("host_edit:{refresh}"),
            true,
            Some(serde_json::to_value(projects).unwrap()),
            None,
        );
        let peer = &s.settings.hosts.as_ref().unwrap().peers[0];
        let rows = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .suggestions(peer);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].local.id, "proj_alpha");

        // Quick-link failure reports on the row; offline linking is refused.
        s.host_edit_link_suggestion("host_mac", "proj_alpha", "remote_alpha");
        let seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_write
            .as_ref()
            .unwrap()
            .seq;
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            false,
            None,
            Some("Other host refused".into()),
        );
        assert_eq!(
            s.settings.peer_edit.peer("host_mac").unwrap().error.as_deref(),
            Some("Other host refused")
        );
        let mut offline = s.settings.hosts.clone().unwrap();
        offline.peers[0].link.state = PeerLinkState::Offline;
        s.settings.hosts = Some(offline);
        s.host_edit_sync_overview();
        assert!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .link_form
                .is_none()
        );
        s.host_edit_link_suggestion("host_mac", "proj_alpha", "remote_alpha");
        assert!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .pending_write
                .is_none()
        );
        assert!(s.settings.peer_edit.peer("host_mac").unwrap().error.is_some());
    }

    #[test]
    fn unlink_confirms_offline_and_unpair_forgets_pending_edits() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.host_edit_ask_unlink("host_mac", "proj_0");
        let confirm = s.settings.peer_edit.confirm_unlink.clone().unwrap();
        assert_eq!(confirm.project_name, "project-0");
        assert_eq!(confirm.remote_project_name, "project-0");
        assert_eq!(confirm.peer_name, "mac-studio");
        assert!(s.settings.peer_edit.confirm_unlink.is_some());
        s.host_edit_cancel_unlink();
        assert!(s.settings.peer_edit.confirm_unlink.is_none());

        s.host_edit_ask_unlink("host_mac", "proj_0");
        s.host_edit_confirm_unlink();
        assert!(s.settings.peer_edit.confirm_unlink.is_none());
        let seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_write
            .as_ref()
            .unwrap()
            .seq;
        assert!(matches!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .pending_write
                .as_ref()
                .unwrap()
                .op,
            WriteOp::Unlink
        ));
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            false,
            None,
            Some("Unpairing failed".into()),
        );
        assert_eq!(s.settings.hosts.as_ref().unwrap().peers[0].projects.len(), 2);
        assert_eq!(
            s.settings.peer_edit.peer("host_mac").unwrap().error.as_deref(),
            Some("Unpairing failed")
        );

        // Offline peers can still unlink locally; no suggestion read starts.
        let mut offline = s.settings.hosts.clone().unwrap();
        offline.peers[0].link.state = PeerLinkState::Offline;
        s.settings.hosts = Some(offline);
        s.host_edit_sync_overview();
        s.host_edit_ask_unlink("host_mac", "proj_0");
        s.host_edit_confirm_unlink();
        let seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_write
            .as_ref()
            .unwrap()
            .seq;
        let remaining = vec![ProjectLink {
            host_id: "host_mac".into(),
            project_id: "proj_1".into(),
            project_name: "project-1".into(),
            remote_project_id: "remote_1".into(),
            remote_project_name: "project-1".into(),
            created_at: "2026-11-20T10:00:00Z".into(),
        }];
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(remaining).unwrap()),
            None,
        );
        assert_eq!(s.settings.hosts.as_ref().unwrap().peers[0].projects.len(), 1);
        assert!(
            !s.settings
                .peer_edit
                .peer("host_mac")
                .is_some_and(|ui| ui.pending_projects.is_some())
        );

        // Existing Unpair confirmation removes the peer and forgets its pending edits.
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.open_settings(SettingsSection::Hosts);
        let projects_seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_projects
            .as_ref()
            .unwrap()
            .seq;
        s.host_edit_ask_unlink("host_mac", "proj_0");
        s.settings_ask(crate::state::settings::SettingsConfirm::Unpair {
            host_id: "host_mac".into(),
            name: "mac-studio".into(),
        });
        s.settings_run_confirm();
        assert!(
            !s.settings
                .hosts
                .as_ref()
                .unwrap()
                .peers
                .iter()
                .any(|peer| peer.host_id == "host_mac")
        );
        assert!(s.settings.peer_edit.peer("host_mac").is_none());
        assert!(s.settings.peer_edit.confirm_unlink.is_none());
        let empty = HostProjects {
            host_id: "host_mac".into(),
            local: Vec::new(),
            remote: Vec::new(),
            links: Vec::new(),
            suggestions: Vec::new(),
        };
        s.host_edit_on_reply(
            &format!("host_edit:{projects_seq}"),
            true,
            Some(serde_json::to_value(empty).unwrap()),
            None,
        );
        assert!(s.settings.peer_edit.peer("host_mac").is_none());
    }

    #[test]
    fn disconnect_clears_busy_edits_and_late_replies_cannot_update_them() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.open_settings(SettingsSection::Hosts);
        let projects_seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_projects
            .as_ref()
            .unwrap()
            .seq;
        s.host_edit_toggle_show_agents("host_mac");
        let show_seq = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .pending_write
            .as_ref()
            .unwrap()
            .seq;

        s.conn = ConnState::Disconnected;
        s.host_edit_on_disconnect();
        let ui = s.settings.peer_edit.peer("host_mac").unwrap();
        assert!(!ui.busy() && ui.pending_projects.is_none() && ui.link_form.is_none());
        assert!(s.settings.peer_edit.confirm_unlink.is_none());

        let mut stale_overview = s.settings.hosts.clone().unwrap();
        stale_overview.peers[0].show_agents = false;
        s.settings_on_net_reply(
            &format!("settings:host_edit:{show_seq}"),
            true,
            Some(serde_json::to_value(stale_overview).unwrap()),
            None,
        );
        assert!(s.settings.hosts.as_ref().unwrap().peers[0].show_agents);

        // Even back in Live, the old sequences are no longer pending.
        s.conn = ConnState::Live;
        let projects = HostProjects {
            host_id: "host_mac".into(),
            local: Vec::new(),
            remote: Vec::new(),
            links: Vec::new(),
            suggestions: Vec::new(),
        };
        s.settings_on_net_reply(
            &format!("settings:host_edit:{projects_seq}"),
            true,
            Some(serde_json::to_value(projects).unwrap()),
            None,
        );
        assert!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .projects
                .is_none()
        );
        s.settings_on_net_reply(
            &format!("settings:host_edit:{show_seq}"),
            true,
            Some(serde_json::to_value(s.settings.hosts.clone().unwrap()).unwrap()),
            None,
        );
        assert!(s.settings.hosts.as_ref().unwrap().peers[0].show_agents);

        // An offline app records the error locally and sends nothing.
        s.conn = ConnState::Disconnected;
        s.host_edit_toggle_show_agents("host_mac");
        assert!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .pending_write
                .is_none()
        );
        assert!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .error
                .is_some()
        );
        s.host_edit_on_connected();
        assert!(s.settings.peer_edit.peers.is_empty());
    }
}
