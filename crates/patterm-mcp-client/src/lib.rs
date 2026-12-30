//! Patterm's client for the user's external MCP servers.
//!
//! - [`config`]: one server as the `mcp_servers` table holds it, and
//!   [`ServerSource`], where the server supplies them.
//! - [`credentials`]: one server's saved OAuth state, in the
//!   `mcp_server_credentials` row shape, behind [`CredentialStore`].
//! - [`Tokens`]: request headers and the one refresh coordinator shared by
//!   the hub, the HTTP proxy and the bridge helpers.
//! - [`OAuth`]: sign-in, sign-out and the callback page.
//! - [`connect()`] and [`Hub`]: connections through rmcp, and the pool
//!   code mode calls tools through.
//!
//! The server owns SQLite; this crate owns OAuth policy and the wire.

pub mod apps;
pub mod config;
pub mod connect;
pub mod credentials;
pub mod error;
pub mod events;
pub mod hub;
pub mod oauth;
pub mod tokens;
mod wire;

pub use apps::{
    APP_MIME_TYPE, APP_PROTOCOL_VERSION, MAX_APP_RESOURCE_BYTES, MAX_UI_HTML_BYTES, RawCallResult,
    ResourceCsp, ResourcePermissions, ResourceUiMeta, ToolUiMeta, UI_EXTENSION_ID, UiResource,
};

pub use config::{Auth, Delivery, ServerConfig, ServerSource, Transport};
pub use connect::{CONNECT_TIMEOUT, ConnectOptions, RESPONSE_CAP, connect, probe};
pub use credentials::{CredentialRecord, CredentialStore, StoreError};
pub use error::Error;
pub use events::{EVENTS_EXTENSION_ID, EventHook, ExternalEvent, ISSUE_MENTIONED_EVENT};
pub use hub::{
    CallResult, Connection, ExternalImage, ExternalTool, Hub, HubOptions, PreparedCall,
    ToolAnnotations,
};
pub use oauth::{
    CALLBACK_PATH, CallbackPage, DEFAULT_CLIENT_METADATA_URL, OAuth, OAuthOptions, PendingSignIn,
    SignInStart, SignInStatus, SignedIn, Via, client_metadata_url_from_env,
};
pub use tokens::{ChangeHook, Clock, Tokens, TokensOptions};

/// Installs ring as rustls's process-wide provider unless one is set.
/// HTTPS clients here are built without a provider of their own, so call
/// this before building one; server startup installs the same provider.
// rustls deprecates ring's provider for lacking post-quantum key exchange;
// it is deliberate here, to match the workspace rustls configuration and
// keep aws-lc's C build out.
#[allow(deprecated)]
pub fn ensure_crypto() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}
