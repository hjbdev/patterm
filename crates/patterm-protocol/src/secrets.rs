//! Agent secrets as the owner sees them: never their values. The owner
//! reads a session's secrets over HTTP and answers them over the socket, as
//! the agent's controller, since answering messages the agent.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(description = "")
)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "secrets.ts")]
pub enum SecretKind {
    // One value, such as an API key or token.
    ApiKey,
    // A username and password.
    Login,
}

/// How the agent may use a secret, which the owner decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(description = "")
)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "secrets.ts")]
pub enum SecretUse {
    // In a command's environment or a dotenv file.
    Env,
    // Added by Patterm's egress proxy to requests for the allowed hosts.
    Proxy,
    // Typed into a page in the agent's browser.
    Browser,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "secrets.ts")]
pub enum SecretStatus {
    /// Asked for; waiting for the owner.
    Requested,
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(description = "")
)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "secrets.ts")]
pub enum InjectionPlace {
    Header,
    Query,
}

/// Where the proxy puts the credential: a header or query parameter called
/// `name`, holding `prefix` then the value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(
    feature = "schemars",
    derive(schemars::JsonSchema),
    schemars(description = "")
)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "secrets.ts")]
pub struct SecretInjection {
    #[serde(rename = "in")]
    pub place: InjectionPlace,
    pub name: String,
    #[serde(default)]
    pub prefix: String,
}

/// A secret without its value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "secrets.ts")]
pub struct SessionSecret {
    pub id: String,
    pub project_id: String,
    pub session_id: String,
    pub name: String,
    pub kind: SecretKind,
    pub purpose: String,
    pub status: SecretStatus,
    pub allowed_hosts: Vec<String>,
    pub uses: Vec<SecretUse>,
    pub injection: Option<SecretInjection>,
    /// When the value stops working and the secret is deleted; null until
    /// it is filled.
    pub expires_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// `GET /api/processes/{id}/secrets`: an agent session's secrets.
/// `keyring_protected` is whether the operating system's keyring seals the
/// vault key; on the server it never does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "secrets.ts")]
pub struct SessionSecrets {
    pub secrets: Vec<SessionSecret>,
    pub keyring_protected: bool,
}

/// A secret's values: one for an API key, two for a login.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export_to = "secrets.ts")]
pub enum SecretValues {
    Value(SecretValue),
    Login(SecretLogin),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "secrets.ts")]
pub struct SecretValue {
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "secrets.ts")]
pub struct SecretLogin {
    pub username: String,
    pub password: String,
}

/// The socket's `patterm:secrets:save`: fill a request, edit a secret, or
/// add one unasked. Leaving `values` out keeps the stored ones; new values
/// last `lifetime_days` (1, 7, 30, 90 or 365).
#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "secrets.ts")]
pub struct SaveSecret {
    pub process_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub secret_id: Option<String>,
    pub name: String,
    pub kind: SecretKind,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub values: Option<SecretValues>,
    #[serde(default = "one_day")]
    pub lifetime_days: u32,
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    pub uses: Vec<SecretUse>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub injection: Option<SecretInjection>,
}

fn one_day() -> u32 {
    1
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "secrets.ts")]
pub struct SavedSecret {
    pub ok: bool,
    pub secret: SessionSecret,
}

/// The socket's `patterm:secrets:remove`: decline a request, or forget a
/// secret. `note` is passed on to the agent.
#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "secrets.ts")]
pub struct RemoveSecret {
    pub process_id: String,
    pub secret_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "secrets.ts")]
pub struct RemovedSecret {
    pub ok: bool,
}
