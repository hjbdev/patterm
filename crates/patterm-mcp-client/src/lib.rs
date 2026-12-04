//! Patterm's client for the user's external MCP servers (M7).
//!
//! - [`config`]: one server as the `mcp_servers` table holds it.
//! - [`credentials`]: one server's saved OAuth state, in the
//!   `mcp_server_credentials` row shape, behind [`CredentialStore`].
//!
//! The server owns SQLite; this crate owns OAuth policy and the wire.

pub mod config;
pub mod credentials;

pub use config::{Auth, Delivery, ServerConfig, Transport};
pub use credentials::{CredentialRecord, CredentialStore, StoreError};
