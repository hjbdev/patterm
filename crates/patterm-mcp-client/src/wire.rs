//! OAuth on the wire, ported from the TypeScript MCP SDK 2.0.0 that the
//! TypeScript server signs in with: protected resource and authorization
//! server discovery, dynamic client registration, PKCE and token requests.
//!
//! Patterm ports these rather than driving rmcp's `AuthorizationManager`
//! because the stored rows are that SDK's shapes (`discovery_state`, the
//! stripped token and registration responses), and its scope, resource and
//! client authentication choices have to match for imported rows to keep
//! working. Nothing here logs a URL, a body or an error from a server.

use std::sync::LazyLock;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore as _;
use regex::Regex;
use reqwest::StatusCode;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use url::{Host, Url};

/// The protocol version the TypeScript SDK sends on discovery and the probe.
pub(crate) const PROTOCOL_VERSION: &str = "2025-11-25";
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REDIRECTS: usize = 10;
/// OAuth responses are small; a server sending more is misbehaving.
const MAX_BODY: usize = 1024 * 1024;

pub(crate) type Object = Map<String, Value>;

/// The client used for every OAuth request. Redirects are handled per
/// request (discovery follows same-origin ones; token and registration
/// requests none), and proxies are ignored as Node's `fetch` ignores them.
pub(crate) fn http_client() -> reqwest::Client {
    crate::ensure_crypto();
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_TIMEOUT)
        .no_proxy()
        .build()
        .unwrap_or_default()
}

/// A request failed before an answer arrived, or the answer couldn't be
/// read. Kept apart from HTTP refusals so callers never treat a timeout as
/// a server's decision.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct NetworkError(pub String);

fn network(error: reqwest::Error) -> NetworkError {
    // reqwest's message names the URL; keep only the kind of failure.
    let kind = if error.is_timeout() {
        "the request timed out"
    } else if error.is_connect() {
        "the server could not be reached"
    } else if error.is_decode() || error.is_body() {
        "the response could not be read"
    } else {
        "the request failed"
    };
    NetworkError(kind.to_owned())
}

struct Reply {
    status: StatusCode,
    location: Option<String>,
    body: Vec<u8>,
}

async fn read(response: reqwest::Response) -> Result<Reply, NetworkError> {
    let status = response.status();
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let mut body = Vec::new();
    let mut response = response;
    while let Some(chunk) = response.chunk().await.map_err(network)? {
        if body.len() + chunk.len() > MAX_BODY {
            return Err(NetworkError("the response was too large".to_owned()));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Reply {
        status,
        location,
        body,
    })
}

/// GET that follows same-origin redirects only, as rmcp does for discovery.
/// A redirect elsewhere comes back as the redirect, which callers treat as
/// a failed candidate.
async fn discovery_get(
    http: &reqwest::Client,
    url: &Url,
    accept_json: bool,
) -> Result<Reply, NetworkError> {
    let mut current = url.clone();
    for _ in 0..MAX_REDIRECTS {
        let mut request = http
            .get(current.as_str())
            .header("MCP-Protocol-Version", PROTOCOL_VERSION);
        if accept_json {
            request = request.header(reqwest::header::ACCEPT, "application/json");
        }
        let reply = read(request.send().await.map_err(network)?).await?;
        if !reply.status.is_redirection() {
            return Ok(reply);
        }
        let Some(next) = reply
            .location
            .as_deref()
            .and_then(|location| current.join(location).ok())
        else {
            return Ok(reply);
        };
        if next.origin() != current.origin() {
            return Ok(reply);
        }
        current = next;
    }
    Err(NetworkError("too many redirects".to_owned()))
}

fn json_object(body: &[u8]) -> Option<Object> {
    match serde_json::from_slice(body).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

// --- URLs -----------------------------------------------------------------

pub(crate) fn parse_url(value: &str) -> Option<Url> {
    Url::parse(value).ok()
}

/// `http://` on 127.0.0.1, localhost or [::1]: a redirect that only answers
/// on the machine running Patterm.
pub(crate) fn is_loopback(value: &str) -> bool {
    parse_url(value).is_some_and(|url| {
        url.scheme() == "http"
            && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
    })
}

/// Redirects that Patterm's static Client ID Metadata Document declares
/// (RFC 8252 §7.3 allows any port on loopback).
pub(crate) fn supports_cimd_redirect(value: &str) -> bool {
    parse_url(value).is_some_and(|url| {
        url.scheme() == "http"
            && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
            && matches!(url.path(), "/callback" | crate::oauth::CALLBACK_PATH)
    })
}

/// An HTTPS URL with a path: the shape of a URL-based client ID (SEP-991).
pub(crate) fn is_https_url(value: &str) -> bool {
    parse_url(value).is_some_and(|url| url.scheme() == "https" && url.path() != "/")
}

/// Exactly the redirect URI's scheme, host, port and path.
pub(crate) fn same_endpoint(url: &Url, redirect_uri: &str) -> bool {
    let Some(expected) = parse_url(redirect_uri) else {
        return false;
    };
    url.scheme() == expected.scheme()
        && url.host_str() == expected.host_str()
        && url.port_or_known_default() == expected.port_or_known_default()
        && url.path() == expected.path()
}

/// Token requests carry credentials, so they need TLS unless they stay on
/// this machine (SEP-2207, as the TypeScript SDK enforces).
fn secure_token_endpoint(url: &Url) -> bool {
    url.scheme() == "https"
        || matches!(
            url.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HostClass {
    Public,
    Loopback,
    Private,
    Forbidden,
}

fn host_class(url: &Url) -> HostClass {
    match url.host() {
        Some(Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            if domain == "localhost" || domain.ends_with(".localhost") {
                HostClass::Loopback
            } else if matches!(
                domain.as_str(),
                "metadata" | "metadata.google.internal" | "metadata.azure.internal"
            ) {
                HostClass::Forbidden
            } else {
                HostClass::Public
            }
        }
        Some(Host::Ipv4(ip)) => {
            let [a, b, ..] = ip.octets();
            if ip.is_loopback() {
                HostClass::Loopback
            } else if ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_multicast()
                || a == 0
            {
                HostClass::Forbidden
            } else if ip.is_private() || (a == 100 && (64..=127).contains(&b)) {
                // Tailscale addresses are CGNAT, so a tailnet server is private.
                HostClass::Private
            } else {
                HostClass::Public
            }
        }
        Some(Host::Ipv6(ip)) => {
            let first = ip.segments()[0];
            if ip.is_loopback() {
                HostClass::Loopback
            } else if ip.is_unspecified() || ip.is_multicast() || first & 0xffc0 == 0xfe80 {
                HostClass::Forbidden
            } else if first & 0xfe00 == 0xfc00 {
                HostClass::Private
            } else {
                HostClass::Public
            }
        }
        None => HostClass::Forbidden,
    }
}

/// Whether discovery may follow a URL a server named: rmcp's host rule,
/// checked on the URL's host. A server can't point discovery at link-local
/// or cloud metadata hosts, or at loopback or private hosts unless it is
/// on one itself, nor downgrade an HTTPS resource to plain HTTP.
fn discovery_allowed(base: &Url, candidate: &Url) -> bool {
    if !matches!(candidate.scheme(), "http" | "https") {
        return false;
    }
    if candidate.origin() == base.origin() {
        return true;
    }
    if base.scheme() == "https" && candidate.scheme() != "https" {
        return false;
    }
    match host_class(candidate) {
        HostClass::Public => true,
        HostClass::Loopback => host_class(base) == HostClass::Loopback,
        HostClass::Private => matches!(host_class(base), HostClass::Private | HostClass::Loopback),
        HostClass::Forbidden => false,
    }
}

// --- The challenge probe --------------------------------------------------

/// What an unauthenticated server's 401 says about where to sign in.
#[derive(Clone, Debug, Default)]
pub(crate) struct Challenge {
    pub resource_metadata_url: Option<Url>,
    pub scope: Option<String>,
}

static FIELD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(resource_metadata|scope)=(?:"([^"]+)"|([^\s,]+))"#)
        .unwrap_or_else(|_| unreachable!("the pattern is a literal"))
});

/// The TypeScript SDK's `extractWWWAuthenticateParams`: a Bearer challenge's
/// first `resource_metadata` (an absolute URL) and `scope`.
pub(crate) fn parse_challenge(header: &str) -> Challenge {
    let mut words = header.split(' ');
    let scheme = words.next().unwrap_or_default();
    if !scheme.eq_ignore_ascii_case("bearer") || words.next().is_none_or(str::is_empty) {
        return Challenge::default();
    }
    let field = |name: &str| {
        FIELD
            .captures_iter(header)
            .find(|captures| &captures[1] == name)
            .and_then(|captures| captures.get(2).or_else(|| captures.get(3)))
            .map(|value| value.as_str().to_owned())
    };
    Challenge {
        resource_metadata_url: field("resource_metadata").and_then(|value| parse_url(&value)),
        scope: field("scope"),
    }
}

/// Sends an unauthenticated `initialize` and reads only a 401's challenge.
/// Redirects aren't followed, the body is never read, and any failure just
/// means there's no hint.
pub(crate) async fn probe(
    http: &reqwest::Client,
    url: &str,
    headers: &std::collections::BTreeMap<String, String>,
) -> Option<Challenge> {
    let mut request = http
        .post(url)
        .timeout(PROBE_TIMEOUT)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        );
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("authorization") {
            request = request.header(name.as_str(), value.as_str());
        }
    }
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "Patterm", "version": "0.1.0" },
        },
    });
    let response = request.json(&body).send().await.ok()?;
    if response.status() != StatusCode::UNAUTHORIZED {
        return None;
    }
    // Node's `Headers.get` joins repeated headers with ", ".
    let header = response
        .headers()
        .get_all(reqwest::header::WWW_AUTHENTICATE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect::<Vec<_>>()
        .join(", ");
    drop(response);
    let challenge = parse_challenge(&header);
    (challenge.resource_metadata_url.is_some() || challenge.scope.is_some()).then_some(challenge)
}

// --- Discovery --------------------------------------------------------------

/// The TypeScript SDK's `OAuthDiscoveryState`, stored as `discovery_state`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Discovery {
    pub authorization_server_url: String,
    pub resource_metadata_url: Option<String>,
    pub resource_metadata: Option<Object>,
    pub authorization_server_metadata: Option<Object>,
}

impl Discovery {
    pub fn from_json(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let objects = |key: &str| object.get(key).and_then(Value::as_object).cloned();
        Some(Self {
            authorization_server_url: object.get("authorizationServerUrl")?.as_str()?.to_owned(),
            resource_metadata_url: object
                .get("resourceMetadataUrl")
                .and_then(Value::as_str)
                .map(str::to_owned),
            resource_metadata: objects("resourceMetadata"),
            authorization_server_metadata: objects("authorizationServerMetadata"),
        })
    }

    pub fn to_json(&self) -> Value {
        // JSON.stringify drops undefined members.
        let mut object = Map::new();
        object.insert(
            "authorizationServerUrl".to_owned(),
            Value::String(self.authorization_server_url.clone()),
        );
        if let Some(url) = &self.resource_metadata_url {
            object.insert("resourceMetadataUrl".to_owned(), Value::String(url.clone()));
        }
        if let Some(metadata) = &self.resource_metadata {
            object.insert(
                "resourceMetadata".to_owned(),
                Value::Object(metadata.clone()),
            );
        }
        if let Some(metadata) = &self.authorization_server_metadata {
            object.insert(
                "authorizationServerMetadata".to_owned(),
                Value::Object(metadata.clone()),
            );
        }
        Value::Object(object)
    }

    fn metadata_str(&self, key: &str) -> Option<&str> {
        self.authorization_server_metadata
            .as_ref()?
            .get(key)?
            .as_str()
    }

    fn metadata_strings(&self, key: &str) -> Vec<String> {
        strings(self.authorization_server_metadata.as_ref(), key)
    }

    /// The issuer tokens and registrations are bound to.
    pub fn issuer(&self) -> String {
        self.metadata_str("issuer")
            .map_or_else(|| self.authorization_server_url.clone(), str::to_owned)
    }

    pub fn supports_cimd(&self) -> bool {
        self.authorization_server_metadata
            .as_ref()
            .and_then(|metadata| metadata.get("client_id_metadata_document_supported"))
            .and_then(Value::as_bool)
            == Some(true)
    }

    pub fn resource_scopes(&self) -> Vec<String> {
        strings(self.resource_metadata.as_ref(), "scopes_supported")
    }

    /// The legacy endpoint the SDK falls back to without metadata.
    fn endpoint(&self, key: &str, fallback: &str) -> Result<Url, OAuthFailure> {
        let value = match self.metadata_str(key) {
            Some(value) => Url::parse(value),
            None => Url::parse(&self.authorization_server_url).and_then(|base| base.join(fallback)),
        };
        value.map_err(|_| {
            OAuthFailure::Invalid(format!("the authorization server's {key} is not a URL"))
        })
    }
}

fn strings(object: Option<&Object>, key: &str) -> Vec<String> {
    object
        .and_then(|object| object.get(key))
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Something stopped discovery, registration or a token request.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OAuthFailure {
    #[error("{0}")]
    Network(#[from] NetworkError),
    /// A server answered with something unusable.
    #[error("{0}")]
    Invalid(String),
}

fn well_known(base: &Url, kind: &str) -> Url {
    let mut path = base.path().to_owned();
    if path.ends_with('/') {
        path.pop();
    }
    let mut url = base.clone();
    url.set_path(&format!("/.well-known/{kind}{path}"));
    url.set_fragment(None);
    url
}

fn origin_url(base: &Url, path: &str) -> Url {
    let mut url = base.clone();
    url.set_path(path);
    url.set_query(None);
    url.set_fragment(None);
    url
}

/// RFC 9728 protected resource metadata: the challenge's URL, or the
/// path-specific well-known URL then the origin's. Anything but a network
/// failure means the server has none.
async fn resource_metadata(
    http: &reqwest::Client,
    server: &Url,
    advertised: Option<&Url>,
) -> Result<Option<Object>, NetworkError> {
    let reply = match advertised {
        Some(url) => discovery_get(http, url, false).await?,
        None => {
            let first =
                discovery_get(http, &well_known(server, "oauth-protected-resource"), false).await?;
            let status = first.status.as_u16();
            if server.path() != "/" && ((400..500).contains(&status) || status == 502) {
                discovery_get(
                    http,
                    &origin_url(server, "/.well-known/oauth-protected-resource"),
                    false,
                )
                .await?
            } else {
                first
            }
        }
    };
    if !reply.status.is_success() {
        return Ok(None);
    }
    let Some(metadata) = json_object(&reply.body) else {
        return Ok(None);
    };
    let resource_ok = metadata
        .get("resource")
        .and_then(Value::as_str)
        .is_some_and(|resource| parse_url(resource).is_some());
    let servers_ok = match metadata.get("authorization_servers") {
        None => true,
        Some(Value::Array(values)) => values
            .iter()
            .all(|value| value.as_str().and_then(parse_url).is_some()),
        Some(_) => false,
    };
    Ok((resource_ok && servers_ok).then_some(metadata))
}

/// RFC 8414 then OpenID Connect metadata for an authorization server, in
/// the SDK's order. 4xx and 502 move on to the next candidate; other
/// failures stop discovery. The issuer must echo the server's URL.
async fn authorization_server_metadata(
    http: &reqwest::Client,
    authorization_server: &str,
) -> Result<Option<Object>, OAuthFailure> {
    let base = Url::parse(authorization_server).map_err(|_| {
        OAuthFailure::Invalid("the authorization server URL is not a URL".to_owned())
    })?;
    let mut path = base.path().to_owned();
    let candidates = if path == "/" {
        vec![
            origin_url(&base, "/.well-known/oauth-authorization-server"),
            origin_url(&base, "/.well-known/openid-configuration"),
        ]
    } else {
        if path.ends_with('/') {
            path.pop();
        }
        vec![
            origin_url(
                &base,
                &format!("/.well-known/oauth-authorization-server{path}"),
            ),
            origin_url(&base, &format!("/.well-known/openid-configuration{path}")),
            origin_url(&base, &format!("{path}/.well-known/openid-configuration")),
        ]
    };
    for candidate in candidates {
        let reply = discovery_get(http, &candidate, true).await?;
        if !reply.status.is_success() {
            let status = reply.status.as_u16();
            if (400..500).contains(&status) || status == 502 {
                continue;
            }
            return Err(OAuthFailure::Invalid(format!(
                "the authorization server answered HTTP {status} for its metadata"
            )));
        }
        let metadata = json_object(&reply.body)
            .filter(|metadata| {
                ["issuer", "authorization_endpoint", "token_endpoint"]
                    .iter()
                    .all(|key| metadata.get(*key).is_some_and(Value::is_string))
                    && metadata
                        .get("response_types_supported")
                        .is_some_and(Value::is_array)
            })
            .ok_or_else(|| {
                OAuthFailure::Invalid(
                    "the authorization server's metadata is incomplete".to_owned(),
                )
            })?;
        let issuer = metadata
            .get("issuer")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let expected = authorization_server;
        if issuer != expected && expected.strip_suffix('/') != Some(issuer) {
            return Err(OAuthFailure::Invalid(
                "the authorization server's metadata names a different issuer".to_owned(),
            ));
        }
        return Ok(Some(metadata));
    }
    Ok(None)
}

/// Full discovery from the resource, as `discoverOAuthServerInfo`.
pub(crate) async fn discover(
    http: &reqwest::Client,
    server_url: &str,
    resource_metadata_url: Option<&Url>,
) -> Result<Discovery, OAuthFailure> {
    let server = Url::parse(server_url)
        .map_err(|_| OAuthFailure::Invalid("the server URL is not a URL".to_owned()))?;
    let advertised = resource_metadata_url.filter(|url| discovery_allowed(&server, url));
    let resource_metadata = resource_metadata(http, &server, advertised).await?;
    let named = resource_metadata.as_ref().and_then(|metadata| {
        strings(Some(metadata), "authorization_servers")
            .into_iter()
            .next()
    });
    if let Some(named) = &named
        && !parse_url(named).is_some_and(|url| discovery_allowed(&server, &url))
    {
        // Falling back to the origin would sign in somewhere the resource
        // never named.
        return Err(OAuthFailure::Invalid(
            "the server names an authorization server on a host Patterm won't contact".to_owned(),
        ));
    }
    let authorization_server_url = named.unwrap_or_else(|| origin_url(&server, "/").to_string());
    let authorization_server_metadata =
        authorization_server_metadata(http, &authorization_server_url).await?;
    Ok(Discovery {
        authorization_server_url,
        resource_metadata_url: advertised.map(Url::to_string),
        resource_metadata,
        authorization_server_metadata,
    })
}

/// Fills in what a cached discovery lacks, as the SDK's cached path does.
/// Returns whether anything changed.
pub(crate) async fn complete_discovery(
    http: &reqwest::Client,
    server_url: &str,
    discovery: &mut Discovery,
) -> Result<bool, OAuthFailure> {
    let mut changed = false;
    if discovery.authorization_server_metadata.is_none() {
        discovery.authorization_server_metadata =
            authorization_server_metadata(http, &discovery.authorization_server_url).await?;
        changed |= discovery.authorization_server_metadata.is_some();
    }
    if discovery.resource_metadata.is_none() {
        let server = Url::parse(server_url)
            .map_err(|_| OAuthFailure::Invalid("the server URL is not a URL".to_owned()))?;
        let advertised = discovery
            .resource_metadata_url
            .as_deref()
            .and_then(parse_url)
            .filter(|url| discovery_allowed(&server, url));
        discovery.resource_metadata = resource_metadata(http, &server, advertised.as_ref()).await?;
        changed |= discovery.resource_metadata.is_some();
    }
    Ok(changed)
}

/// The RFC 8707 resource indicator: the protected resource's own `resource`,
/// which must cover the server's URL. Without resource metadata, none.
pub(crate) fn resource(
    server_url: &str,
    discovery: &Discovery,
) -> Result<Option<String>, OAuthFailure> {
    let Some(configured) = discovery
        .resource_metadata
        .as_ref()
        .and_then(|metadata| metadata.get("resource"))
        .and_then(Value::as_str)
    else {
        return Ok(None);
    };
    let mismatch =
        || OAuthFailure::Invalid("the protected resource does not match the server URL".to_owned());
    let mut requested = Url::parse(server_url).map_err(|_| mismatch())?;
    requested.set_fragment(None);
    let configured = Url::parse(configured).map_err(|_| mismatch())?;
    let with_slash = |path: &str| {
        if path.ends_with('/') {
            path.to_owned()
        } else {
            format!("{path}/")
        }
    };
    let allowed = requested.origin() == configured.origin()
        && requested.path().len() >= configured.path().len()
        && with_slash(requested.path()).starts_with(&with_slash(configured.path()));
    if allowed {
        Ok(Some(configured.to_string()))
    } else {
        Err(mismatch())
    }
}

/// The SDK's `determineScope`: the requested scope, else the resource's
/// advertised scopes, else the client's own; plus `offline_access` when the
/// authorization server offers it, so a refresh token comes back.
pub(crate) fn scope(
    requested: Option<&str>,
    discovery: &Discovery,
    client_scope: Option<&str>,
) -> Option<String> {
    let advertised = discovery.resource_scopes().join(" ");
    let mut scope = [requested, Some(advertised.as_str()), client_scope]
        .into_iter()
        .flatten()
        .find(|scope| !scope.is_empty())?
        .to_owned();
    let offered = discovery
        .metadata_strings("scopes_supported")
        .iter()
        .any(|scope| scope == "offline_access");
    if offered && !scope.split(' ').any(|scope| scope == "offline_access") {
        scope.push_str(" offline_access");
    }
    Some(scope)
}

// --- Registration -------------------------------------------------------

/// How dynamic client registration ended, for the loopback fallback, which
/// may only follow a server's own refusal.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RegistrationError {
    /// The authorization server publishes no registration endpoint.
    #[error("does not support dynamic client registration")]
    Unavailable,
    /// The registration endpoint answered with an HTTP error.
    #[error("refused the registration (HTTP {0})")]
    Rejected(u16),
    #[error(transparent)]
    Failed(#[from] OAuthFailure),
}

const REGISTRATION_FIELDS: &[&str] = &[
    "redirect_uris",
    "token_endpoint_auth_method",
    "grant_types",
    "response_types",
    "application_type",
    "client_name",
    "client_uri",
    "logo_uri",
    "scope",
    "contacts",
    "tos_uri",
    "policy_uri",
    "jwks_uri",
    "jwks",
    "software_id",
    "software_version",
    "software_statement",
    "client_id",
    "client_secret",
    "client_id_issued_at",
    "client_secret_expires_at",
];

/// RFC 7591 registration. Returns the response stripped to the fields the
/// SDK keeps, as it stores them.
pub(crate) async fn register(
    http: &reqwest::Client,
    discovery: &Discovery,
    client_metadata: &Object,
    scope: Option<&str>,
) -> Result<Object, RegistrationError> {
    if discovery.authorization_server_metadata.is_some()
        && discovery.metadata_str("registration_endpoint").is_none()
    {
        return Err(RegistrationError::Unavailable);
    }
    let endpoint = discovery.endpoint("registration_endpoint", "/register")?;
    let mut submitted = client_metadata.clone();
    if let Some(scope) = scope {
        submitted.insert("scope".to_owned(), Value::String(scope.to_owned()));
    }
    let response = http
        .post(endpoint)
        .json(&submitted)
        .send()
        .await
        .map_err(|error| OAuthFailure::Network(network(error)))?;
    let reply = read(response).await.map_err(OAuthFailure::Network)?;
    if !reply.status.is_success() {
        return Err(RegistrationError::Rejected(reply.status.as_u16()));
    }
    let mut registration = json_object(&reply.body)
        .filter(|object| object.get("client_id").is_some_and(Value::is_string))
        .ok_or_else(|| {
            OAuthFailure::Invalid("the registration response has no client ID".to_owned())
        })?;
    registration.retain(|key, _| REGISTRATION_FIELDS.contains(&key.as_str()));
    Ok(registration)
}

// --- Authorisation and tokens -----------------------------------------------

pub(crate) fn random_token(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut buffer);
    URL_SAFE_NO_PAD.encode(buffer)
}

/// A PKCE verifier and its S256 challenge.
pub(crate) fn pkce() -> (String, String) {
    let verifier = random_token(32);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

pub(crate) struct AuthorizationRequest<'a> {
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub state: &'a str,
    pub code_challenge: &'a str,
    pub scope: Option<&'a str>,
    pub resource: Option<&'a str>,
}

/// The SDK's `startAuthorization` URL. `prompt=consent` goes with
/// `offline_access`, which some servers only honour with fresh consent.
pub(crate) fn authorization_url(
    discovery: &Discovery,
    request: &AuthorizationRequest<'_>,
) -> Result<String, OAuthFailure> {
    if discovery.authorization_server_metadata.is_some() {
        if !discovery
            .metadata_strings("response_types_supported")
            .iter()
            .any(|kind| kind == "code")
        {
            return Err(OAuthFailure::Invalid(
                "the authorization server does not support the authorization code flow".to_owned(),
            ));
        }
        let methods = discovery
            .authorization_server_metadata
            .as_ref()
            .and_then(|metadata| metadata.get("code_challenge_methods_supported"));
        if methods.is_some()
            && !discovery
                .metadata_strings("code_challenge_methods_supported")
                .iter()
                .any(|method| method == "S256")
        {
            return Err(OAuthFailure::Invalid(
                "the authorization server does not support S256 PKCE".to_owned(),
            ));
        }
    }
    let mut url = discovery.endpoint("authorization_endpoint", "/authorize")?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", request.client_id)
            .append_pair("code_challenge", request.code_challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("redirect_uri", request.redirect_uri)
            .append_pair("state", request.state);
        if let Some(scope) = request.scope {
            query.append_pair("scope", scope);
            if scope.split(' ').any(|scope| scope == "offline_access") {
                query.append_pair("prompt", "consent");
            }
        }
        if let Some(resource) = request.resource {
            query.append_pair("resource", resource);
        }
    }
    Ok(url.to_string())
}

/// RFC 9207: a callback's `iss` must name the server that discovery found,
/// and must be present when the server says it sends one.
pub(crate) fn check_callback_issuer(
    discovery: &Discovery,
    iss: Option<&str>,
) -> Result<(), String> {
    let Some(expected) = discovery.metadata_str("issuer") else {
        return Ok(());
    };
    match iss {
        Some(iss) if iss != expected => {
            Err("The sign-in came back from a different authorization server".to_owned())
        }
        None if discovery
            .authorization_server_metadata
            .as_ref()
            .and_then(|metadata| metadata.get("authorization_response_iss_parameter_supported"))
            .and_then(Value::as_bool)
            == Some(true) =>
        {
            Err("The sign-in response did not say which authorization server sent it".to_owned())
        }
        _ => Ok(()),
    }
}

/// A token request's outcome when it didn't produce tokens.
#[derive(Debug, thiserror::Error)]
pub(crate) enum TokenError {
    #[error("refusing to send credentials to a token endpoint without TLS")]
    Insecure,
    /// An OAuth error response, by its `error` code.
    #[error("{description}")]
    OAuth { code: String, description: String },
    /// An HTTP error without an OAuth error body (the SDK's `server_error`).
    #[error("the token endpoint answered HTTP {0}")]
    Http(u16),
    #[error(transparent)]
    Failed(#[from] OAuthFailure),
}

const TOKEN_FIELDS: &[&str] = &[
    "access_token",
    "id_token",
    "token_type",
    "expires_in",
    "scope",
    "refresh_token",
];

/// The SDK's `selectClientAuthMethod`: the registration's own method when
/// the server supports it, else the strongest the server offers.
fn client_auth_method(client: &Object, supported: &[String]) -> String {
    let has_secret = client.get("client_secret").is_some_and(Value::is_string);
    let known = ["client_secret_basic", "client_secret_post", "none"];
    if let Some(method) = client
        .get("token_endpoint_auth_method")
        .and_then(Value::as_str)
        .filter(|method| known.contains(method))
        .filter(|method| supported.is_empty() || supported.iter().any(|s| s == method))
    {
        return method.to_owned();
    }
    let offers = |method: &str| supported.iter().any(|s| s == method);
    if supported.is_empty() {
        return if has_secret {
            "client_secret_basic"
        } else {
            "none"
        }
        .to_owned();
    }
    if has_secret && offers("client_secret_basic") {
        "client_secret_basic"
    } else if has_secret && offers("client_secret_post") {
        "client_secret_post"
    } else if offers("none") {
        "none"
    } else if has_secret {
        "client_secret_post"
    } else {
        "none"
    }
    .to_owned()
}

/// One token request (authorization code or refresh), returning the token
/// response stripped to the SDK's fields.
pub(crate) async fn token_request(
    http: &reqwest::Client,
    discovery: &Discovery,
    client: &Object,
    mut params: Vec<(&'static str, String)>,
    resource: Option<&str>,
) -> Result<Object, TokenError> {
    let endpoint = discovery.endpoint("token_endpoint", "/token")?;
    if !secure_token_endpoint(&endpoint) {
        return Err(TokenError::Insecure);
    }
    if let Some(resource) = resource {
        params.push(("resource", resource.to_owned()));
    }
    let client_id = client
        .get("client_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let secret = client
        .get("client_secret")
        .and_then(Value::as_str)
        .map(str::to_owned);
    // Values a provider must never get to echo back into an error Patterm
    // shows.
    let secrets: Vec<String> = params
        .iter()
        .filter(|(name, _)| matches!(*name, "code" | "code_verifier" | "refresh_token"))
        .map(|(_, value)| value.clone())
        .chain(secret.clone())
        .filter(|value| !value.is_empty())
        .collect();
    let mut request = http
        .post(endpoint)
        .header(reqwest::header::ACCEPT, "application/json");
    match client_auth_method(
        client,
        &discovery.metadata_strings("token_endpoint_auth_methods_supported"),
    )
    .as_str()
    {
        "client_secret_basic" => {
            let secret = secret.ok_or_else(|| {
                OAuthFailure::Invalid("client_secret_basic needs a client secret".to_owned())
            })?;
            request = request.basic_auth(client_id, Some(secret));
        }
        "client_secret_post" => {
            params.push(("client_id", client_id));
            if let Some(secret) = secret {
                params.push(("client_secret", secret));
            }
        }
        _ => params.push(("client_id", client_id)),
    }
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&params)
        .finish();
    let response = request
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(body)
        .send()
        .await
        .map_err(|error| OAuthFailure::Network(network(error)))?;
    let reply = read(response).await.map_err(OAuthFailure::Network)?;
    let body = json_object(&reply.body);
    let oauth_error = |body: &Object| {
        body.get("error")
            .and_then(Value::as_str)
            .map(|code| TokenError::OAuth {
                code: code.to_owned(),
                description: secrets.iter().fold(
                    body.get("error_description")
                        .and_then(Value::as_str)
                        .unwrap_or(code)
                        .to_owned(),
                    |text, secret| text.replace(secret.as_str(), "[redacted]"),
                ),
            })
    };
    if !reply.status.is_success() {
        return Err(body
            .as_ref()
            .and_then(oauth_error)
            .unwrap_or(TokenError::Http(reply.status.as_u16())));
    }
    let Some(mut tokens) = body else {
        return Err(OAuthFailure::Invalid("the token response is not JSON".to_owned()).into());
    };
    let usable = tokens.get("access_token").is_some_and(Value::is_string)
        && tokens.get("token_type").is_some_and(Value::is_string);
    if !usable {
        return Err(oauth_error(&tokens).unwrap_or_else(|| {
            OAuthFailure::Invalid("the token response has no access token".to_owned()).into()
        }));
    }
    tokens.retain(|key, _| TOKEN_FIELDS.contains(&key.as_str()));
    // zod coerces expires_in to a number.
    if let Some(value) = tokens.get("expires_in").cloned() {
        let number = match &value {
            Value::Number(_) => Some(value),
            Value::String(text) => {
                let text = text.trim();
                match text.parse::<i64>() {
                    Ok(whole) => Some(Value::from(whole)),
                    Err(_) => text
                        .parse::<f64>()
                        .ok()
                        .and_then(serde_json::Number::from_f64)
                        .map(Value::Number),
                }
            }
            Value::Null => Some(Value::from(0)),
            _ => None,
        };
        match number {
            Some(number) => {
                tokens.insert("expires_in".to_owned(), number);
            }
            None => {
                tokens.remove("expires_in");
            }
        }
    }
    Ok(tokens)
}
