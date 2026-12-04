//! The crate's error. Messages are written for the person in Settings, and
//! never carry a server's URL, a token or a raw response body.

use crate::credentials::StoreError;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("MCP server {0} was not found")]
    UnknownServer(String),
    #[error("{0} is not a remote server")]
    NotRemote(String),
    #[error("{0} does not use OAuth")]
    NotOAuth(String),
    #[error("MCP server {0} is disabled")]
    Disabled(String),
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Patterm's own OAuth settings are unusable.
    #[error("{0}")]
    Config(String),
    /// A sign-in step failed.
    #[error("{0}")]
    SignIn(String),
    /// The server couldn't be reached or didn't complete `initialize`.
    #[error("{0}")]
    Connect(String),
    /// A request on a live connection failed.
    #[error("{0}")]
    Request(String),
    /// The tool ran and reported an error (`isError`).
    #[error("{0}")]
    Tool(String),
}
