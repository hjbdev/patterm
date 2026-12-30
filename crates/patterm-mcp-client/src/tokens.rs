//! The one place that hands out bearer tokens and refreshes them. The hub,
//! the HTTP proxy and the bridge helpers all ask [`Tokens::headers`], so a
//! public client's rotating refresh token is only ever used once.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::config::{Auth, ServerConfig, ServerSource};
use crate::credentials::{AccountClaims, CredentialRecord, CredentialStore};
use crate::error::Error;
use crate::wire::{self, Discovery, Object, TokenError};

/// Refresh a minute early so a token doesn't expire mid-request.
const EXPIRY_MARGIN_MS: i64 = 60_000;

/// Milliseconds since the Unix epoch. Tests swap it to move time.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;
/// Called with a server's ID when its sign-in state changes, so the server
/// can refresh Settings and reset the hub's client.
pub type ChangeHook = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone, Default)]
pub struct TokensOptions {
    pub on_changed: Option<ChangeHook>,
    pub clock: Option<Clock>,
}

/// State shared by [`Tokens`] and sign-in.
pub(crate) struct Core {
    pub store: Arc<dyn CredentialStore>,
    pub servers: Arc<dyn ServerSource>,
    pub http: reqwest::Client,
    clock: Clock,
    on_changed: Option<ChangeHook>,
    refresh_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    write_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Incremented only when a server's credential identity changes (new
    /// sign-in, sign-out, or rejected grant/client), never on transient refresh
    /// failures or ordinary token rotations.
    identity_generations: Mutex<HashMap<String, u64>>,
}

fn lock_for(
    locks: &Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    server_id: &str,
) -> Arc<tokio::sync::Mutex<()>> {
    let mut locks = locks
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    locks.entry(server_id.to_owned()).or_default().clone()
}

/// A remote server that signs in with OAuth.
#[derive(PartialEq)]
pub(crate) struct OAuthServer {
    pub id: String,
    pub name: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub scopes: Option<String>,
}

impl Core {
    pub fn now(&self) -> i64 {
        (self.clock)()
    }

    pub fn changed(&self, server_id: &str) {
        if let Some(hook) = &self.on_changed {
            hook(server_id);
        }
    }

    pub fn bump_identity(&self, server_id: &str) {
        let mut gens = self
            .identity_generations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = gens.entry(server_id.to_owned()).or_insert(0);
        *entry = entry.wrapping_add(1);
    }

    pub fn identity_generation(&self, server_id: &str) -> u64 {
        self.identity_generations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(server_id)
            .copied()
            .unwrap_or(0)
    }

    pub async fn server(&self, server_id: &str) -> Result<ServerConfig, Error> {
        self.servers
            .server(server_id)
            .await
            .ok_or_else(|| Error::UnknownServer(server_id.to_owned()))
    }

    pub async fn oauth_server(&self, server_id: &str) -> Result<OAuthServer, Error> {
        let server = self.server(server_id).await?;
        oauth_server(&server).ok_or(Error::NotOAuth(server.name))
    }

    pub async fn record(&self, server_id: &str) -> Result<CredentialRecord, Error> {
        Ok(self.store.load(server_id).await?.unwrap_or_default())
    }

    /// Read, change and write the record as one step, as TypeScript's
    /// synchronous `writeCredentials` was.
    pub async fn update(
        &self,
        server_id: &str,
        change: impl FnOnce(&mut CredentialRecord),
    ) -> Result<(), Error> {
        self.update_if(server_id, |record| {
            change(record);
            true
        })
        .await
        .map(drop)
    }

    /// As [`Core::update`], saving only when `change` returns true.
    /// Returns whether it saved.
    pub async fn update_if(
        &self,
        server_id: &str,
        change: impl FnOnce(&mut CredentialRecord) -> bool,
    ) -> Result<bool, Error> {
        let lock = lock_for(&self.write_locks, server_id);
        let _guard = lock.lock().await;
        let mut record = self.record(server_id).await?;
        if !change(&mut record) {
            return Ok(false);
        }
        self.store.save(server_id, &record).await?;
        Ok(true)
    }

    /// Clears a server's credentials in turn with other writes, so a write
    /// that started earlier can't land after it.
    pub async fn clear(&self, server_id: &str) -> Result<(), Error> {
        let lock = lock_for(&self.write_locks, server_id);
        let _guard = lock.lock().await;
        self.store.clear(server_id).await?;
        Ok(())
    }

    /// The client to authenticate as: a configured one, else the saved
    /// registration when it was made for this redirect and issuer. With
    /// `fresh_cimd`, a saved URL-based client ID other than the one Patterm
    /// would use now is dropped, so a changed metadata URL re-registers.
    pub async fn client_information(
        &self,
        server: &OAuthServer,
        record: &CredentialRecord,
        redirect_uri: &str,
        issuer: &str,
        fresh_cimd: Option<Option<&str>>,
    ) -> Result<Option<Object>, Error> {
        if let Some(client_id) = &server.client_id {
            let mut client = Map::new();
            client.insert("client_id".to_owned(), Value::String(client_id.clone()));
            if let Some(secret) = &server.client_secret {
                client.insert("client_secret".to_owned(), Value::String(secret.clone()));
            }
            return Ok(Some(client));
        }
        if record.redirect_uri.as_deref() != Some(redirect_uri) {
            return Ok(None);
        }
        let Some(mut client) = record
            .client_information
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
        else {
            return Ok(None);
        };
        let client_id = client
            .get("client_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let Some(eligible) = fresh_cimd
            && wire::is_https_url(client_id)
            && Some(client_id) != eligible
        {
            return Ok(None);
        }
        match client.get("issuer").and_then(Value::as_str) {
            Some(saved) if !issuers_match(saved, issuer) => return Ok(None),
            Some(_) => {}
            None => {
                client.insert("issuer".to_owned(), Value::String(issuer.to_owned()));
                let saved = Value::Object(client.clone());
                let redirect = redirect_uri.to_owned();
                self.update(&server.id, move |record| {
                    record.client_information = Some(saved);
                    record.redirect_uri = Some(redirect);
                })
                .await?;
            }
        }
        Ok(Some(client))
    }

    /// Stores a token response as TypeScript did: the response, `issuer`,
    /// and `expires_at` when the server gave a lifetime. A refresh passes
    /// the refresh token it used, and is saved only if the record still
    /// holds it: a sign-out or new sign-in since then wins. Returns whether
    /// it saved.
    pub async fn save_tokens(
        &self,
        server_id: &str,
        redirect_uri: &str,
        refreshed_with: Option<String>,
        response: Object,
        issuer: &str,
    ) -> Result<bool, Error> {
        let mut tokens = Map::new();
        // A refresh response may omit the refresh token; the old one stays.
        if let Some(refresh) = refreshed_with.clone() {
            tokens.insert("refresh_token".to_owned(), Value::String(refresh));
        }
        tokens.extend(response);
        tokens.insert("issuer".to_owned(), Value::String(issuer.to_owned()));
        if let Some(lifetime) = tokens.get("expires_in").and_then(Value::as_f64) {
            let at = self.now() as f64 + lifetime * 1000.0;
            let at = if at.fract() == 0.0 {
                Value::from(at as i64)
            } else {
                serde_json::Number::from_f64(at).map_or(Value::Null, Value::Number)
            };
            tokens.insert("expires_at".to_owned(), at);
        }
        let tokens = Value::Object(tokens);
        let redirect = redirect_uri.to_owned();
        self.update_if(server_id, move |record| {
            if let Some(used) = &refreshed_with {
                let current = record
                    .tokens
                    .as_ref()
                    .and_then(|tokens| tokens.get("refresh_token"))
                    .and_then(Value::as_str);
                if current != Some(used.as_str()) {
                    return false;
                }
            }
            record.tokens = Some(tokens);
            record.redirect_uri = Some(redirect);
            true
        })
        .await
    }

    /// The saved discovery, filled in where it lacks metadata, or fresh
    /// discovery when there is none. Saved again if it changed.
    pub async fn discovery(
        &self,
        server: &OAuthServer,
        record: &CredentialRecord,
    ) -> Result<Discovery, wire::OAuthFailure> {
        let cached = record
            .discovery_state
            .as_ref()
            .and_then(Discovery::from_json);
        let (discovery, changed) = match cached {
            Some(mut discovery) => {
                let changed =
                    wire::complete_discovery(&self.http, &server.url, &mut discovery).await?;
                (discovery, changed)
            }
            None => (wire::discover(&self.http, &server.url, None).await?, true),
        };
        if changed {
            let state = discovery.to_json();
            // Discovery is a cache; a failed write just means doing it again.
            let _ = self
                .update(&server.id, move |record| {
                    record.discovery_state = Some(state)
                })
                .await;
        }
        Ok(discovery)
    }
}

pub(crate) fn oauth_server(server: &ServerConfig) -> Option<OAuthServer> {
    let (url, headers, auth) = server.http()?;
    let Auth::Oauth {
        client_id,
        client_secret,
        scopes,
    } = auth
    else {
        return None;
    };
    let present = |value: &Option<String>| value.clone().filter(|value| !value.trim().is_empty());
    Some(OAuthServer {
        id: server.id.clone(),
        name: server.name.clone(),
        url: url.to_owned(),
        headers: headers.clone(),
        client_id: present(client_id),
        client_secret: present(client_secret),
        scopes: present(scopes),
    })
}

/// SEP-2352's issuer comparison, which tolerates one trailing slash.
pub(crate) fn issuers_match(a: &str, b: &str) -> bool {
    a == b || a.strip_suffix('/') == Some(b) || b.strip_suffix('/') == Some(a)
}

/// Why a refresh didn't produce a token.
#[derive(Debug)]
enum RefreshFailure {
    /// Nothing to refresh with, or the saved state belongs to another
    /// authorization server: the person has to sign in.
    SignInRequired,
    /// The server refused the refresh token (`invalid_grant`).
    GrantRejected,
    /// The server no longer knows the client.
    ClientRejected,
    /// Anything else, including network failures and server errors. The
    /// tokens stay, so the next request tries again.
    Transient,
}

/// Hands out request headers for remote servers and keeps their tokens
/// fresh. Cheap to clone; clones share one coordinator.
#[derive(Clone)]
pub struct Tokens {
    pub(crate) core: Arc<Core>,
}

impl Tokens {
    pub fn new(store: Arc<dyn CredentialStore>, servers: Arc<dyn ServerSource>) -> Self {
        Self::with_options(store, servers, TokensOptions::default())
    }

    pub fn with_options(
        store: Arc<dyn CredentialStore>,
        servers: Arc<dyn ServerSource>,
        options: TokensOptions,
    ) -> Self {
        let clock = options.clock.unwrap_or_else(|| {
            Arc::new(|| {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_millis() as i64)
            })
        });
        Self {
            core: Arc::new(Core {
                store,
                servers,
                http: wire::http_client(),
                clock,
                on_changed: options.on_changed,
                refresh_locks: Mutex::default(),
                write_locks: Mutex::default(),
                identity_generations: Mutex::default(),
            }),
        }
    }

    /// Monotonic counter bumped whenever a server's authenticated identity
    /// changes (new sign-in, sign-out, or revoked grant/client). Unchanged by
    /// transient refresh errors or normal token rotation.
    pub fn identity_generation(&self, server_id: &str) -> u64 {
        self.core.identity_generation(server_id)
    }

    /// Non-secret authenticated account claims stored with the server's active
    /// OAuth tokens, if any. Never exposes access or refresh tokens.
    pub async fn account_claims(&self, server_id: &str) -> Option<AccountClaims> {
        self.core
            .record(server_id)
            .await
            .ok()
            .and_then(|record| record.account_claims())
    }

    /// The tokens Patterm holds for a server, to cut out of error text.
    /// None when there are none or they can't be read.
    pub(crate) async fn held(&self, server_id: &str) -> Vec<String> {
        let Ok(record) = self.core.record(server_id).await else {
            return Vec::new();
        };
        [record.access_token(), refresh_token(&record)]
            .into_iter()
            .flatten()
            .map(str::to_owned)
            .collect()
    }

    /// Headers for one request to `server`, the settings the caller
    /// connected with: its static headers plus `Authorization: Bearer`
    /// with a current token, failing as [`Tokens::endpoint`] does if the
    /// settings have changed since. Pass `rejected` with a bearer token the
    /// server just refused (401) to get a refreshed one; if another request
    /// already replaced it, the new token comes back without another
    /// exchange. Without a token the headers carry no `Authorization`, so
    /// the server's own 401 tells the harness to sign in.
    pub async fn headers(
        &self,
        server: &ServerConfig,
        rejected: Option<&str>,
    ) -> Result<BTreeMap<String, String>, Error> {
        self.endpoint(server, rejected)
            .await
            .map(|(_, headers)| headers)
    }

    /// The URL and headers of `server`, the settings the caller already
    /// checked (enabled, delivery policy), with its credentials as
    /// [`Tokens::headers`]. A refresh waits on the network; if the settings
    /// change meanwhile (a new URL, then a sign-in to it), the credentials
    /// read afterwards are the new server's. So the stored settings are
    /// read again at the end and must still equal `server`, or the lookup
    /// fails rather than send anything the caller didn't check. The next
    /// request checks again.
    pub async fn endpoint(
        &self,
        server: &ServerConfig,
        rejected: Option<&str>,
    ) -> Result<(String, BTreeMap<String, String>), Error> {
        let endpoint = self.endpoint_for(server.clone(), rejected).await?;
        if self.core.server(&server.id).await? != *server {
            return Err(Error::Request(format!(
                "{}'s settings changed during the request; try again",
                server.name
            )));
        }
        Ok(endpoint)
    }

    async fn endpoint_for(
        &self,
        server: ServerConfig,
        rejected: Option<&str>,
    ) -> Result<(String, BTreeMap<String, String>), Error> {
        let server_id = server.id.clone();
        let server_id = server_id.as_str();
        let Some((url, headers, auth)) = server.http() else {
            return Err(Error::NotRemote(server.name));
        };
        let (url, mut headers) = (url.to_owned(), headers.clone());
        if !matches!(auth, Auth::Oauth { .. }) {
            return Ok((url, headers));
        }
        let mut record = self.core.record(server_id).await?;
        if let Some(token) = record.access_token().map(str::to_owned) {
            let now = self.core.now();
            let expired = |margin: i64| record.expires_at().is_some_and(|at| at - margin <= now);
            if rejected == Some(token.as_str()) || expired(0) {
                self.refresh(&server, &token).await;
                record = self.core.record(server_id).await?;
            } else if expired(EXPIRY_MARGIN_MS) {
                // Still valid: refresh behind it rather than stall a harness.
                let this = self.clone();
                tokio::spawn(async move { this.refresh(&server, &token).await });
            }
        }
        if let Some(token) = record.access_token() {
            headers.insert("Authorization".to_owned(), format!("Bearer {token}"));
        }
        Ok((url, headers))
    }

    /// Refreshes unless the token has already changed from `seen`. One
    /// refresh per server at a time; whoever waits re-reads afterwards and
    /// finds the new token.
    async fn refresh(&self, server: &ServerConfig, seen: &str) {
        let lock = lock_for(&self.core.refresh_locks, &server.id);
        let _guard = lock.lock().await;
        let record = match self.core.record(&server.id).await {
            Ok(record) => record,
            Err(error) => {
                tracing::warn!(server_id = %server.id, %error, "could not read MCP credentials");
                return;
            }
        };
        if record.access_token() != Some(seen) {
            return;
        }
        let Some(oauth) = oauth_server(server) else {
            return;
        };
        let outcome = self.exchange_refresh(&oauth, &record).await;
        let failure = match outcome {
            Ok(()) => return,
            Err(failure) => failure,
        };
        // Only the classification is logged: refresh errors can echo
        // provider text and URLs.
        tracing::warn!(server_id = %server.id, outcome = ?failure, "MCP token refresh failed");
        // Cleared only while the record still holds the refresh token that
        // was refused: a sign-in since then keeps its own.
        let used = refresh_token(&record).map(str::to_owned);
        let unchanged = move |record: &CredentialRecord| refresh_token(record) == used.as_deref();
        let cleared = match failure {
            RefreshFailure::GrantRejected => {
                self.core
                    .update_if(&server.id, |record| {
                        unchanged(record) && {
                            record.tokens = None;
                            true
                        }
                    })
                    .await
            }
            RefreshFailure::ClientRejected => {
                self.core
                    .update_if(&server.id, |record| {
                        unchanged(record) && {
                            record.client_information = None;
                            record.tokens = None;
                            true
                        }
                    })
                    .await
            }
            RefreshFailure::SignInRequired | RefreshFailure::Transient => Ok(false),
        };
        match cleared {
            Ok(true) => self.core.bump_identity(&server.id),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(server_id = %server.id, %error, "could not clear rejected MCP credentials");
            }
        }
        self.core.changed(&server.id);
    }

    async fn exchange_refresh(
        &self,
        server: &OAuthServer,
        record: &CredentialRecord,
    ) -> Result<(), RefreshFailure> {
        // Only a completed sign-in leaves a redirect behind.
        let Some(redirect_uri) = record.redirect_uri.clone() else {
            return Err(RefreshFailure::SignInRequired);
        };
        let discovery = self
            .core
            .discovery(server, record)
            .await
            .map_err(|_| RefreshFailure::Transient)?;
        let issuer = discovery.issuer();
        let resource =
            wire::resource(&server.url, &discovery).map_err(|_| RefreshFailure::Transient)?;
        let client = self
            .core
            .client_information(server, record, &redirect_uri, &issuer, None)
            .await
            .map_err(|_| RefreshFailure::Transient)?
            .ok_or(RefreshFailure::SignInRequired)?;
        let tokens = record.tokens.as_ref().and_then(Value::as_object);
        if let Some(saved) = tokens
            .and_then(|tokens| tokens.get("issuer"))
            .and_then(Value::as_str)
            && !issuers_match(saved, &issuer)
        {
            return Err(RefreshFailure::SignInRequired);
        }
        let refresh_token = tokens
            .and_then(|tokens| tokens.get("refresh_token"))
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .ok_or(RefreshFailure::SignInRequired)?
            .to_owned();
        let params = vec![
            ("grant_type", "refresh_token".to_owned()),
            ("refresh_token", refresh_token.clone()),
        ];
        let response = wire::token_request(
            &self.core.http,
            &discovery,
            &client,
            params,
            resource.as_deref(),
        )
        .await
        .map_err(|error| match error {
            TokenError::OAuth { code, .. } if code == "invalid_grant" => {
                RefreshFailure::GrantRejected
            }
            TokenError::OAuth { code, .. }
                if code == "invalid_client" || code == "unauthorized_client" =>
            {
                RefreshFailure::ClientRejected
            }
            _ => RefreshFailure::Transient,
        })?;
        self.core
            .save_tokens(
                &server.id,
                &redirect_uri,
                Some(refresh_token),
                response,
                &issuer,
            )
            .await
            .map(drop)
            .map_err(|_| RefreshFailure::Transient)
    }

    /// Runs `edit`, such as a change to the server's endpoint that drops
    /// its credentials, while no token write for the server is under way,
    /// so a refresh for the old endpoint lands before it or not at all.
    pub async fn exclusive<T>(&self, server_id: &str, edit: impl Future<Output = T>) -> T {
        let lock = lock_for(&self.core.write_locks, server_id);
        let _guard = lock.lock().await;
        edit.await
    }
}

/// A record's saved refresh token.
fn refresh_token(record: &CredentialRecord) -> Option<&str> {
    record
        .tokens
        .as_ref()
        .and_then(|tokens| tokens.get("refresh_token"))
        .and_then(Value::as_str)
}
