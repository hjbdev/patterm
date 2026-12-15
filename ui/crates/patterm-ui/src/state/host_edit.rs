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
    ShowAgents { show_agents: bool },
    Link {
        project_id: String,
        remote_project_id: String,
        from_form: bool,
    },
    Unlink { project_id: String },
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
    pub(crate) snapshot: Option<PeerSnapshotKey>,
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

    pub(crate) fn projects_loading(&self) -> bool {
        self.pending_projects.is_some()
    }

    pub(crate) fn loading_link_form(&self) -> bool {
        self.projects_want_form && self.pending_projects.is_some()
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
        let snapshot = PeerSnapshotKey::of(peer);
        let entry = self.peers.entry(peer.host_id.clone()).or_default();
        if entry.identity.as_ref().is_some_and(|old| old != &identity) {
            *entry = PeerUi::default();
        }
        entry.identity = Some(identity);
        entry.snapshot.get_or_insert(snapshot);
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

    /// Reconcile the editing state with the current overview. Removes forgotten hosts,
    /// resets a changed host identity, and starts the one suggestion read for a connected
    /// peer whose link snapshot is new. A failed read is marked attempted for that snapshot,
    /// so this never retries it.
    pub(crate) fn host_edit_sync_overview(&mut self) {
        let Some(overview) = self.settings.hosts.clone() else {
            self.settings.peer_edit.clear_all();
            return;
        };
        let can_send = self.host_edit_live();
        let mut commands = Vec::new();
        {
            let pe = &mut self.settings.peer_edit;
            if pe.local_host_id.as_deref() != Some(overview.identity.host_id.as_str()) {
                pe.peers.clear();
                pe.confirm_unlink = None;
                pe.local_host_id = Some(overview.identity.host_id.clone());
            }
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
                    *entry = PeerUi::default();
                }
                entry.identity = Some(identity.clone());
                if entry.snapshot.as_ref() != Some(&snapshot) {
                    entry.snapshot = Some(snapshot.clone());
                    entry.projects = None;
                    entry.link_form = None;
                    entry.link_error = None;
                    entry.projects_want_form = false;
                }
                if peer.link.state != PeerLinkState::Connected {
                    entry.link_form = None;
                    entry.link_error = None;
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
                    entry.projects_want_form = false;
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

    pub(crate) fn host_edit_modal_open(&self) -> bool {
        self.settings.peer_edit.confirm_unlink.is_some()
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
                        WriteOp::ShowAgents { .. } | WriteOp::Unlink { .. } => {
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
                WriteOp::ShowAgents { .. } => {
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
                WriteOp::Link { .. } | WriteOp::Unlink { .. } => {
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
            // for a snapshot that no longer exists.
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
                op: WriteOp::ShowAgents { show_agents: show },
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
                op: WriteOp::Link {
                    project_id: local.clone(),
                    remote_project_id: remote.clone(),
                    from_form: true,
                },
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
                op: WriteOp::Link {
                    project_id: project_id.to_owned(),
                    remote_project_id: remote_project_id.to_owned(),
                    from_form: false,
                },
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
                op: WriteOp::Unlink {
                    project_id: project_id.clone(),
                },
                identity,
            });
        }
        self.host_edit_send(unlink_command(seq, &confirm.host_id, &project_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use patterm_protocol::hosts::{HostIdentity, PeerLinkStatus};
    use serde_json::json;

    fn peer(host_id: &str, name: &str, state: PeerLinkState, links: usize) -> PeerHost {
        PeerHost {
            host_id: host_id.into(),
            name: name.into(),
            direction: PeerDirection::Outbound,
            url: Some(format!("https://{name}.tailnet.example")),
            grant_id: None,
            show_agents: true,
            created_at: "2026-11-20T10:00:00Z".into(),
            last_connected_at: Some("2026-12-10T09:00:00Z".into()),
            last_error: None,
            link: PeerLinkStatus {
                state,
                error: None,
                since: "2026-12-10T09:00:00Z".into(),
            },
            projects: (0..links)
                .map(|i| ProjectLink {
                    host_id: host_id.into(),
                    project_id: format!("proj_{i}"),
                    project_name: format!("project-{i}"),
                    remote_project_id: format!("remote_{i}"),
                    remote_project_name: format!("project-{i}"),
                    created_at: "2026-11-20T10:00:00Z".into(),
                })
                .collect(),
        }
    }

    fn overview(peers: Vec<PeerHost>) -> HostOverview {
        HostOverview {
            identity: HostIdentity {
                host_id: "host_local".into(),
                name: "workstation".into(),
            },
            accepts_pairing: true,
            pairing_blocked: None,
            password_set: true,
            peers,
        }
    }

    fn projects_for(host_id: &str) -> HostProjects {
        HostProjects {
            host_id: host_id.into(),
            local: vec![
                LinkableProject {
                    id: "proj_0".into(),
                    name: "project-0".into(),
                    path: "/src/project-0".into(),
                    git_remote: Some("git@github.com:example/project-0.git".into()),
                },
                LinkableProject {
                    id: "proj_a".into(),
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
                    id: "remote_a".into(),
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
            links: vec![ProjectLink {
                host_id: host_id.into(),
                project_id: "proj_0".into(),
                project_name: "project-0".into(),
                remote_project_id: "remote_0".into(),
                remote_project_name: "project-0".into(),
                created_at: "2026-11-20T10:00:00Z".into(),
            }],
            suggestions: vec![
                LinkSuggestion {
                    project_id: "proj_0".into(),
                    remote_project_id: "remote_0".into(),
                },
                LinkSuggestion {
                    project_id: "proj_a".into(),
                    remote_project_id: "remote_a".into(),
                },
            ],
        }
    }

    fn state_with(peers: Vec<PeerHost>) -> AppState {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.settings.hosts = Some(overview(peers));
        s.host_edit_sync_overview();
        s
    }

    fn pending_projects_seq(s: &AppState, host_id: &str) -> Option<u64> {
        s.settings
            .peer_edit
            .peer(host_id)
            .and_then(|ui| ui.pending_projects.as_ref().map(|p| p.seq))
    }

    fn pending_write_seq(s: &AppState, host_id: &str) -> Option<u64> {
        s.settings
            .peer_edit
            .peer(host_id)
            .and_then(|ui| ui.pending_write.as_ref().map(|p| p.seq))
    }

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
        // A hostile host id never changes the route's shape.
        match projects_command(11, "host/../escape") {
            NetCommand::HttpGet { path, .. } => {
                assert_eq!(path, "/api/hosts/peers/host%2F..%2Fescape/projects");
            }
            other => panic!("expected GET, got {other:?}"),
        }
    }

    #[test]
    fn suggestions_load_once_for_connected_peers_and_failures_are_not_retried() {
        let mut s = state_with(vec![
            peer("host_mac", "mac-studio", PeerLinkState::Connected, 1),
            peer("host_laptop", "travel-laptop", PeerLinkState::Offline, 0),
        ]);
        let seq = pending_projects_seq(&s, "host_mac").expect("connected peer read");
        assert!(pending_projects_seq(&s, "host_laptop").is_none());
        assert_eq!(
            s.settings.peer_edit.peer("host_mac").unwrap().projects_attempted_for,
            Some(PeerSnapshotKey::of(&peer("host_mac", "mac-studio", PeerLinkState::Connected, 1)))
        );
        assert_eq!(
            s.host_edit_peer("host_mac").unwrap(),
            peer("host_mac", "mac-studio", PeerLinkState::Connected, 1)
        );

        let reply = format!("host_edit:{seq}");
        s.host_edit_on_reply(&reply, false, None, Some("remote offline".into()));
        let ui = s.settings.peer_edit.peer("host_mac").unwrap();
        assert!(ui.projects.is_none() && !ui.projects_loading());
        assert!(ui.error.is_none(), "background suggestion errors stay quiet");

        // The same overview does not ask again.
        s.host_edit_sync_overview();
        assert!(pending_projects_seq(&s, "host_mac").is_none());

        // An explicit Link a project… asks again and shows its error on the row.
        s.host_edit_start_linking("host_mac");
        let seq = pending_projects_seq(&s, "host_mac").expect("explicit read");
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
        assert!(s.settings.peer_edit.peer("host_mac").unwrap().link_form.is_none());
    }

    #[test]
    fn show_agents_is_busy_guarded_and_applies_only_matching_overviews() {
        let mut s = state_with(vec![peer(
            "host_mac",
            "mac-studio",
            PeerLinkState::Connected,
            1,
        )]);
        let first_seq = pending_projects_seq(&s, "host_mac").unwrap();
        s.host_edit_on_reply(
            &format!("host_edit:{first_seq}"),
            true,
            Some(serde_json::to_value(projects_for("host_mac")).unwrap()),
            None,
        );
        assert_eq!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .suggestions(&s.host_edit_peer("host_mac").unwrap())
                .len(),
            1,
            "already linked suggestion is filtered out"
        );

        s.host_edit_toggle_show_agents("host_mac");
        let seq = pending_write_seq(&s, "host_mac").expect("show request");
        let ui = s.settings.peer_edit.peer("host_mac").unwrap();
        assert!(ui.busy());
        assert!(matches!(
            ui.pending_write.as_ref().unwrap().op,
            WriteOp::ShowAgents { show_agents: false }
        ));

        // A second press while busy sends nothing and keeps the first request.
        s.host_edit_toggle_show_agents("host_mac");
        assert_eq!(pending_write_seq(&s, "host_mac"), Some(seq));
        assert!(
            s.host_edit_peer("host_mac").unwrap().show_agents,
            "no optimistic flip before the reply"
        );

        // A renamed peer is still the same host: the reply applies by host_id.
        let mut next_overview = s.settings.hosts.clone().unwrap();
        let peer_next = &mut next_overview.peers[0];
        peer_next.name = "studio".into();
        peer_next.show_agents = false;
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(next_overview).unwrap()),
            None,
        );
        assert!(!s.host_edit_peer("host_mac").unwrap().show_agents);
        assert_eq!(s.host_edit_peer("host_mac").unwrap().name, "studio");
        assert!(!s.settings.peer_edit.peer("host_mac").unwrap().busy());

        // A stale success after unpair is ignored.
        s.host_edit_toggle_show_agents("host_mac");
        let stale = pending_write_seq(&s, "host_mac").unwrap();
        s.settings.hosts.as_mut().unwrap().peers.clear();
        s.host_edit_sync_overview();
        s.host_edit_on_reply(
            &format!("host_edit:{stale}"),
            true,
            Some(serde_json::to_value(overview(vec![peer(
                "host_mac",
                "studio",
                PeerLinkState::Connected,
                1,
            )]))
            .unwrap()),
            None,
        );
        assert!(s.settings.hosts.as_ref().unwrap().peers.is_empty());

        // A success whose overview drops the host is not applied either.
        let mut s = state_with(vec![peer(
            "host_mac",
            "mac-studio",
            PeerLinkState::Connected,
            1,
        )]);
        let _ = pending_projects_seq(&s, "host_mac");
        s.host_edit_toggle_show_agents("host_mac");
        let seq = pending_write_seq(&s, "host_mac").unwrap();
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(overview(vec![])).unwrap()),
            None,
        );
        assert!(s.host_edit_peer("host_mac").is_some(), "current overview kept");
        assert_eq!(
            s.settings.peer_edit.peer("host_mac").unwrap().error.as_deref(),
            Some("Unexpected host response.")
        );
    }

    #[test]
    fn wrong_host_and_replaced_identity_replies_are_ignored() {
        let mut s = state_with(vec![peer(
            "host_mac",
            "mac-studio",
            PeerLinkState::Connected,
            1,
        )]);
        let _ = pending_projects_seq(&s, "host_mac");
        s.host_edit_toggle_show_agents("host_mac");
        let seq = pending_write_seq(&s, "host_mac").unwrap();

        // Same name, different permanent id: the old reply cannot land on it.
        let mut replaced = s.settings.hosts.clone().unwrap();
        replaced.peers = vec![peer(
            "host_new",
            "mac-studio",
            PeerLinkState::Connected,
            0,
        )];
        s.settings.hosts = Some(replaced);
        s.host_edit_sync_overview();
        assert!(s.settings.peer_edit.peer("host_mac").is_none());
        let mut old_reply = s.settings.hosts.clone().unwrap();
        old_reply.peers = vec![peer(
            "host_new",
            "mac-studio",
            PeerLinkState::Connected,
            0,
        )];
        old_reply.peers[0].show_agents = false;
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(old_reply).unwrap()),
            None,
        );
        assert!(s.host_edit_peer("host_new").unwrap().show_agents);

        // A changed local server identity voids every pending edit.
        let mut s = state_with(vec![peer(
            "host_mac",
            "mac-studio",
            PeerLinkState::Connected,
            1,
        )]);
        let projects_seq = pending_projects_seq(&s, "host_mac").unwrap();
        s.host_edit_on_connected();
        assert!(s.settings.peer_edit.peers.is_empty());
        s.host_edit_on_reply(
            &format!("host_edit:{projects_seq}"),
            true,
            Some(serde_json::to_value(projects_for("host_mac")).unwrap()),
            None,
        );
        assert!(s.settings.peer_edit.peers.is_empty());

        // Project replies carry host_id too; a mismatch is rejected.
        let mut s = state_with(vec![peer(
            "host_mac",
            "mac-studio",
            PeerLinkState::Connected,
            1,
        )]);
        let seq = pending_projects_seq(&s, "host_mac").unwrap();
        s.host_edit_start_linking("host_mac");
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(projects_for("host_other")).unwrap()),
            None,
        );
        let ui = s.settings.peer_edit.peer("host_mac").unwrap();
        assert!(ui.projects.is_none() && ui.error.is_some());
    }

    #[test]
    fn manual_and_suggested_links_update_links_and_guard_busy_requests() {
        let mut s = state_with(vec![peer(
            "host_mac",
            "mac-studio",
            PeerLinkState::Connected,
            1,
        )]);
        let seq = pending_projects_seq(&s, "host_mac").unwrap();
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(projects_for("host_mac")).unwrap()),
            None,
        );

        // Opening the form selects the first valid suggestion (proj_a -> remote_a).
        s.host_edit_start_linking("host_mac");
        let form = s.settings.peer_edit.peer("host_mac").unwrap().link_form.clone().unwrap();
        assert_eq!(form.local.as_deref(), Some("proj_a"));
        assert_eq!(form.remote.as_deref(), Some("remote_a"));
        assert!(form.from_suggestion);

        // Manual choice rejects an already linked local project and accepts beta.
        s.host_edit_pick_local("host_mac", "proj_0");
        assert_eq!(
            s.settings.peer_edit.peer("host_mac").unwrap().link_form.as_ref().unwrap().local.as_deref(),
            Some("proj_a")
        );
        s.host_edit_pick_local("host_mac", "proj_b");
        s.host_edit_pick_remote("host_mac", "remote_b");
        assert_eq!(
            s.settings.peer_edit.peer("host_mac").unwrap().link_form.as_ref().unwrap().local.as_deref(),
            Some("proj_b")
        );

        // Submit, then a second submit/link press is ignored while busy.
        s.host_edit_submit_link("host_mac");
        let seq = pending_write_seq(&s, "host_mac").expect("link request");
        let busy = s.settings.peer_edit.peer("host_mac").unwrap();
        assert!(busy.busy());
        assert!(matches!(
            busy.pending_write.as_ref().unwrap().op,
            WriteOp::Link { ref project_id, ref remote_project_id, from_form: true }
                if project_id == "proj_b" && remote_project_id == "remote_b"
        ));
        s.host_edit_submit_link("host_mac");
        s.host_edit_link_suggestion("host_mac", "proj_a", "remote_a");
        s.host_edit_toggle_show_agents("host_mac");
        assert_eq!(pending_write_seq(&s, "host_mac"), Some(seq));

        // A reply naming another host is rejected and leaves the form open.
        let mut wrong = projects_for("host_mac").links.clone();
        wrong.push(ProjectLink {
            host_id: "host_other".into(),
            project_id: "proj_b".into(),
            project_name: "beta".into(),
            remote_project_id: "remote_b".into(),
            remote_project_name: "beta".into(),
            created_at: "2026-11-20T10:00:00Z".into(),
        });
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(wrong).unwrap()),
            None,
        );
        assert!(s.settings.peer_edit.peer("host_mac").unwrap().link_form.is_some());
        assert_eq!(s.host_edit_peer("host_mac").unwrap().projects.len(), 1);

        // A real failure shows inline and keeps the form for another explicit try.
        s.host_edit_submit_link("host_mac");
        let seq = pending_write_seq(&s, "host_mac").unwrap();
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
        s.host_edit_on_reply(
            &format!("host_edit:{}", pending_write_seq(&s, "host_mac").unwrap()),
            true,
            Some(serde_json::to_value(vec![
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
            ])
            .unwrap()),
            None,
        );
        assert_eq!(s.host_edit_peer("host_mac").unwrap().projects.len(), 2);
        assert!(s.settings.peer_edit.peer("host_mac").unwrap().link_form.is_none());
        let refresh_seq = pending_projects_seq(&s, "host_mac").expect("suggestion refresh");
        s.host_edit_on_reply(
            &format!("host_edit:{refresh_seq}"),
            true,
            Some(serde_json::to_value(projects_for("host_mac")).unwrap()),
            None,
        );
        let suggestions = s
            .settings
            .peer_edit
            .peer("host_mac")
            .unwrap()
            .suggestions(&s.host_edit_peer("host_mac").unwrap());
        assert_eq!(suggestions.len(), 1, "the still-unlinked alpha suggestion remains");
        assert_eq!(suggestions[0].local.id, "proj_a");

        // Quick-link failure reports on the row; offline link action is refused.
        s.host_edit_link_suggestion("host_mac", "proj_a", "remote_a");
        let seq = pending_write_seq(&s, "host_mac").unwrap();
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
        assert!(s.settings.peer_edit.peer("host_mac").unwrap().link_form.is_none());
        s.host_edit_link_suggestion("host_mac", "proj_a", "remote_a");
        assert!(pending_write_seq(&s, "host_mac").is_none());
        assert!(s.settings.peer_edit.peer("host_mac").unwrap().error.is_some());
    }

    #[test]
    fn unlink_confirms_offline_and_keeps_links_on_failure() {
        let mut s = state_with(vec![peer(
            "host_mac",
            "mac-studio",
            PeerLinkState::Offline,
            1,
        )]);
        assert!(pending_projects_seq(&s, "host_mac").is_none());
        s.host_edit_ask_unlink("host_mac", "proj_0");
        let confirm = s.settings.peer_edit.confirm_unlink.clone().expect("confirm");
        assert_eq!(confirm.project_name, "project-0");
        assert_eq!(confirm.remote_project_name, "project-0");
        assert_eq!(confirm.peer_name, "mac-studio");
        assert!(s.host_edit_modal_open());
        s.host_edit_cancel_unlink();
        assert!(!s.host_edit_modal_open());

        s.host_edit_ask_unlink("host_mac", "proj_0");
        s.host_edit_confirm_unlink();
        assert!(!s.host_edit_modal_open());
        let seq = pending_write_seq(&s, "host_mac").expect("unlink request");
        assert!(matches!(
            s.settings.peer_edit.peer("host_mac").unwrap().pending_write.as_ref().unwrap().op,
            WriteOp::Unlink { ref project_id } if project_id == "proj_0"
        ));

        // Failure keeps the link and reports it on the row.
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            false,
            None,
            Some("Unpairing failed".into()),
        );
        assert_eq!(s.host_edit_peer("host_mac").unwrap().projects.len(), 1);
        assert_eq!(
            s.settings.peer_edit.peer("host_mac").unwrap().error.as_deref(),
            Some("Unpairing failed")
        );

        // Success updates the linked projects (even offline).
        s.host_edit_ask_unlink("host_mac", "proj_0");
        s.host_edit_confirm_unlink();
        let seq = pending_write_seq(&s, "host_mac").unwrap();
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(Vec::<ProjectLink>::new()).unwrap()),
            None,
        );
        assert!(s.host_edit_peer("host_mac").unwrap().projects.is_empty());
        assert!(pending_projects_seq(&s, "host_mac").is_none(), "offline: no suggestion read");

        // A confirm whose link disappeared before confirming sends nothing.
        let mut s = state_with(vec![peer(
            "host_mac",
            "mac-studio",
            PeerLinkState::Connected,
            1,
        )]);
        let seq = pending_projects_seq(&s, "host_mac").unwrap();
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(projects_for("host_mac")).unwrap()),
            None,
        );
        s.host_edit_ask_unlink("host_mac", "proj_0");
        s.settings.hosts.as_mut().unwrap().peers[0].projects.clear();
        s.host_edit_sync_overview();
        assert!(s.settings.peer_edit.confirm_unlink.is_none());
        s.host_edit_confirm_unlink();
        assert!(pending_write_seq(&s, "host_mac").is_none());
    }

    #[test]
    fn existing_unpair_confirmation_forgets_pending_peer_edits() {
        let mut s = state_with(vec![peer(
            "host_mac",
            "mac-studio",
            PeerLinkState::Connected,
            1,
        )]);
        let projects_seq = pending_projects_seq(&s, "host_mac").unwrap();
        s.settings_on_net_reply(
            &format!("host_edit:{projects_seq}"),
            true,
            Some(serde_json::to_value(projects_for("host_mac")).unwrap()),
            None,
        );
        s.host_edit_ask_unlink("host_mac", "proj_0");
        assert!(s.settings.peer_edit.confirm_unlink.is_some());
        s.settings_ask(crate::state::settings::SettingsConfirm::Unpair {
            host_id: "host_mac".into(),
            name: "mac-studio".into(),
        });
        s.settings_run_confirm();
        assert!(s.settings.hosts.as_ref().unwrap().peers.is_empty());
        assert!(s.settings.peer_edit.peer("host_mac").is_none());
        assert!(s.settings.peer_edit.confirm_unlink.is_none());
        // A late success for the peer's forgotten project read cannot recreate it.
        s.host_edit_on_reply(
            &format!("host_edit:{projects_seq}"),
            true,
            Some(serde_json::to_value(projects_for("host_mac")).unwrap()),
            None,
        );
        assert!(s.settings.peer_edit.peer("host_mac").is_none());
    }

    #[test]
    fn offline_app_records_an_error_without_sending_and_removing_a_peer_forgets_it() {
        let mut s = AppState::demo();
        s.conn = ConnState::Disconnected;
        s.settings.hosts = Some(overview(vec![peer(
            "host_mac",
            "mac-studio",
            PeerLinkState::Connected,
            1,
        )]));
        s.host_edit_sync_overview();
        assert!(pending_projects_seq(&s, "host_mac").is_none());
        let before = s.host_edit_peer("host_mac").unwrap();
        s.host_edit_toggle_show_agents("host_mac");
        assert!(pending_write_seq(&s, "host_mac").is_none());
        assert_eq!(s.host_edit_peer("host_mac").unwrap(), before);
        assert!(
            s.settings
                .peer_edit
                .peer("host_mac")
                .unwrap()
                .error
                .is_some()
        );

        // Unpairing drops the peer's edit state and its open edit.
        s.conn = ConnState::Live;
        s.host_edit_sync_overview();
        let seq = pending_projects_seq(&s, "host_mac").unwrap();
        s.host_edit_on_reply(
            &format!("host_edit:{seq}"),
            true,
            Some(serde_json::to_value(projects_for("host_mac")).unwrap()),
            None,
        );
        s.host_edit_start_linking("host_mac");
        assert!(s.settings.peer_edit.peer("host_mac").unwrap().link_form.is_some());
        s.host_edit_ask_unlink("host_mac", "proj_0");
        s.host_edit_forget_peer("host_mac");
        assert!(s.settings.peer_edit.peer("host_mac").is_none());
        assert!(s.settings.peer_edit.confirm_unlink.is_none());
    }
}
