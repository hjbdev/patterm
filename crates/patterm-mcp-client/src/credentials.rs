//! One server's saved OAuth state, in today's `mcp_server_credentials`
//! row shape. Each column is JSON text matching the TypeScript server;
//! the cutover importer copies rows unchanged, so these read them as they
//! are and this crate writes back the same shapes.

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

impl CredentialRecord {
    fn token_field(&self, key: &str) -> Option<&Value> {
        self.tokens.as_ref()?.get(key)
    }

    /// The saved access token, if any. An empty one counts as none, as in
    /// TypeScript.
    pub fn access_token(&self) -> Option<&str> {
        self.token_field("access_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
    }

    /// When the access token expires, in Unix milliseconds. Tokens issued
    /// without `expires_in` have no expiry and are used until refused.
    pub fn expires_at(&self) -> Option<i64> {
        let value = self.token_field("expires_at")?;
        value
            .as_i64()
            .or_else(|| value.as_f64().map(|ms| ms as i64))
    }

    pub fn signed_in(&self) -> bool {
        self.access_token().is_some()
    }
}
