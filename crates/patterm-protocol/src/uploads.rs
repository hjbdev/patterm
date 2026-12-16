//! Files the user attaches to a prompt, stored on the server first.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// `POST /api/upload?name=&process_id=&host=`; the body is the file's bytes.
/// `host` names a paired host when there is no process yet; it is refused
/// alongside `process_id`.
#[derive(Clone, Debug, Deserialize, TS)]
#[ts(export_to = "uploads.ts")]
pub struct UploadQuery {
    #[serde(default)]
    #[ts(optional)]
    pub name: Option<String>,
    /// The agent it is for. A paired host's agent stores it on that host.
    #[serde(default)]
    #[ts(optional)]
    pub process_id: Option<String>,
    /// The paired host to store it on before an agent process exists.
    #[serde(default)]
    #[ts(optional)]
    pub host: Option<String>,
}

/// Where the server stored an upload.
#[derive(Clone, Debug, Serialize, TS)]
#[ts(export_to = "uploads.ts")]
pub struct Uploaded {
    pub path: String,
}
