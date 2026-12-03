use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The body of every failed API request. Server failures say only "Server
/// Error"; their detail goes to the server's log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "error.ts")]
pub struct ApiError {
    pub message: String,
}
