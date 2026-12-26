//! Signing in to a remote server, ported from `McpOAuthService`. Patterm
//! is the OAuth client, so each server is signed in to once and every
//! harness reuses the token through [`Tokens`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value};
use tokio::sync::oneshot;
use url::Url;

use crate::error::Error;
use crate::tokens::{Core, OAuthServer, Tokens};
use crate::wire::{self, Challenge, Discovery, Object, RegistrationError, TokenError};

/// The browser server's route that receives sign-in redirects.
pub const CALLBACK_PATH: &str = "/oauth/mcp/callback";
/// Public HTTPS URL of Patterm's static Client ID Metadata Document
/// (SEP-991). Authorization servers fetch it to learn Patterm's name and
/// loopback redirects; no tokens pass through it.
pub const DEFAULT_CLIENT_METADATA_URL: &str = "https://patterm.com/oauth/client-metadata.json";
const SIGN_IN_TTL_MS: i64 = 10 * 60_000;

/// The metadata document URL from `PATTERM_MCP_OAUTH_CLIENT_METADATA_URL`:
/// unset or invalid means the default, `off` or `none` turns CIMD off.
pub fn client_metadata_url_from_env(value: Option<&str>) -> Option<String> {
    let value = value.map(str::trim).filter(|value| !value.is_empty());
    match value {
        None => Some(DEFAULT_CLIENT_METADATA_URL.to_owned()),
        Some(value) if value.eq_ignore_ascii_case("off") || value.eq_ignore_ascii_case("none") => {
            None
        }
        Some(value) if wire::is_https_url(value) => Some(value.to_owned()),
        Some(_) => {
            tracing::warn!(
                "PATTERM_MCP_OAUTH_CLIENT_METADATA_URL must be an HTTPS URL with a path; using the default"
            );
            Some(DEFAULT_CLIENT_METADATA_URL.to_owned())
        }
    }
}

#[derive(Clone, Debug)]
pub struct OAuthOptions {
    /// Browser-server origin. Its [`CALLBACK_PATH`] receives redirects.
    pub public_origin: Option<String>,
    /// Patterm's Client ID Metadata Document, or `None` to never use CIMD.
    pub client_metadata_url: Option<String>,
}

impl Default for OAuthOptions {
    fn default() -> Self {
        Self {
            public_origin: None,
            client_metadata_url: Some(DEFAULT_CLIENT_METADATA_URL.to_owned()),
        }
    }
}

/// Which redirect a sign-in uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    /// The browser server's callback when there is one, else loopback.
    Auto,
    /// A listener on 127.0.0.1, for the machine running Patterm.
    Loopback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInStart {
    pub server_id: String,
    pub authorization_url: String,
    pub redirect_uri: String,
    /// A loopback redirect only completes on its own on the machine running
    /// Patterm; elsewhere the browser shows an error and the address is
    /// pasted back.
    pub loopback: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingSignIn {
    pub authorization_url: String,
    pub redirect_uri: String,
    pub loopback: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInStatus {
    pub signed_in: bool,
    /// Unix milliseconds.
    pub expires_at: Option<i64>,
    pub pending: Option<PendingSignIn>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedIn {
    pub server_id: String,
    pub name: String,
}

/// The page a browser shows after a redirect lands on Patterm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallbackPage {
    pub status: u16,
    pub body: String,
}

struct Flow {
    server_id: String,
    redirect_uri: String,
    verifier: String,
    authorization_url: String,
    discovery: Discovery,
    expires_at: i64,
    /// Dropping it stops the loopback listener.
    _listener: Option<oneshot::Sender<()>>,
}

/// A flow being built by [`OAuth::start`], before it is published.
#[derive(Default)]
struct Draft {
    redirect_uri: String,
    discovery: Option<Discovery>,
    listener: Option<oneshot::Sender<()>>,
}

struct Inner {
    core: Arc<Core>,
    public_origin: Option<Url>,
    client_metadata_url: Option<String>,
    pending: Mutex<HashMap<String, Flow>>,
}

/// Sign-in for remote servers. Cheap to clone.
#[derive(Clone)]
pub struct OAuth {
    inner: Arc<Inner>,
}

enum StartError {
    Registration(RegistrationError),
    Failed(Error),
}

impl From<Error> for StartError {
    fn from(error: Error) -> Self {
        Self::Failed(error)
    }
}

impl OAuth {
    pub fn new(tokens: &Tokens, options: OAuthOptions) -> Result<Self, Error> {
        let client_metadata_url = options
            .client_metadata_url
            .map(|url| url.trim().to_owned())
            .filter(|url| !url.is_empty());
        if let Some(url) = &client_metadata_url
            && !wire::is_https_url(url)
        {
            return Err(Error::Config(
                "The client metadata URL must be an HTTPS URL with a path".to_owned(),
            ));
        }
        let public_origin = options
            .public_origin
            .map(|origin| {
                Url::parse(&origin)
                    .map_err(|_| Error::Config("The public origin is not a URL".to_owned()))
            })
            .transpose()?;
        Ok(Self {
            inner: Arc::new(Inner {
                core: tokens.core.clone(),
                public_origin,
                client_metadata_url,
                pending: Mutex::default(),
            }),
        })
    }

    fn core(&self) -> &Core {
        &self.inner.core
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, HashMap<String, Flow>> {
        self.inner
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn expire_pending(&self) {
        let now = self.core().now();
        self.pending().retain(|_, flow| flow.expires_at > now);
    }

    pub async fn status(&self, server_id: &str) -> Result<SignInStatus, Error> {
        self.expire_pending();
        let record = self.core().record(server_id).await?;
        let pending = self
            .pending()
            .values()
            .find(|flow| flow.server_id == server_id)
            .map(|flow| PendingSignIn {
                authorization_url: flow.authorization_url.clone(),
                redirect_uri: flow.redirect_uri.clone(),
                loopback: wire::is_loopback(&flow.redirect_uri),
            });
        Ok(SignInStatus {
            signed_in: record.signed_in(),
            expires_at: record.expires_at(),
            pending,
        })
    }

    /// Starts a sign-in and returns the address to open in a browser.
    pub async fn start(&self, server_id: &str, via: Via) -> Result<SignInStart, Error> {
        let server = self.core().oauth_server(server_id).await?;
        self.cancel(server_id);
        let state = wire::random_token(24);
        let mut draft = Draft::default();
        let origin = self
            .inner
            .public_origin
            .as_ref()
            .filter(|_| via == Via::Auto);
        match origin {
            Some(origin) => {
                draft.redirect_uri = origin
                    .join(CALLBACK_PATH)
                    .map_err(|_| Error::Config("The public origin is not a URL".to_owned()))?
                    .to_string();
            }
            None => self.listen_loopback(&server, &mut draft).await?,
        }
        // Only a 401 challenge's resource metadata pointer and scope are used.
        let challenge = wire::probe(&self.core().http, &server.url, &server.headers).await;
        let mut first = self
            .authorise(&server, &state, &mut draft, challenge.as_ref())
            .await;
        let fall_back = matches!(
            &first,
            Err(StartError::Registration(
                RegistrationError::Unavailable | RegistrationError::Rejected(_)
            ))
        ) && origin.is_some()
            && server.client_id.is_none()
            && !wire::supports_cimd_redirect(&draft.redirect_uri)
            && self.inner.client_metadata_url.is_some()
            && draft
                .discovery
                .as_ref()
                .is_some_and(Discovery::supports_cimd);
        if fall_back {
            // The browser origin can't register and isn't in Patterm's
            // metadata document, but loopback is: retry there with CIMD.
            tracing::info!(
                server_id,
                "MCP sign-in falling back to a loopback redirect for CIMD"
            );
            self.listen_loopback(&server, &mut draft).await?;
            first = self
                .authorise(&server, &state, &mut draft, challenge.as_ref())
                .await;
        }
        let (authorization_url, verifier) = first.map_err(|error| match error {
            StartError::Registration(RegistrationError::Unavailable) => Error::SignIn(format!(
                "{} does not allow automatic sign-in registration. Edit the server and enter a Client ID under Advanced, or set Authentication to None and pass an Authorization header.",
                server.name
            )),
            StartError::Registration(RegistrationError::Rejected(status)) => Error::SignIn(format!(
                "{} refused Patterm's sign-in registration (HTTP {status})",
                server.name
            )),
            StartError::Registration(RegistrationError::Failed(failure)) => {
                Error::SignIn(format!("Could not sign in to {}: {failure}", server.name))
            }
            StartError::Failed(error) => error,
        })?;
        let Some(discovery) = draft.discovery else {
            return Err(Error::SignIn(format!(
                "{} did not return a sign-in URL",
                server.name
            )));
        };
        let start = SignInStart {
            server_id: server.id.clone(),
            authorization_url: authorization_url.clone(),
            redirect_uri: draft.redirect_uri.clone(),
            loopback: wire::is_loopback(&draft.redirect_uri),
        };
        {
            let mut pending = self.pending();
            pending.retain(|_, flow| flow.server_id != server.id);
            pending.insert(
                state,
                Flow {
                    server_id: server.id.clone(),
                    redirect_uri: draft.redirect_uri,
                    verifier,
                    authorization_url,
                    discovery,
                    expires_at: self.core().now() + SIGN_IN_TTL_MS,
                    _listener: draft.listener,
                },
            );
        }
        self.core().changed(&server.id);
        Ok(start)
    }

    /// One pass of the SDK's `auth()` with forced reauthorisation: discovery,
    /// the client, scopes, then the authorisation URL. Returns it with the
    /// PKCE verifier.
    async fn authorise(
        &self,
        server: &OAuthServer,
        state: &str,
        draft: &mut Draft,
        challenge: Option<&Challenge>,
    ) -> Result<(String, String), StartError> {
        let core = self.core();
        let failed = |failure: wire::OAuthFailure| {
            StartError::Failed(Error::SignIn(format!(
                "Could not sign in to {}: {failure}",
                server.name
            )))
        };
        // Explicit sign-in discards cached discovery; a retry on loopback
        // keeps what this sign-in found.
        let discovery = match draft.discovery.clone() {
            Some(discovery) => discovery,
            None => {
                let advertised =
                    challenge.and_then(|challenge| challenge.resource_metadata_url.as_ref());
                let discovery = wire::discover(&core.http, &server.url, advertised)
                    .await
                    .map_err(failed)?;
                let saved = discovery.to_json();
                core.update(&server.id, move |record| {
                    record.discovery_state = Some(saved)
                })
                .await?;
                draft.discovery = Some(discovery.clone());
                discovery
            }
        };
        let issuer = discovery.issuer();
        let resource = wire::resource(&server.url, &discovery).map_err(failed)?;
        let redirect_uri = draft.redirect_uri.clone();
        let cimd_url = self
            .inner
            .client_metadata_url
            .as_deref()
            .filter(|_| wire::supports_cimd_redirect(&redirect_uri));
        let record = core.record(&server.id).await?;
        let mut client = core
            .client_information(server, &record, &redirect_uri, &issuer, Some(cimd_url))
            .await?;
        if client.is_none()
            && let Some(url) = cimd_url.filter(|_| discovery.supports_cimd())
        {
            let mut cimd = Map::new();
            cimd.insert("client_id".to_owned(), Value::String(url.to_owned()));
            cimd.insert("issuer".to_owned(), Value::String(issuer.clone()));
            save_client(core, &server.id, &redirect_uri, &cimd).await?;
            client = Some(cimd);
        }
        let challenge_scope = challenge.and_then(|challenge| challenge.scope.as_deref());
        let is_cimd = client
            .as_ref()
            .and_then(|client| client.get("client_id"))
            .and_then(Value::as_str)
            .is_some_and(wire::is_https_url);
        // Clerk pins a CIMD client's scopes at its first authorisation, so
        // never ask a metadata-document client for less than the resource
        // advertises, even when the challenge names fewer.
        let widened = (is_cimd && server.scopes.is_none())
            .then(|| union_scopes(challenge_scope, &discovery.resource_scopes()))
            .flatten();
        let requested = server
            .scopes
            .as_deref()
            .or(widened.as_deref())
            .or(challenge_scope);
        let scope = wire::scope(requested, &discovery, server.scopes.as_deref());
        let client = match client {
            Some(client) => client,
            None => {
                let metadata = client_metadata(server, &redirect_uri);
                let mut registered =
                    wire::register(&core.http, &discovery, &metadata, scope.as_deref())
                        .await
                        .map_err(StartError::Registration)?;
                registered.insert("issuer".to_owned(), Value::String(issuer.clone()));
                save_client(core, &server.id, &redirect_uri, &registered).await?;
                registered
            }
        };
        let client_id = client
            .get("client_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let (verifier, challenge) = wire::pkce();
        let url = wire::authorization_url(
            &discovery,
            &wire::AuthorizationRequest {
                client_id,
                redirect_uri: &redirect_uri,
                state,
                code_challenge: &challenge,
                scope: scope.as_deref(),
                resource: resource.as_deref(),
            },
        )
        .map_err(failed)?;
        Ok((url, verifier))
    }

    /// True when a pasted or redirected address answers a sign-in in progress.
    pub fn matches(&self, raw_url: &str) -> bool {
        self.expire_pending();
        let Some(url) = wire::parse_url(raw_url.trim()) else {
            return false;
        };
        let state = query(&url, "state").unwrap_or_default();
        let pending = self.pending();
        pending_state(&pending, &state)
            .and_then(|key| pending.get(&key))
            .is_some_and(|flow| wire::same_endpoint(&url, &flow.redirect_uri))
    }

    /// Completes a sign-in from the address the browser was sent to.
    pub async fn complete(&self, raw_url: &str) -> Result<SignedIn, Error> {
        self.expire_pending();
        let url = wire::parse_url(raw_url.trim()).ok_or_else(|| {
            Error::SignIn("Paste the full address from the browser, starting with http".to_owned())
        })?;
        let state = query(&url, "state").unwrap_or_default();
        // One attempt per sign-in: a code is single use, so the flow is
        // consumed before the exchange.
        let flow = {
            let mut pending = self.pending();
            match pending_state(&pending, &state) {
                Some(key) if wire::same_endpoint(&url, &pending[&key].redirect_uri) => {
                    pending.remove(&key)
                }
                _ => None,
            }
        }
        .ok_or_else(|| {
            Error::SignIn(
                "That address does not belong to a sign-in in progress. Start the sign-in again."
                    .to_owned(),
            )
        })?;
        let outcome = self.exchange(&flow, &url).await;
        self.core().changed(&flow.server_id);
        if outcome.is_ok() {
            tracing::info!(server_id = %flow.server_id, "MCP sign-in completed");
        }
        outcome
    }

    async fn exchange(&self, flow: &Flow, url: &Url) -> Result<SignedIn, Error> {
        let core = self.core();
        let server = core.oauth_server(&flow.server_id).await?;
        if let Some(error) = query(url, "error") {
            let detail = query(url, "error_description").unwrap_or(error);
            return Err(Error::SignIn(format!(
                "{} did not complete the sign-in: {detail}",
                server.name
            )));
        }
        let code = query(url, "code")
            .ok_or_else(|| Error::SignIn("The address has no authorization code".to_owned()))?;
        let failed = |detail: String| {
            Error::SignIn(format!("Could not sign in to {}: {detail}", server.name))
        };
        let discovery = &flow.discovery;
        let issuer = discovery.issuer();
        let resource = wire::resource(&server.url, discovery)
            .map_err(|failure| failed(failure.to_string()))?;
        let record = core.record(&server.id).await?;
        let client = core
            .client_information(&server, &record, &flow.redirect_uri, &issuer, None)
            .await?
            .ok_or_else(|| failed("the sign-in's client registration is gone".to_owned()))?;
        wire::check_callback_issuer(discovery, query(url, "iss").as_deref())
            .map_err(Error::SignIn)?;
        let params = vec![
            ("grant_type", "authorization_code".to_owned()),
            ("code", code),
            ("code_verifier", flow.verifier.clone()),
            ("redirect_uri", flow.redirect_uri.clone()),
        ];
        let response =
            wire::token_request(&core.http, discovery, &client, params, resource.as_deref())
                .await
                .map_err(|error| match error {
                    TokenError::OAuth { description, .. } => failed(description),
                    other => failed(other.to_string()),
                })?;
        // The browser's part can finish while the settings change.
        if core.oauth_server(&server.id).await? != server {
            return Err(failed(
                "its settings changed. Start the sign-in again.".to_owned(),
            ));
        }
        core.save_tokens(&server.id, &flow.redirect_uri, None, response, &issuer)
            .await?;
        core.bump_identity(&server.id);
        Ok(SignedIn {
            server_id: server.id,
            name: server.name,
        })
    }

    /// Drops any sign-in in progress for the server.
    pub fn cancel(&self, server_id: &str) {
        self.pending().retain(|_, flow| flow.server_id != server_id);
    }

    /// Forgets the server's registration and tokens.
    pub async fn sign_out(&self, server_id: &str) -> Result<(), Error> {
        self.cancel(server_id);
        self.core().clear(server_id).await?;
        self.core().bump_identity(server_id);
        self.core().changed(server_id);
        Ok(())
    }

    /// Drops every sign-in in progress and stops their listeners.
    pub fn dispose(&self) {
        self.pending().clear();
    }

    /// The page the browser shows once a redirect lands on Patterm, at the
    /// browser server's [`CALLBACK_PATH`] or a loopback listener.
    pub async fn callback_page(&self, raw_url: &str) -> CallbackPage {
        match self.complete(raw_url).await {
            Ok(SignedIn { name, .. }) => CallbackPage {
                status: 200,
                body: result_page(
                    &format!("Signed in to {name}"),
                    "You can close this tab and return to Patterm.",
                ),
            },
            Err(error) => CallbackPage {
                status: 400,
                body: result_page("Sign-in failed", &error.to_string()),
            },
        }
    }

    /// Listens on 127.0.0.1, on the port of an earlier loopback
    /// registration when it's free, so services that match redirects
    /// exactly keep accepting it.
    async fn listen_loopback(&self, server: &OAuthServer, draft: &mut Draft) -> Result<(), Error> {
        let record = self.core().record(&server.id).await?;
        let preferred = record
            .redirect_uri
            .as_deref()
            .filter(|uri| wire::is_loopback(uri))
            .and_then(wire::parse_url)
            .and_then(|url| url.port())
            .unwrap_or(0);
        let listener = match tokio::net::TcpListener::bind(("127.0.0.1", preferred)).await {
            Ok(listener) => listener,
            Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|_| {
                    Error::SignIn("Could not listen for the sign-in redirect".to_owned())
                })?,
        };
        let port = listener
            .local_addr()
            .map_err(|_| Error::SignIn("Could not listen for the sign-in redirect".to_owned()))?
            .port();
        let (stop, stopped) = oneshot::channel::<()>();
        // Weak, so a listener left running never keeps the service alive.
        let weak = Arc::downgrade(&self.inner);
        let app =
            axum::Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap| {
                let weak = weak.clone();
                async move { loopback(weak, method, uri, headers).await }
            });
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = stopped.await;
                })
                .await;
        });
        draft.redirect_uri = format!("http://127.0.0.1:{port}/callback");
        draft.listener = Some(stop);
        Ok(())
    }
}

async fn loopback(inner: Weak<Inner>, method: Method, uri: Uri, headers: HeaderMap) -> Response {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("127.0.0.1");
    let url = format!("http://{host}{uri}");
    let on_callback = wire::parse_url(&url).is_some_and(|url| url.path() == "/callback");
    let Some(inner) = inner.upgrade() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if method != Method::GET || !on_callback {
        return StatusCode::NOT_FOUND.into_response();
    }
    let page = OAuth { inner }.callback_page(&url).await;
    (
        StatusCode::from_u16(page.status).unwrap_or(StatusCode::BAD_REQUEST),
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'",
            ),
        ],
        page.body,
    )
        .into_response()
}

async fn save_client(
    core: &Core,
    server_id: &str,
    redirect_uri: &str,
    client: &Object,
) -> Result<(), Error> {
    let client = Value::Object(client.clone());
    let redirect = redirect_uri.to_owned();
    core.update(server_id, move |record| {
        record.client_information = Some(client);
        record.redirect_uri = Some(redirect);
    })
    .await
}

/// The registration request, as `McpOAuthService.clientMetadata` with the
/// SDK's defaults filled in.
fn client_metadata(server: &OAuthServer, redirect_uri: &str) -> Object {
    let mut metadata = Map::new();
    let mut put = |key: &str, value: Value| {
        metadata.insert(key.to_owned(), value);
    };
    put("client_name", Value::from("Patterm"));
    put("redirect_uris", Value::from(vec![redirect_uri]));
    put(
        "grant_types",
        Value::from(vec!["authorization_code", "refresh_token"]),
    );
    put("response_types", Value::from(vec!["code"]));
    put(
        "token_endpoint_auth_method",
        Value::from(if server.client_secret.is_some() {
            "client_secret_post"
        } else {
            "none"
        }),
    );
    if let Some(scope) = &server.scopes {
        put("scope", Value::from(scope.as_str()));
    }
    // A loopback redirect is a native client; the server origin is a web app.
    put(
        "application_type",
        Value::from(if wire::is_loopback(redirect_uri) {
            "native"
        } else {
            "web"
        }),
    );
    metadata
}

fn union_scopes(first: Option<&str>, rest: &[String]) -> Option<String> {
    let mut scopes: Vec<&str> = Vec::new();
    for scope in first
        .into_iter()
        .flat_map(str::split_whitespace)
        .chain(rest.iter().map(String::as_str))
    {
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
    }
    (!scopes.is_empty()).then(|| scopes.join(" "))
}

fn query(url: &Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

fn result_page(title: &str, detail: &str) -> String {
    let escape = |value: &str| {
        value
            .chars()
            .map(|character| match character {
                '&' | '<' | '>' | '"' | '\'' => format!("&#{};", character as u32),
                other => other.to_string(),
            })
            .collect::<String>()
    };
    format!(
        "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>{title}</title>\
         <body style=\"font:14px system-ui,sans-serif;background:#080b10;color:#e6e8eb;display:grid;place-items:center;min-height:90vh;margin:0\">\
         <main style=\"max-width:28rem;padding:1.5rem\"><h1 style=\"font-size:1rem;margin:0 0 .5rem\">{title}</h1><p style=\"color:#9aa3ad;margin:0\">{detail}</p></main>",
        title = escape(title),
        detail = escape(detail),
    )
}

/// The pending sign-in's state equal to `state`, compared in constant time
/// against every one, so timing says nothing about how much matched.
fn pending_state(pending: &HashMap<String, Flow>, state: &str) -> Option<String> {
    use subtle::ConstantTimeEq as _;
    let mut found = None;
    for key in pending.keys() {
        if bool::from(key.as_bytes().ct_eq(state.as_bytes())) {
            found = Some(key.clone());
        }
    }
    found
}
