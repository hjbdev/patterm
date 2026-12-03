use std::{collections::BTreeMap, path::PathBuf};

use rmcp::transport::auth::{
    AuthorizationMetadata, ClientRegistrationResponse, OAuthTokenResponse, StoredCredentials,
};
use rusqlite::{Connection, OpenFlags, Row};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

type StringMap = BTreeMap<String, String>;

// These types are deliberately private and have no Debug implementation.
// Never propagate a DB or decoding error with the underlying input attached.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
enum Transport {
    #[serde(rename = "http")]
    Http,
    #[serde(rename = "stdio")]
    Stdio,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Auth {
    None,
    OAuth,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Delivery {
    Codemode,
    Direct,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct Server {
    id: String,
    name: String,
    transport: Transport,
    auth: Auth,
    delivery: Delivery,
    command: Option<String>,
    args: Vec<String>,
    env: StringMap,
    url: Option<String>,
    headers: StringMap,
    oauth_client_id: Option<String>,
    oauth_client_secret: Option<String>,
    oauth_scopes: Option<String>,
    harnesses: Vec<String>,
    enabled: bool,
    created_at: String,
    updated_at: String,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct Registration {
    client_id: String,
    issuer: Option<String>,
    client_secret: Option<String>,
    client_name: Option<String>,
    redirect_uris: Option<Vec<String>>,
    token_endpoint_auth_method: Option<String>,
    grant_types: Option<Vec<String>>,
    response_types: Option<Vec<String>>,
    scope: Option<String>,
    application_type: Option<String>,
    client_id_issued_at: Option<u64>,
    client_secret_expires_at: Option<u64>,
    registration_access_token: Option<String>,
    registration_client_uri: Option<String>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct Token {
    access_token: String,
    issuer: Option<String>,
    token_type: String,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
    expires_at: Option<u64>,
    scope: Option<String>,
    id_token: Option<String>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
struct Discovery {
    authorization_server_url: String,
    authorization_server_metadata: Option<AuthorizationMetadata>,
    resource_metadata: Option<ProtectedResource>,
    resource_metadata_url: Option<String>,
}
#[derive(Deserialize)]
#[allow(dead_code)]
struct ProtectedResource {
    resource: String,
    authorization_servers: Option<Vec<String>>,
    scopes_supported: Option<Vec<String>>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

const REGISTRATION_FIELDS: &str = "client_id issuer client_secret client_name redirect_uris token_endpoint_auth_method grant_types response_types scope application_type client_id_issued_at client_secret_expires_at registration_access_token registration_client_uri";
const TOKEN_FIELDS: &str =
    "access_token issuer token_type refresh_token expires_in expires_at scope id_token";
const DISCOVERY_FIELDS: &str =
    "authorizationServerUrl authorizationServerMetadata resourceMetadata resourceMetadataUrl";

fn decode_shape<T: DeserializeOwned>(
    raw: Option<&str>,
    fields: &str,
    counts: &mut BTreeMap<String, usize>,
    error: &'static str,
) -> Result<Option<T>, &'static str> {
    let Some(raw) = raw else {
        *counts.entry("SQL NULL".to_owned()).or_default() += 1;
        return Ok(None);
    };
    let value: Value = serde_json::from_str(raw).map_err(|_| error)?;
    let object = value.as_object().ok_or(error)?;
    let present = fields
        .split_whitespace()
        .filter(|key| object.contains_key(*key))
        .collect::<Vec<_>>();
    let unknown = object.len() - present.len();
    let shape = format!("{} (other fields {unknown})", present.join(" "));
    let typed = serde_json::from_str(raw).map_err(|_| error)?;
    *counts.entry(shape).or_default() += 1;
    Ok(Some(typed))
}

fn column<T: rusqlite::types::FromSql>(row: &Row, index: usize) -> Result<T, &'static str> {
    row.get(index).map_err(|_| "invalid SQLite column type")
}

pub fn inspect() -> Result<(), &'static str> {
    let path = PathBuf::from(std::env::var_os("HOME").ok_or("HOME unavailable")?)
        .join(".local/share/patterm-rust-spikes/app.db");
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    let uri = format!(
        "file:{}?mode=ro",
        path.to_str().ok_or("invalid snapshot path")?
    );
    let db =
        Connection::open_with_flags(uri, flags).map_err(|_| "could not open snapshot read-only")?;
    let mut servers = db.prepare("select json_object(
        'id', id, 'name', name, 'transport', transport, 'auth', auth, 'delivery', delivery,
        'command', command, 'args', json(args), 'env', json(env), 'url', url, 'headers', json(headers),
        'oauth_client_id', oauth_client_id, 'oauth_client_secret', oauth_client_secret, 'oauth_scopes', oauth_scopes,
        'harnesses', json(harnesses), 'enabled', json(case enabled when 1 then 'true' when 0 then 'false' else 'null' end),
        'created_at', created_at, 'updated_at', updated_at) from mcp_servers")
        .map_err(|_| "cannot prepare server scan")?;
    let mut server_rows = servers.query([]).map_err(|_| "cannot query servers")?;
    let mut server_counts = BTreeMap::new();
    let mut field_counts = BTreeMap::new();
    while let Some(row) = server_rows.next().map_err(|_| "cannot read server row")? {
        let raw: String = column(row, 0)?;
        let server: Server = serde_json::from_str(&raw).map_err(|_| "invalid MCP server")?;
        let label = match (server.transport, server.auth) {
            (Transport::Http, Auth::None) => "http/none",
            (Transport::Http, Auth::OAuth) => "http/oauth",
            (Transport::Stdio, Auth::None) => "stdio/none",
            (Transport::Stdio, Auth::OAuth) => "stdio/oauth",
        };
        *server_counts.entry(label).or_insert(0) += 1;
        for (field, present) in [
            ("command", server.command.is_some()),
            ("nonempty args", !server.args.is_empty()),
            ("nonempty env", !server.env.is_empty()),
            ("url", server.url.is_some()),
            ("nonempty headers", !server.headers.is_empty()),
            ("oauth_client_id", server.oauth_client_id.is_some()),
            ("oauth_client_secret", server.oauth_client_secret.is_some()),
            ("oauth_scopes", server.oauth_scopes.is_some()),
        ] {
            *field_counts.entry(field).or_insert(0) += usize::from(present);
        }
    }
    drop(server_rows);
    println!("server shapes {server_counts:?}");
    println!("server optional field presence {field_counts:?}");

    let mut credentials = db
        .prepare(
            "select server_id, redirect_uri, client_information, tokens,
        discovery_state, updated_at from mcp_server_credentials",
        )
        .map_err(|_| "cannot prepare credential scan")?;
    let mut credential_rows = credentials
        .query([])
        .map_err(|_| "cannot query credentials")?;
    let (mut client_shapes, mut token_shapes, mut discovery_shapes) =
        (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    let mut converted = 0;
    let (mut rows, mut redirects, mut cimds, mut sdk_registrations, mut sdk_tokens) =
        (0, 0, 0, 0, 0);
    while let Some(row) = credential_rows
        .next()
        .map_err(|_| "cannot read credential row")?
    {
        let _: String = column(row, 0)?;
        let redirect: Option<String> = column(row, 1)?;
        let registration: Option<String> = column(row, 2)?;
        let token: Option<String> = column(row, 3)?;
        let discovery: Option<String> = column(row, 4)?;
        let _: String = column(row, 5)?;
        rows += 1;
        redirects += usize::from(redirect.is_some());
        let reg = decode_shape::<Registration>(
            registration.as_deref(),
            REGISTRATION_FIELDS,
            &mut client_shapes,
            "invalid client registration",
        )?;
        if let Some(reg) = &reg {
            cimds += usize::from(reg.client_id.starts_with("https://"));
        }
        let typed_token = decode_shape::<Token>(
            token.as_deref(),
            TOKEN_FIELDS,
            &mut token_shapes,
            "invalid OAuth token",
        )?;
        let typed_discovery = decode_shape::<Discovery>(
            discovery.as_deref(),
            DISCOVERY_FIELDS,
            &mut discovery_shapes,
            "invalid OAuth discovery state",
        )?;
        if let Some(raw) = registration {
            sdk_registrations +=
                usize::from(serde_json::from_str::<ClientRegistrationResponse>(&raw).is_ok());
        }
        if let Some(raw) = token {
            let sdk = serde_json::from_str::<OAuthTokenResponse>(&raw)
                .map_err(|_| "SDK token incompatible")?;
            sdk_tokens += 1;
            let (reg, typed_token, discovery) = reg
                .zip(typed_token)
                .zip(typed_discovery)
                .map(|((reg, token), discovery)| (reg, token, discovery))
                .ok_or("token lacks registration or discovery")?;
            let metadata = discovery
                .authorization_server_metadata
                .ok_or("token lacks AS metadata")?;
            if typed_token.issuer != reg.issuer || typed_token.issuer != metadata.issuer {
                return Err("stored issuer fields disagree");
            }
            let received_at = typed_token
                .expires_at
                .zip(typed_token.expires_in)
                .and_then(|(deadline_ms, lifetime_s)| {
                    deadline_ms.checked_sub(lifetime_s.checked_mul(1000)?)
                })
                .map(|millis| millis / 1000)
                .ok_or("cannot derive token receipt time")?;
            let scopes = typed_token
                .scope
                .as_deref()
                .unwrap_or("")
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            let _sdk_envelope =
                StoredCredentials::new(reg.client_id, Some(sdk), scopes, Some(received_at))
                    .with_issuer(typed_token.issuer);
            converted += 1;
        }
    }
    println!(
        "credential rows {rows}; redirect_uri present {redirects}; HTTPS client-ID shape {cimds}"
    );
    println!("client registration shapes {client_shapes:?}");
    println!("token shapes {token_shapes:?}");
    println!("discovery shapes {discovery_shapes:?}");
    println!(
        "direct SDK client registration parses {sdk_registrations}; direct SDK token parses {sdk_tokens}; offline SDK credential envelopes {converted}"
    );
    Ok(())
}
