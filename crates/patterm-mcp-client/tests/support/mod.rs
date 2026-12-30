//! An in-process MCP resource server and authorization server on
//! 127.0.0.1, with synthetic clients, codes and tokens only.

#![allow(dead_code, clippy::unwrap_used)]

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use patterm_mcp_client::{
    Auth, CredentialRecord, CredentialStore, Delivery, ServerConfig, ServerSource, StoreError,
    Transport,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

pub const CIMD_URL: &str = "https://patterm-test.invalid/oauth/client-metadata.json";
pub const PUBLIC_ORIGIN: &str = "https://patterm-test.invalid";
pub const SERVER_ID: &str = "srv";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dcr {
    Accept,
    Reject,
    /// No registration endpoint in the metadata.
    Unavailable,
    /// A registration endpoint nothing listens on.
    Unreachable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshMode {
    /// New access and refresh tokens.
    Rotate,
    /// A new access token without a refresh token.
    OmitRefreshToken,
    InvalidGrant,
    ServerError,
}

pub struct Config {
    pub dcr: Dcr,
    pub cimd: bool,
    pub rfc8414_missing: bool,
    pub challenge_scope: &'static str,
    pub resource_scopes: Vec<&'static str>,
    pub auth_methods: Option<Vec<&'static str>>,
    pub refresh: RefreshMode,
    pub refresh_delay: Duration,
    pub expires_in: i64,
    /// A refused bearer gets a 401 without `WWW-Authenticate`.
    pub bare_401: bool,
    /// Requests with a session after `initialize` get 404.
    pub expire_sessions: bool,
    /// `tools/call` returns more than the response cap.
    pub oversized: bool,
    /// How long `tools/call` takes to answer.
    pub call_delay: Duration,
    /// Advertise `capabilities.extensions["io.modelcontextprotocol/events"] = {}`
    /// in `initialize` and serve `events/list` + `events/poll`.
    pub events_extension: bool,
    /// `nextPollMs` returned by `events/poll`.
    pub next_poll_ms: u64,
    /// Number of initial `events/list` calls that return a transient JSON-RPC error.
    pub fail_events_list_times: usize,
    /// Advertise `capabilities.extensions["io.modelcontextprotocol/ui"]` and
    /// expose MCP Apps tools and `ui://` resources.
    pub ui_extension: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            dcr: Dcr::Accept,
            cimd: false,
            rfc8414_missing: false,
            challenge_scope: "read write",
            resource_scopes: vec!["read", "write"],
            auth_methods: None,
            refresh: RefreshMode::Rotate,
            refresh_delay: Duration::ZERO,
            expires_in: 3600,
            bare_401: false,
            expire_sessions: false,
            oversized: false,
            call_delay: Duration::ZERO,
            events_extension: false,
            next_poll_ms: 15,
            fail_events_list_times: 0,
            ui_extension: false,
        }
    }
}

#[derive(Default)]
pub struct Evidence {
    pub registrations: Vec<Value>,
    pub authorise: Vec<HashMap<String, String>>,
    /// Each token request's form and `Authorization` header.
    pub token_requests: Vec<(HashMap<String, String>, Option<String>)>,
    pub refreshes: usize,
    pub exchanges: usize,
    pub initialises: usize,
    pub initialize_capabilities: Vec<Value>,
    pub events_supported: bool,
    pub events_lists: usize,
    pub events_polls: Vec<Value>,
    pub events_poll_mcp_names: Vec<Option<String>>,
    pub calls: usize,
    /// `tools/call` requests received, before [`Config::call_delay`].
    pub calls_started: usize,
    pub lists: usize,
    pub rejected_bearers: usize,
    pub unauthenticated: usize,
}

pub struct MockState {
    pub config: Config,
    pub evidence: Evidence,
    pub access: String,
    pub refresh: String,
    pub event_log: Vec<Value>,
    issued: usize,
    challenge: Option<String>,
}

#[derive(Clone)]
pub struct Mock {
    pub base: String,
    pub state: Arc<Mutex<MockState>>,
}

impl Mock {
    pub async fn start(config: Config) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let mock = Self {
            base,
            state: Arc::new(Mutex::new(MockState {
                config,
                evidence: Evidence::default(),
                access: "at-old".to_owned(),
                refresh: "rt-old".to_owned(),
                event_log: Vec::new(),
                issued: 0,
                challenge: None,
            })),
        };
        let app = Router::new().fallback(handle).with_state(mock.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        mock
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut MockState) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }

    pub fn push_event(&self, event_id: &str, name: &str, data: Value) {
        self.with(|state| {
            let next = state.event_log.len() + 1;
            state.event_log.push(json!({
                "eventId": event_id,
                "name": name,
                "timestamp": "2026-12-17T22:15:00.000Z",
                "data": data,
                "cursor": format!("c{next}"),
            }));
        });
    }

    pub fn mcp_url(&self) -> String {
        format!("{}/mcp", self.base)
    }

    pub fn issuer(&self) -> String {
        format!("{}/as", self.base)
    }

    fn metadata(&self, state: &MockState) -> Value {
        let base = &self.base;
        let mut metadata = json!({
            "issuer": format!("{base}/as"),
            "authorization_endpoint": format!("{base}/as/authorize"),
            "token_endpoint": format!("{base}/as/token"),
            "response_types_supported": ["code"],
            "code_challenge_methods_supported": ["S256"],
            "scopes_supported": ["read", "write", "offline_access"],
            "client_id_metadata_document_supported": state.config.cimd,
            "authorization_response_iss_parameter_supported": true,
        });
        match state.config.dcr {
            Dcr::Accept | Dcr::Reject => {
                metadata["registration_endpoint"] = json!(format!("{base}/as/register"));
            }
            Dcr::Unreachable => {
                metadata["registration_endpoint"] = json!("http://127.0.0.1:9/register");
            }
            Dcr::Unavailable => {}
        }
        if let Some(methods) = &state.config.auth_methods {
            metadata["token_endpoint_auth_methods_supported"] = json!(methods);
        }
        metadata
    }

    /// A signed-in row as the TypeScript server writes it.
    pub fn ts_row(&self, now_ms: i64) -> CredentialRecord {
        let base = &self.base;
        let state = self.state.lock().unwrap();
        CredentialRecord {
            redirect_uri: Some("http://127.0.0.1:47999/callback".to_owned()),
            client_information: Some(json!({
                "redirect_uris": ["http://127.0.0.1:47999/callback"],
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "client_name": "Patterm",
                "client_id": "dcr-client",
                "client_id_issued_at": 1_764_000_000,
                "issuer": format!("{base}/as"),
            })),
            tokens: Some(json!({
                "access_token": state.access,
                "token_type": "Bearer",
                "expires_in": 3600,
                "refresh_token": state.refresh,
                "scope": "read write offline_access",
                "issuer": format!("{base}/as"),
                "expires_at": now_ms + 3_600_000,
            })),
            discovery_state: Some(json!({
                "authorizationServerUrl": format!("{base}/as"),
                "resourceMetadataUrl": format!("{base}/prm"),
                "resourceMetadata": {
                    "resource": format!("{base}/mcp"),
                    "authorization_servers": [format!("{base}/as")],
                    "scopes_supported": ["read", "write"],
                },
                "authorizationServerMetadata": self.metadata(&state),
            })),
        }
    }
}

fn json_response(status: StatusCode, value: &Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        value.to_string(),
    )
        .into_response()
}

fn form(body: &[u8]) -> HashMap<String, String> {
    url::form_urlencoded::parse(body).into_owned().collect()
}

async fn handle(
    State(mock): State<Mock>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_owned();
    let query: HashMap<String, String> = uri
        .query()
        .map(|query| form(query.as_bytes()))
        .unwrap_or_default();
    let base = mock.base.clone();
    match path.as_str() {
        "/mcp" => mcp(&mock, &method, &headers, &body).await,
        "/prm" | "/.well-known/oauth-protected-resource/mcp" => {
            let scopes = mock.with(|state| state.config.resource_scopes.clone());
            json_response(
                StatusCode::OK,
                &json!({
                    "resource": format!("{base}/mcp"),
                    "authorization_servers": [format!("{base}/as")],
                    "scopes_supported": scopes,
                }),
            )
        }
        "/.well-known/oauth-authorization-server/as" => {
            let state = mock.state.lock().unwrap();
            if state.config.rfc8414_missing {
                return StatusCode::NOT_FOUND.into_response();
            }
            json_response(StatusCode::OK, &mock.metadata(&state))
        }
        "/.well-known/openid-configuration/as" => {
            let state = mock.state.lock().unwrap();
            json_response(StatusCode::OK, &mock.metadata(&state))
        }
        "/as/register" => {
            let registration: Value = serde_json::from_slice(&body).unwrap();
            let mut state = mock.state.lock().unwrap();
            state.evidence.registrations.push(registration.clone());
            if state.config.dcr == Dcr::Reject {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": "invalid_redirect_uri" }),
                );
            }
            json_response(
                StatusCode::CREATED,
                &json!({
                    "client_id": "dcr-client",
                    "redirect_uris": registration["redirect_uris"],
                    "token_endpoint_auth_method": "none",
                    "grant_types": registration["grant_types"],
                    "response_types": ["code"],
                    "client_name": "Patterm",
                    "client_id_issued_at": 1_764_000_000,
                    "registration_access_token": "synthetic-extra",
                }),
            )
        }
        "/as/authorize" => {
            let mut state = mock.state.lock().unwrap();
            state.evidence.authorise.push(query.clone());
            state.challenge = query.get("code_challenge").cloned();
            let mut location = url::Url::parse(&query["redirect_uri"]).unwrap();
            location
                .query_pairs_mut()
                .append_pair("code", "code-1")
                .append_pair("state", &query["state"])
                .append_pair("iss", &format!("{base}/as"));
            (
                StatusCode::FOUND,
                [(header::LOCATION, location.to_string())],
            )
                .into_response()
        }
        "/as/token" => token(&mock, &headers, &body).await,
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn token(mock: &Mock, headers: &HeaderMap, body: &[u8]) -> Response {
    let form = form(body);
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let (delay, mode) = {
        let mut state = mock.state.lock().unwrap();
        state
            .evidence
            .token_requests
            .push((form.clone(), authorization));
        (state.config.refresh_delay, state.config.refresh)
    };
    if form.get("grant_type").map(String::as_str) == Some("refresh_token") {
        tokio::time::sleep(delay).await;
        let mut state = mock.state.lock().unwrap();
        state.evidence.refreshes += 1;
        if form.get("refresh_token") != Some(&state.refresh) {
            return json_response(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "invalid_grant" }),
            );
        }
        match mode {
            RefreshMode::InvalidGrant => {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": "invalid_grant" }),
                );
            }
            RefreshMode::ServerError => {
                return (StatusCode::INTERNAL_SERVER_ERROR, "upstream unavailable").into_response();
            }
            RefreshMode::Rotate | RefreshMode::OmitRefreshToken => {}
        }
        state.issued += 1;
        state.access = format!("at-{}", state.issued);
        let mut reply = json!({
            "access_token": state.access,
            "token_type": "Bearer",
            "expires_in": state.config.expires_in,
        });
        if mode == RefreshMode::Rotate {
            state.refresh = format!("rt-{}", state.issued);
            reply["refresh_token"] = json!(state.refresh);
        }
        return json_response(StatusCode::OK, &reply);
    }
    let mut state = mock.state.lock().unwrap();
    let verifier = form.get("code_verifier").cloned().unwrap_or_default();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    if form.get("code").map(String::as_str) != Some("code-1")
        || state.challenge.as_deref() != Some(challenge.as_str())
    {
        return json_response(
            StatusCode::BAD_REQUEST,
            &json!({ "error": "invalid_grant" }),
        );
    }
    state.evidence.exchanges += 1;
    state.issued += 1;
    state.access = format!("at-{}", state.issued);
    state.refresh = format!("rt-{}", state.issued);
    json_response(
        StatusCode::OK,
        &json!({
            "access_token": state.access,
            "token_type": "Bearer",
            "expires_in": state.config.expires_in,
            "refresh_token": state.refresh,
            "scope": "read write offline_access",
            "vendor_extra": "dropped",
        }),
    )
}

async fn mcp(mock: &Mock, method: &Method, headers: &HeaderMap, body: &[u8]) -> Response {
    if body.windows(12).any(|window| window == b"\"tools/call\"") {
        let delay = {
            let mut state = mock.state.lock().unwrap();
            state.evidence.calls_started += 1;
            state.config.call_delay
        };
        tokio::time::sleep(delay).await;
    }
    let base = mock.base.clone();
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::to_owned);
    let mut state = mock.state.lock().unwrap();
    let challenge = format!(
        "Bearer resource_metadata=\"{base}/prm\", scope=\"{}\"",
        state.config.challenge_scope
    );
    let Some(bearer) = bearer else {
        state.evidence.unauthenticated += 1;
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, challenge)],
        )
            .into_response();
    };
    if bearer != state.access {
        // Counted for requests only: rmcp's background GET stream may also
        // present a revoked token, depending on when it's scheduled.
        if *method == Method::POST {
            state.evidence.rejected_bearers += 1;
        }
        if state.config.bare_401 {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        return (
            StatusCode::UNAUTHORIZED,
            [(
                header::WWW_AUTHENTICATE,
                "Bearer error=\"invalid_token\"".to_owned(),
            )],
        )
            .into_response();
    }
    if headers
        .get("x-static")
        .and_then(|value| value.to_str().ok())
        != Some("1")
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match *method {
        Method::GET => return StatusCode::METHOD_NOT_ALLOWED.into_response(),
        Method::DELETE => return StatusCode::NO_CONTENT.into_response(),
        _ => {}
    }
    let message: Value = serde_json::from_slice(body).unwrap();
    let has_session = headers.contains_key("mcp-session-id");
    let id = message.get("id").cloned();
    let reply = |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
    match message["method"].as_str().unwrap_or_default() {
        "initialize" => {
            state.evidence.initialises += 1;
            let client_caps = message
                .get("params")
                .and_then(|params| params.get("capabilities"))
                .cloned()
                .unwrap_or(Value::Null);
            if client_caps
                .get("extensions")
                .and_then(|ext| ext.get("io.modelcontextprotocol/events"))
                .is_some_and(|val| !val.is_null())
            {
                state.evidence.events_supported = true;
            }
            state.evidence.initialize_capabilities.push(client_caps);
            let mut capabilities = json!({ "tools": { "listChanged": true } });
            let mut extensions = serde_json::Map::new();
            if state.config.events_extension {
                extensions.insert("io.modelcontextprotocol/events".into(), json!({}));
            }
            if state.config.ui_extension {
                extensions.insert(
                    "io.modelcontextprotocol/ui".into(),
                    json!({ "mimeTypes": ["text/html;profile=mcp-app"] }),
                );
                capabilities["resources"] = json!({});
            }
            if !extensions.is_empty() {
                capabilities["extensions"] = Value::Object(extensions);
            }
            let result = reply(json!({
                "protocolVersion": "2025-11-25",
                "serverInfo": { "name": "mock", "version": "1" },
                "capabilities": capabilities,
            }));
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "application/json"),
                    (
                        header::HeaderName::from_static("mcp-session-id"),
                        "session-1",
                    ),
                ],
                result.to_string(),
            )
                .into_response()
        }
        "events/list" => {
            state.evidence.events_supported = true;
            state.evidence.events_lists += 1;
            if !state.config.events_extension {
                return json_response(
                    StatusCode::OK,
                    &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "not found" } }),
                );
            }
            if state.evidence.events_lists <= state.config.fail_events_list_times {
                return json_response(
                    StatusCode::OK,
                    &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "temporary upstream error" } }),
                );
            }
            json_response(
                StatusCode::OK,
                &reply(json!({
                    "events": [{
                        "name": "issue.mentioned",
                        "inputSchema": { "type": "object" },
                        "payloadSchema": { "type": "object" },
                        "delivery": ["poll", "push"],
                    }],
                    "cacheScope": "session",
                    "ttlMs": 60000,
                    "resultType": "complete",
                })),
            )
        }
        "events/poll" => {
            state.evidence.events_supported = true;
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            state.evidence.events_polls.push(params.clone());
            state.evidence.events_poll_mcp_names.push(
                headers
                    .get("mcp-name")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned),
            );
            if !state.config.events_extension {
                return json_response(
                    StatusCode::OK,
                    &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "not found" } }),
                );
            }
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let max_events = params
                .get("maxEvents")
                .and_then(Value::as_u64)
                .unwrap_or(50) as usize;
            let cursor = params.get("cursor").and_then(Value::as_str);
            let Some(cursor) = cursor else {
                let watermark = format!("c{}", state.event_log.len());
                return json_response(
                    StatusCode::OK,
                    &reply(json!({
                        "events": [],
                        "cursor": watermark,
                        "truncated": false,
                        "hasMore": false,
                        "nextPollMs": state.config.next_poll_ms,
                        "resultType": "complete",
                    })),
                );
            };
            let start = cursor
                .strip_prefix('c')
                .and_then(|digits| digits.parse::<usize>().ok())
                .unwrap_or(0);
            let mut matched = Vec::new();
            let mut end = start;
            for (idx, item) in state.event_log.iter().enumerate().skip(start) {
                end = idx + 1;
                if item.get("name").and_then(Value::as_str) == Some(name) {
                    matched.push(item.clone());
                    if matched.len() >= max_events {
                        break;
                    }
                }
            }
            let has_more = end < state.event_log.len();
            json_response(
                StatusCode::OK,
                &reply(json!({
                    "events": matched,
                    "cursor": format!("c{end}"),
                    "truncated": false,
                    "hasMore": has_more,
                    "nextPollMs": state.config.next_poll_ms,
                    "resultType": "complete",
                })),
            )
        }
        method if method.starts_with("notifications/") => StatusCode::ACCEPTED.into_response(),
        "tools/list" => {
            state.evidence.lists += 1;
            let mut tools = vec![json!({
                "name": "echo",
                "description": "Echoes",
                "inputSchema": { "type": "object" },
                "annotations": { "readOnlyHint": true, "title": "Echo" },
            })];
            if state.config.ui_extension {
                tools.push(json!({
                    "name": "dashboard",
                    "description": "Shows an interactive dashboard",
                    "inputSchema": { "type": "object" },
                    "annotations": { "readOnlyHint": true },
                    "_meta": {
                        "ui": {
                            "resourceUri": "ui://mock/dashboard",
                            "visibility": ["model", "app"]
                        }
                    }
                }));
                tools.push(json!({
                    "name": "refresh_row",
                    "description": "App-only refresh helper",
                    "inputSchema": { "type": "object" },
                    "annotations": { "readOnlyHint": true },
                    "_meta": {
                        "ui": {
                            "visibility": ["app"]
                        }
                    }
                }));
                tools.push(json!({
                    "name": "legacy_widget",
                    "description": "Uses legacy ui/resourceUri",
                    "inputSchema": { "type": "object" },
                    "annotations": { "readOnlyHint": true },
                    "_meta": {
                        "ui/resourceUri": "ui://mock/legacy"
                    }
                }));
            }
            json_response(StatusCode::OK, &reply(json!({ "tools": tools })))
        }
        "resources/read" => {
            let uri = message
                .get("params")
                .and_then(|p| p.get("uri"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            if uri == "ui://mock/dashboard" {
                json_response(
                    StatusCode::OK,
                    &reply(json!({
                        "contents": [{
                            "uri": uri,
                            "mimeType": "text/html;profile=mcp-app",
                            "text": "<!doctype html><html><body><h1>Dashboard</h1></body></html>",
                            "_meta": {
                                "ui": {
                                    "csp": {
                                        "connectDomains": ["https://api.example.com"],
                                        "resourceDomains": ["https://cdn.example.com"]
                                    },
                                    "permissions": { "clipboardWrite": {} },
                                    "prefersBorder": true
                                }
                            }
                        }]
                    })),
                )
            } else if uri == "ui://mock/bad-mime" {
                json_response(
                    StatusCode::OK,
                    &reply(json!({
                        "contents": [{
                            "uri": uri,
                            "mimeType": "text/html",
                            "text": "<h1>Plain HTML</h1>"
                        }]
                    })),
                )
            } else {
                json_response(
                    StatusCode::OK,
                    &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32002, "message": "not found" } }),
                )
            }
        }
        "tools/call" => {
            state.evidence.calls += 1;
            if state.config.expire_sessions && has_session {
                return StatusCode::NOT_FOUND.into_response();
            }
            if state.config.oversized {
                let text = "x".repeat(17 * 1024 * 1024);
                return json_response(
                    StatusCode::OK,
                    &reply(json!({ "content": [{ "type": "text", "text": text }] })),
                );
            }
            json_response(
                StatusCode::OK,
                &reply(json!({ "content": [{ "type": "text", "text": "{\"ok\": true}" }] })),
            )
        }
        _ => json_response(
            StatusCode::OK,
            &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "not found" } }),
        ),
    }
}

// --- Patterm's side ----------------------------------------------------------

#[derive(Default)]
pub struct MemoryStore {
    pub rows: Mutex<HashMap<String, CredentialRecord>>,
}

impl MemoryStore {
    pub fn get(&self) -> CredentialRecord {
        self.rows
            .lock()
            .unwrap()
            .get(SERVER_ID)
            .cloned()
            .unwrap_or_default()
    }

    pub fn put(&self, record: CredentialRecord) {
        self.rows
            .lock()
            .unwrap()
            .insert(SERVER_ID.to_owned(), record);
    }
}

#[async_trait::async_trait]
impl CredentialStore for MemoryStore {
    async fn load(&self, server_id: &str) -> Result<Option<CredentialRecord>, StoreError> {
        Ok(self.rows.lock().unwrap().get(server_id).cloned())
    }
    async fn save(&self, server_id: &str, record: &CredentialRecord) -> Result<(), StoreError> {
        self.rows
            .lock()
            .unwrap()
            .insert(server_id.to_owned(), record.clone());
        Ok(())
    }
    async fn clear(&self, server_id: &str) -> Result<(), StoreError> {
        self.rows.lock().unwrap().remove(server_id);
        Ok(())
    }
}

pub struct Servers(pub Mutex<HashMap<String, ServerConfig>>);

#[async_trait::async_trait]
impl ServerSource for Servers {
    async fn server(&self, id: &str) -> Option<ServerConfig> {
        self.0.lock().unwrap().get(id).cloned()
    }
}

pub fn oauth_server(mock: &Mock, client: Option<(&str, Option<&str>)>) -> ServerConfig {
    ServerConfig {
        id: SERVER_ID.to_owned(),
        name: "Mock".to_owned(),
        transport: Transport::Http {
            url: mock.mcp_url(),
            headers: BTreeMap::from([("X-Static".to_owned(), "1".to_owned())]),
            auth: Auth::Oauth {
                client_id: client.map(|(id, _)| id.to_owned()),
                client_secret: client.and_then(|(_, secret)| secret.map(str::to_owned)),
                scopes: None,
            },
        },
        enabled: true,
        delivery: Delivery::Codemode,
    }
}

pub fn servers(server: ServerConfig) -> Arc<Servers> {
    Arc::new(Servers(Mutex::new(HashMap::from([(
        server.id.clone(),
        server,
    )]))))
}

/// A clock tests move by hand, in Unix milliseconds.
#[derive(Clone)]
pub struct TestClock(pub Arc<AtomicI64>);

impl TestClock {
    pub fn new() -> Self {
        Self(Arc::new(AtomicI64::new(1_800_000_000_000)))
    }
    pub fn now(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
    pub fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
    pub fn clock(&self) -> patterm_mcp_client::Clock {
        let time = self.0.clone();
        Arc::new(move || time.load(Ordering::SeqCst))
    }
}

/// Follows the authorization URL like a browser and returns where the
/// server sends it.
pub async fn authorise(url: &str) -> String {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .unwrap();
    let response = http.get(url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::FOUND);
    response.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned()
}

pub fn query(url: &str) -> HashMap<String, String> {
    url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}
