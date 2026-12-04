//! `mcp_server_credentials` behind the MCP client's [`CredentialStore`].
//! Each column holds the JSON the TypeScript server wrote, sealed by the
//! vault for `mcp_server_credentials/<server_id>/<column>` (CONVENTIONS,
//! "Sealed values"). The redirect URI is not secret and stays text. Every
//! write the MCP client makes (sign-in, refresh, fenced and failure clears,
//! sign-out) goes through [`save`] or [`clear`], so every one seals.

use std::sync::Arc;

use laravel::context::Context;
use laravel::db;
use patterm_mcp_client::{CredentialRecord, CredentialStore, StoreError};
use serde_json::Value;

use crate::database::{APP, APP_READ};
use crate::secrets::vault::Vault;

pub const TABLE: &str = "mcp_server_credentials";
/// The sealed columns.
pub const SEALED: [&str; 3] = ["client_information", "tokens", "discovery_state"];

/// Runs its queries in the application's context, captured when it's
/// made: the MCP client saves refreshed tokens from its own tasks.
pub struct SqliteCredentials {
    pub context: Context,
    pub vault: Arc<Vault>,
}

#[derive(db::FromRow)]
struct Row {
    redirect_uri: Option<String>,
    client_information: Option<Vec<u8>>,
    tokens: Option<Vec<u8>>,
    discovery_state: Option<Vec<u8>>,
}

fn failed(error: impl std::fmt::Display) -> StoreError {
    // Never the record itself: it holds tokens.
    StoreError(error.to_string())
}

/// Opens and parses one column. A value that won't open, or isn't JSON,
/// reads as absent, as unreadable JSON did in TypeScript: the server signs
/// in again.
fn open(vault: &Vault, server_id: &str, column: &str, sealed: Option<Vec<u8>>) -> Option<Value> {
    let sealed = sealed?;
    let text = match vault.open_field(TABLE, server_id, column, &sealed) {
        Ok(text) => text,
        Err(error) => {
            tracing::warn!(server_id, column, %error, "could not open saved MCP credentials");
            return None;
        }
    };
    serde_json::from_str(&text)
        .ok()
        .filter(|value: &Value| !value.is_null())
}

/// Seals one column's JSON, or `None` for an absent value.
pub fn seal(
    vault: &Vault,
    server_id: &str,
    column: &str,
    value: Option<&Value>,
) -> Result<Option<Vec<u8>>, StoreError> {
    value
        .map(|value| vault.seal_field(TABLE, server_id, column, &value.to_string()))
        .transpose()
        .map_err(failed)
}

#[async_trait::async_trait]
impl CredentialStore for SqliteCredentials {
    async fn load(&self, server_id: &str) -> Result<Option<CredentialRecord>, StoreError> {
        let vault = Arc::clone(&self.vault);
        self.context.clone().scope(load(vault, server_id)).await
    }

    async fn save(&self, server_id: &str, record: &CredentialRecord) -> Result<(), StoreError> {
        // Sealed before the query is built, so plaintext never reaches SQL.
        let sealed = Sealed {
            client_information: seal(
                &self.vault,
                server_id,
                "client_information",
                record.client_information.as_ref(),
            )?,
            tokens: seal(&self.vault, server_id, "tokens", record.tokens.as_ref())?,
            discovery_state: seal(
                &self.vault,
                server_id,
                "discovery_state",
                record.discovery_state.as_ref(),
            )?,
        };
        self.context
            .clone()
            .scope(save(server_id, record.redirect_uri.as_deref(), sealed))
            .await
    }

    async fn clear(&self, server_id: &str) -> Result<(), StoreError> {
        self.context.clone().scope(clear(server_id)).await
    }
}

async fn load(vault: Arc<Vault>, server_id: &str) -> Result<Option<CredentialRecord>, StoreError> {
    let row = db::connection(APP_READ)
        .map_err(failed)?
        .query(
            "select redirect_uri, client_information, tokens, discovery_state
                 from mcp_server_credentials where server_id = ?",
        )
        .bind(server_id)
        .select_one_as::<Row>()
        .await
        .map_err(failed)?;
    Ok(row.map(|row| CredentialRecord {
        redirect_uri: row.redirect_uri,
        client_information: open(
            &vault,
            server_id,
            "client_information",
            row.client_information,
        ),
        tokens: open(&vault, server_id, "tokens", row.tokens),
        discovery_state: open(&vault, server_id, "discovery_state", row.discovery_state),
    }))
}

struct Sealed {
    client_information: Option<Vec<u8>>,
    tokens: Option<Vec<u8>>,
    discovery_state: Option<Vec<u8>>,
}

async fn save(
    server_id: &str,
    redirect_uri: Option<&str>,
    sealed: Sealed,
) -> Result<(), StoreError> {
    // A server deleted meanwhile has no row to keep credentials for.
    db::connection(APP)
        .map_err(failed)?
        .query(
            "insert into mcp_server_credentials
               (server_id, redirect_uri, client_information, tokens, discovery_state, updated_at)
             select ?1, ?2, ?3, ?4, ?5, ?6 where exists (select 1 from mcp_servers where id = ?1)
             on conflict(server_id) do update set redirect_uri = excluded.redirect_uri,
               client_information = excluded.client_information, tokens = excluded.tokens,
               discovery_state = excluded.discovery_state, updated_at = excluded.updated_at",
        )
        .bind(server_id)
        .bind(redirect_uri)
        .bind(sealed.client_information)
        .bind(sealed.tokens)
        .bind(sealed.discovery_state)
        .bind(crate::time::now_iso())
        .statement()
        .await
        .map_err(failed)?;
    Ok(())
}

async fn clear(server_id: &str) -> Result<(), StoreError> {
    db::connection(APP)
        .map_err(failed)?
        .query("delete from mcp_server_credentials where server_id = ?")
        .bind(server_id)
        .statement()
        .await
        .map_err(failed)?;
    Ok(())
}
