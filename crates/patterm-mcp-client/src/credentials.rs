//! One server's saved OAuth state, in today's `mcp_server_credentials`
//! row shape. Each column is JSON text the TypeScript server wrote; the
//! M8 importer copies rows unchanged, so these read them as they are and
//! this crate writes back the same shapes.

use rmcp::transport::auth::{OAuthTokenResponse, StoredCredentials};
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

    /// The tokens as rmcp holds them, for code that drives rmcp's own
    /// auth types. `token_received_at` comes from `expires_at` less the
    /// lifetime, so rmcp computes the same expiry. Scopes come from the
    /// token response; a response without `scope` says nothing about the
    /// grant, so they are left empty rather than guessed.
    pub fn to_rmcp(&self) -> Option<StoredCredentials> {
        let client_id = self
            .client_information
            .as_ref()?
            .get("client_id")?
            .as_str()?
            .to_owned();
        let mut tokens = self.tokens.as_ref()?.as_object()?.clone();
        let issuer = tokens
            .remove("issuer")
            .and_then(|issuer| issuer.as_str().map(str::to_owned));
        tokens.remove("expires_at");
        let response: OAuthTokenResponse = serde_json::from_value(Value::Object(tokens)).ok()?;
        let lifetime = self.token_field("expires_in").and_then(Value::as_f64);
        let received_at = self
            .expires_at()
            .zip(lifetime)
            .map(|(expires_at, lifetime)| {
                ((expires_at as f64 - lifetime * 1000.0) / 1000.0) as u64
            });
        let scopes = self
            .token_field("scope")
            .and_then(Value::as_str)
            .map(|scope| scope.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default();
        Some(
            StoredCredentials::new(client_id, Some(response), scopes, received_at)
                .with_issuer(issuer),
        )
    }
}
