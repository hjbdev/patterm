//! Files the user attaches to a prompt, stored on the server first.

use serde::{Deserialize, Serialize};

/// `POST /api/upload?name=&process_id=&host=`; the body is the file's bytes.
/// `host` names a paired host when there is no process yet; it is refused
/// alongside `process_id`.
#[derive(Clone, Debug, Deserialize)]
pub struct UploadQuery {
    #[serde(default)]
    pub name: Option<String>,
    /// The agent it is for. A paired host's agent stores it on that host.
    #[serde(default)]
    pub process_id: Option<String>,
    /// The paired host to store it on before an agent process exists.
    #[serde(default)]
    pub host: Option<String>,
}

/// Where the server stored an upload.
#[derive(Clone, Debug, Serialize)]
pub struct Uploaded {
    pub path: String,
}
