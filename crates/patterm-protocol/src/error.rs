use serde::{Deserialize, Serialize};

/// The body of every failed API request. Server failures say only "Server
/// Error"; their detail goes to the server's log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub message: String,
}
