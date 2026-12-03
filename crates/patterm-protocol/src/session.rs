//! Signing in to the server, which is optional until the owner sets a
//! password.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Whether this browser must sign in first. The server also puts it in
/// `index.html`'s `patterm-session` meta tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "session.ts")]
pub struct ServerSession {
    pub password_set: bool,
    pub signed_in: bool,
    /// Whether the server answers as a Tailscale address.
    pub tailnet: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export, export_to = "session.ts")]
pub struct SignIn {
    pub password: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "session.ts")]
pub struct SignedIn {
    pub signed_in: bool,
}

/// Sets, changes or removes the password. Changing or removing one needs the
/// current password. Every change signs out every other browser.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export, export_to = "session.ts")]
pub struct PasswordChange {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub current: Option<String>,
    pub password: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "session.ts")]
pub struct PasswordState {
    pub password_set: bool,
}
