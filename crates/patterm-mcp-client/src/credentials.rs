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

    /// Non-secret authenticated account claims returned by the OAuth token
    /// endpoint (`user_id` / `userId` / `account_id` / `accountId` / `sub`,
    /// plus optional `agent_handle` / `agentHandle`), when signed in.
    pub fn account_claims(&self) -> Option<AccountClaims> {
        if !self.signed_in() {
            return None;
        }
        let tokens = self.tokens.as_ref()?.as_object()?;
        let user_id = ["user_id", "userId", "account_id", "accountId", "sub"]
            .into_iter()
            .find_map(|key| scalar_claim(tokens.get(key)?))?;
        let agent_handle = ["agent_handle", "agentHandle"]
            .into_iter()
            .find_map(|key| scalar_claim(tokens.get(key)?))
            .map(|handle| handle.trim_start_matches('@').to_owned())
            .filter(|handle| !handle.is_empty());
        Some(AccountClaims {
            user_id,
            agent_handle,
        })
    }
}

/// Non-secret principal identity claims attached to an authenticated OAuth
/// token response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountClaims {
    pub user_id: String,
    pub agent_handle: Option<String>,
}

fn scalar_claim(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Value::Number(num) => num
            .as_i64()
            .map(|n| n.to_string())
            .or_else(|| num.as_u64().map(|n| n.to_string())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn account_claims_require_active_access_token_and_extract_principal() {
        let unsigned = CredentialRecord {
            tokens: Some(json!({ "user_id": "1", "agent_handle": "@patterm" })),
            ..Default::default()
        };
        assert_eq!(unsigned.account_claims(), None);

        let signed = CredentialRecord {
            tokens: Some(json!({
                "access_token": "tok",
                "user_id": 1,
                "agentHandle": "@patterm"
            })),
            ..Default::default()
        };
        assert_eq!(
            signed.account_claims(),
            Some(AccountClaims {
                user_id: "1".to_owned(),
                agent_handle: Some("patterm".to_owned()),
            })
        );

        let opaque_only = CredentialRecord {
            tokens: Some(json!({ "access_token": "gsat_opaque" })),
            ..Default::default()
        };
        assert_eq!(opaque_only.account_claims(), None);
    }
}
