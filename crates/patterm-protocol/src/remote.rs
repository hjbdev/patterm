//! Remote access: how browsers reach the server. The installer and Settings ›
//! Remote access save it in `server-access.json`; the server applies it when
//! it starts. Field names are snake_case, as the TypeScript server wrote them.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

/// This machine only, through Tailscale Serve, or on a network address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "remote.ts")]
pub enum RemoteAccessMode {
    #[default]
    Local,
    Tailscale,
    Network,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "remote.ts")]
pub struct RemoteAccess {
    pub mode: RemoteAccessMode,
    /// The address to listen on in network mode, besides loopback.
    pub bind: Option<String>,
    /// In Tailscale mode, requests Tailscale says come from another login are
    /// refused.
    pub owner_login: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UncheckedRemote {
    mode: RemoteAccessMode,
    #[serde(default)]
    bind: Option<String>,
    #[serde(default)]
    owner_login: Option<String>,
}

impl<'de> Deserialize<'de> for RemoteAccess {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = UncheckedRemote::deserialize(deserializer)?;
        let bind = raw.bind.map(|bind| bind.trim().to_owned());
        if bind.as_ref().is_some_and(|bind| bind.chars().count() > 64) {
            return Err(D::Error::custom("bind must be at most 64 characters"));
        }
        let owner_login = raw.owner_login.map(|login| login.trim().to_owned());
        if owner_login
            .as_ref()
            .is_some_and(|login| !(1..=320).contains(&login.chars().count()))
        {
            return Err(D::Error::custom("owner_login must be 1 to 320 characters"));
        }
        Ok(Self {
            mode: raw.mode,
            bind,
            owner_login,
        })
    }
}

/// What the server runs with, which changes only when it restarts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "remote.ts")]
pub struct RunningAccess {
    pub mode: RemoteAccessMode,
    pub origin: String,
    /// Problems that made the server fall back to this machine only, or that
    /// left its Tailscale route unchanged.
    pub warnings: Vec<String>,
}

/// This machine's Tailscale name and owner, or why they can't be read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export_to = "remote.ts")]
pub enum TailscaleView {
    Connected {
        hostname: String,
        /// Unset on tagged machines.
        owner_login: Option<String>,
    },
    Unavailable {
        error: String,
    },
}

/// Settings › Remote access.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "remote.ts")]
pub struct RemoteAccessView {
    pub saved: Option<RemoteAccess>,
    pub running: RunningAccess,
    pub password_set: bool,
    /// Addresses another machine could reach this one on.
    pub addresses: Vec<String>,
    pub tailscale: TailscaleView,
    /// Whether a supervisor restarts the server to apply a change.
    pub can_restart: bool,
}

/// A saved change, and whether the server is restarting to apply it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "remote.ts")]
pub struct RemoteAccessSaved {
    #[serde(flatten)]
    #[ts(flatten)]
    pub view: RemoteAccessView,
    pub restarting: bool,
}
