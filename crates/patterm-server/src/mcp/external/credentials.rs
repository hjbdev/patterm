//! `mcp_server_credentials` behind the MCP client's [`CredentialStore`].
//! Columns hold the JSON the TypeScript server wrote; they're read and
//! written as JSON text, unchanged in shape.

use laravel::context::Context;
use laravel::db;
use patterm_mcp_client::{CredentialRecord, CredentialStore, StoreError};
use serde_json::Value;

use crate::database::{APP, APP_READ};

/// Runs its queries in the application's context, captured when it's
/// made: the MCP client saves refreshed tokens from its own tasks.
pub struct SqliteCredentials(pub Context);

#[derive(db::FromRow)]
struct Row {
    redirect_uri: Option<String>,
    client_information: Option<String>,
    tokens: Option<String>,
    discovery_state: Option<String>,
}

fn failed(error: impl std::fmt::Display) -> StoreError {
    // Never the record itself: it holds tokens.
    StoreError(error.to_string())
}

/// A column TypeScript wrote. Unreadable JSON reads as absent, as it did.
fn parse(text: Option<String>) -> Option<Value> {
    text.and_then(|text| serde_json::from_str(&text).ok())
        .filter(|value: &Value| !value.is_null())
}

fn text(value: Option<&Value>) -> Option<String> {
    value.map(Value::to_string)
}

#[async_trait::async_trait]
impl CredentialStore for SqliteCredentials {
    async fn load(&self, server_id: &str) -> Result<Option<CredentialRecord>, StoreError> {
        self.0.clone().scope(load(server_id)).await
    }

    async fn save(&self, server_id: &str, record: &CredentialRecord) -> Result<(), StoreError> {
        self.0.clone().scope(save(server_id, record)).await
    }

    async fn clear(&self, server_id: &str) -> Result<(), StoreError> {
        self.0.clone().scope(clear(server_id)).await
    }
}

async fn load(server_id: &str) -> Result<Option<CredentialRecord>, StoreError> {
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
        client_information: parse(row.client_information),
        tokens: parse(row.tokens),
        discovery_state: parse(row.discovery_state),
    }))
}

async fn save(server_id: &str, record: &CredentialRecord) -> Result<(), StoreError> {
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
            .bind(&record.redirect_uri)
            .bind(text(record.client_information.as_ref()))
            .bind(text(record.tokens.as_ref()))
            .bind(text(record.discovery_state.as_ref()))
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
