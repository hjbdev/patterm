//! Paired hosts: this host's identity, the hosts it is paired with, their
//! links and the projects linked across them, as Settings › Hosts shows
//! them. Field names are the TypeScript server's, snake_case.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// This host's ID, which never changes, and its name, the prefix of
/// remote addresses such as `workstation:process_7`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "hosts.ts")]
pub struct HostIdentity {
    pub host_id: String,
    pub name: String,
}

/// This host dials an `outbound` peer; an `inbound` peer dials this host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "hosts.ts")]
pub enum PeerDirection {
    Outbound,
    Inbound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "hosts.ts")]
pub enum PeerLinkState {
    Connected,
    Connecting,
    Offline,
}

/// A peer's link as this host sees it. `error` is diagnostic: why the last
/// attempt failed, if it did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "hosts.ts")]
pub struct PeerLinkStatus {
    pub state: PeerLinkState,
    pub error: Option<String>,
    pub since: String,
}

/// A local project linked to a project on a paired host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "hosts.ts")]
pub struct ProjectLink {
    pub host_id: String,
    pub project_id: String,
    pub project_name: String,
    pub remote_project_id: String,
    pub remote_project_name: String,
    pub created_at: String,
}

/// A paired host, its link and the projects linked with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "hosts.ts")]
pub struct PeerHost {
    pub host_id: String,
    pub name: String,
    pub direction: PeerDirection,
    /// Where an outbound peer is reached.
    pub url: Option<String>,
    /// The grant an inbound peer's credential belongs to.
    pub grant_id: Option<String>,
    pub show_agents: bool,
    pub created_at: String,
    pub last_connected_at: Option<String>,
    pub last_error: Option<String>,
    pub link: PeerLinkStatus,
    pub projects: Vec<ProjectLink>,
}

/// `GET /api/hosts` and the reply of every change to them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "hosts.ts")]
pub struct HostOverview {
    #[serde(rename = "self")]
    #[ts(rename = "self")]
    pub identity: HostIdentity,
    /// Whether this host can show a pairing code.
    pub accepts_pairing: bool,
    /// Why this host can't pair or link, if it can't.
    pub pairing_blocked: Option<String>,
    /// This server has a password, which pairing doesn't use.
    pub password_set: bool,
    pub peers: Vec<PeerHost>,
}

/// A one-time code another host pairs with, shown as `ABCD-EFGH`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "hosts.ts")]
pub struct PairingCode {
    pub code: String,
    pub expires_at: String,
}

/// A repository project that can be linked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "hosts.ts")]
pub struct LinkableProject {
    pub id: String,
    pub name: String,
    pub path: String,
    /// The `origin` remote, normalised so SSH and HTTPS forms match.
    pub git_remote: Option<String>,
}

/// An unlinked local project whose git remote matches exactly one unlinked
/// project on the other host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "hosts.ts")]
pub struct LinkSuggestion {
    pub project_id: String,
    pub remote_project_id: String,
}

/// `GET /api/hosts/peers/{host_id}/projects`: both hosts' projects, their
/// links and suggested links.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "hosts.ts")]
pub struct HostProjects {
    pub host_id: String,
    pub local: Vec<LinkableProject>,
    pub remote: Vec<LinkableProject>,
    pub links: Vec<ProjectLink>,
    pub suggestions: Vec<LinkSuggestion>,
}

/// `PUT /api/hosts/name`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "hosts.ts")]
pub struct RenameHost {
    pub name: String,
}

/// `POST /api/hosts/pair`: the other host's address and the code it shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "hosts.ts")]
pub struct PairHost {
    pub url: String,
    pub code: String,
}

/// `PUT /api/hosts/peers/{host_id}/show-agents`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "hosts.ts")]
pub struct ShowAgents {
    pub show_agents: bool,
}

/// `POST /api/hosts/peers/{host_id}/links`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "hosts.ts")]
pub struct LinkProject {
    pub project_id: String,
    pub remote_project_id: String,
}
