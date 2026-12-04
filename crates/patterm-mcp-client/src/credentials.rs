//! One server's saved OAuth state, in today's `mcp_server_credentials`
//! row shape. Each column is JSON text the TypeScript server wrote; the
//! M8 importer copies rows unchanged, so these read them as they are.

use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CredentialRecord {
    /// The redirect the client was registered and the flow bound to.
    pub redirect_uri: Option<String>,
    /// `client_information`: the registration (DCR response, or
    /// `{client_id, issuer}` for CIMD), with `issuer` and
    /// `token_endpoint_auth_method`.
    pub client_information: Option<Value>,
    /// `tokens`: the token response plus `issuer` and `expires_at`
    /// (absolute Unix milliseconds).
    pub tokens: Option<Value>,
    /// `discovery_state`: `authorizationServerUrl`,
    /// `authorizationServerMetadata`, `resourceMetadata` and, sometimes,
    /// `resourceMetadataUrl`.
    pub discovery_state: Option<Value>,
}

#[derive(Debug, thiserror::Error)]
#[error("MCP credentials could not be stored: {0}")]
pub struct StoreError(pub String);

/// Where credentials live. The server implements it over SQLite; tests
/// over memory. Writes replace the whole record.
#[async_trait::async_trait]
pub trait CredentialStore: Send + Sync + 'static {
    async fn load(&self, server_id: &str) -> Result<Option<CredentialRecord>, StoreError>;
    async fn save(&self, server_id: &str, record: &CredentialRecord) -> Result<(), StoreError>;
    async fn clear(&self, server_id: &str) -> Result<(), StoreError>;
}
