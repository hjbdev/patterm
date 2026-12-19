//! Sign-in against the in-process mock: DCR, CIMD, fallback, pasted
//! callbacks and the error messages people see.

#![allow(clippy::unwrap_used)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use patterm_mcp_client::{
    Auth, DEFAULT_CLIENT_METADATA_URL, OAuth, OAuthOptions, ServerConfig, ServerSource, Tokens,
    TokensOptions, Transport, Via, client_metadata_url_from_env,
};
use serde_json::Value;
use support::*;

struct Harness {
    mock: Mock,
    store: Arc<MemoryStore>,
    tokens: Tokens,
    /// The settings the store holds, as a connection would have read them.
    server: ServerConfig,
    oauth: OAuth,
    changes: Arc<AtomicUsize>,
}

async fn harness(
    config: Config,
    public_origin: Option<&str>,
    client: Option<(&str, Option<&str>)>,
) -> Harness {
    let mock = Mock::start(config).await;
    let server = oauth_server(&mock, client);
    let store = Arc::new(MemoryStore::default());
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = changes.clone();
    let tokens = Tokens::with_options(
        store.clone(),
        servers(server.clone()),
        TokensOptions {
            on_changed: Some(Arc::new(move |_| {
                counter.fetch_add(1, Ordering::SeqCst);
            })),
            clock: None,
        },
    );
    let oauth = OAuth::new(
        &tokens,
        OAuthOptions {
            public_origin: public_origin.map(str::to_owned),
            client_metadata_url: Some(CIMD_URL.to_owned()),
        },
    )
    .unwrap();
    Harness {
        mock,
        store,
        tokens,
        server,
        oauth,
        changes,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn loopback_sign_in_registers_and_completes_through_the_listener() {
    let h = harness(Config::default(), None, None).await;
    let start = h.oauth.start(SERVER_ID, Via::Loopback).await.unwrap();
    assert!(start.loopback);
    assert!(start.redirect_uri.starts_with("http://127.0.0.1:"));
    assert!(start.redirect_uri.ends_with("/callback"));
    assert!(h.oauth.status(SERVER_ID).await.unwrap().pending.is_some());

    let params = query(&start.authorization_url);
    assert_eq!(params["client_id"], "dcr-client");
    assert_eq!(params["scope"], "read write offline_access");
    assert_eq!(params["prompt"], "consent");
    assert_eq!(params["code_challenge_method"], "S256");
    assert_eq!(params["resource"], h.mock.mcp_url());

    let registration = h.mock.with(|state| state.evidence.registrations[0].clone());
    assert_eq!(registration["client_name"], "Patterm");
    assert_eq!(registration["application_type"], "native");
    assert_eq!(registration["token_endpoint_auth_method"], "none");
    assert_eq!(registration["scope"], "read write offline_access");

    // The browser lands on the loopback listener, which completes it.
    let location = authorise(&start.authorization_url).await;
    let page = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(&location)
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), 200);
    assert!(page.text().await.unwrap().contains("Signed in to Mock"));

    let row = h.store.get();
    assert_eq!(
        row.redirect_uri.as_deref(),
        Some(start.redirect_uri.as_str())
    );
    let client = row.client_information.unwrap();
    assert_eq!(client["client_id"], "dcr-client");
    assert_eq!(client["issuer"], Value::String(h.mock.issuer()));
    assert!(client.get("registration_access_token").is_none());
    let tokens = row.tokens.unwrap();
    assert_eq!(tokens["access_token"], "at-1");
    assert_eq!(tokens["refresh_token"], "rt-1");
    assert_eq!(tokens["issuer"], Value::String(h.mock.issuer()));
    assert!(tokens["expires_at"].as_i64().is_some());
    assert!(tokens.get("vendor_extra").is_none());
    assert!(row.discovery_state.unwrap()["authorizationServerMetadata"].is_object());

    let status = h.oauth.status(SERVER_ID).await.unwrap();
    assert!(status.signed_in && status.pending.is_none());
    let headers = h.tokens.headers(&h.server, None).await.unwrap();
    assert_eq!(headers["Authorization"], "Bearer at-1");
    assert!(h.changes.load(Ordering::SeqCst) >= 2);
}

/// Gives the server new scopes once the mock has exchanged a code.
struct EditedMidway {
    mock: Mock,
    server: ServerConfig,
}

#[async_trait::async_trait]
impl ServerSource for EditedMidway {
    async fn server(&self, _: &str) -> Option<ServerConfig> {
        let mut server = self.server.clone();
        if self.mock.with(|state| state.evidence.exchanges) > 0
            && let Transport::Http {
                auth: Auth::Oauth { scopes, .. },
                ..
            } = &mut server.transport
        {
            *scopes = Some("read".to_owned());
        }
        Some(server)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_for_changed_settings_is_dropped() {
    let mock = Mock::start(Config::default()).await;
    let store = Arc::new(MemoryStore::default());
    let source = EditedMidway {
        server: oauth_server(&mock, None),
        mock: mock.clone(),
    };
    let tokens = Tokens::with_options(
        store.clone(),
        Arc::new(source),
        TokensOptions {
            on_changed: None,
            clock: None,
        },
    );
    let oauth = OAuth::new(
        &tokens,
        OAuthOptions {
            public_origin: Some(PUBLIC_ORIGIN.to_owned()),
            client_metadata_url: Some(CIMD_URL.to_owned()),
        },
    )
    .unwrap();
    let start = oauth.start(SERVER_ID, Via::Auto).await.unwrap();
    let location = authorise(&start.authorization_url).await;
    let error = oauth.complete(&location).await.unwrap_err().to_string();
    assert!(error.contains("settings changed"), "{error}");
    assert_eq!(mock.with(|state| state.evidence.exchanges), 1);
    assert!(store.get().tokens.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pasted_callback_completes_once() {
    let h = harness(Config::default(), Some(PUBLIC_ORIGIN), None).await;
    let start = h.oauth.start(SERVER_ID, Via::Auto).await.unwrap();
    assert_eq!(
        start.redirect_uri,
        format!("{PUBLIC_ORIGIN}/oauth/mcp/callback")
    );
    assert!(!start.loopback);
    let registration = h.mock.with(|state| state.evidence.registrations[0].clone());
    assert_eq!(registration["application_type"], "web");

    let location = authorise(&start.authorization_url).await;
    assert!(h.oauth.matches(&location));
    let done = h.oauth.complete(&format!("  {location} ")).await.unwrap();
    assert_eq!(done.name, "Mock");
    assert_eq!(h.mock.with(|state| state.evidence.exchanges), 1);

    // Consumed: the same address doesn't sign in twice.
    let again = h.oauth.complete(&location).await.unwrap_err().to_string();
    assert!(
        again.contains("does not belong to a sign-in in progress"),
        "{again}"
    );
    assert!(!h.oauth.matches(&location));
}

#[tokio::test(flavor = "multi_thread")]
async fn completion_errors_read_as_ts_did() {
    let h = harness(Config::default(), Some(PUBLIC_ORIGIN), None).await;
    let unparsable = h
        .oauth
        .complete("not an address")
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(
        unparsable,
        "Paste the full address from the browser, starting with http"
    );

    let start = h.oauth.start(SERVER_ID, Via::Auto).await.unwrap();
    let state = query(&start.authorization_url)["state"].clone();
    let wrong_place = format!("https://elsewhere.invalid/oauth/mcp/callback?state={state}&code=x");
    assert!(!h.oauth.matches(&wrong_place));

    let denied = format!(
        "{}?state={state}&error=access_denied&error_description=Denied+by+user",
        start.redirect_uri
    );
    let message = h.oauth.complete(&denied).await.unwrap_err().to_string();
    assert_eq!(message, "Mock did not complete the sign-in: Denied by user");

    let start = h.oauth.start(SERVER_ID, Via::Auto).await.unwrap();
    let state = query(&start.authorization_url)["state"].clone();
    let codeless = format!("{}?state={state}", start.redirect_uri);
    let message = h.oauth.complete(&codeless).await.unwrap_err().to_string();
    assert_eq!(message, "The address has no authorization code");
    assert!(!h.store.get().signed_in());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_origin_registration_falls_back_to_loopback_cimd() {
    let config = Config {
        dcr: Dcr::Reject,
        cimd: true,
        challenge_scope: "read",
        resource_scopes: vec!["read", "write", "admin"],
        ..Config::default()
    };
    let h = harness(config, Some(PUBLIC_ORIGIN), None).await;
    let start = h.oauth.start(SERVER_ID, Via::Auto).await.unwrap();
    assert!(start.loopback, "{}", start.redirect_uri);
    let params = query(&start.authorization_url);
    assert_eq!(params["client_id"], CIMD_URL);
    // Clerk pins a CIMD client's first scopes, so ask for all of them.
    assert_eq!(params["scope"], "read write admin offline_access");
    assert_eq!(h.mock.with(|state| state.evidence.registrations.len()), 1);
    let client = h.store.get().client_information.unwrap();
    assert_eq!(client["client_id"], CIMD_URL);
    assert_eq!(client["issuer"], Value::String(h.mock.issuer()));
}

#[tokio::test(flavor = "multi_thread")]
async fn loopback_uses_cimd_without_registering() {
    let config = Config {
        cimd: true,
        ..Config::default()
    };
    let h = harness(config, None, None).await;
    let start = h.oauth.start(SERVER_ID, Via::Loopback).await.unwrap();
    assert_eq!(query(&start.authorization_url)["client_id"], CIMD_URL);
    assert!(h.mock.with(|state| state.evidence.registrations.is_empty()));
}

#[tokio::test(flavor = "multi_thread")]
async fn registration_failures_explain_themselves() {
    let h = harness(
        Config {
            dcr: Dcr::Unavailable,
            ..Config::default()
        },
        Some(PUBLIC_ORIGIN),
        None,
    )
    .await;
    let message = h
        .oauth
        .start(SERVER_ID, Via::Auto)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.starts_with("Mock does not allow automatic sign-in registration."),
        "{message}"
    );

    let h = harness(
        Config {
            dcr: Dcr::Reject,
            ..Config::default()
        },
        Some(PUBLIC_ORIGIN),
        None,
    )
    .await;
    let message = h
        .oauth
        .start(SERVER_ID, Via::Auto)
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(
        message,
        "Mock refused Patterm's sign-in registration (HTTP 400)"
    );

    // A network failure isn't the server's refusal: no fallback.
    let h = harness(
        Config {
            dcr: Dcr::Unreachable,
            cimd: true,
            ..Config::default()
        },
        Some(PUBLIC_ORIGIN),
        None,
    )
    .await;
    let message = h
        .oauth
        .start(SERVER_ID, Via::Auto)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.starts_with("Could not sign in to Mock"),
        "{message}"
    );
    assert!(h.oauth.status(SERVER_ID).await.unwrap().pending.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn openid_discovery_is_used_when_rfc8414_is_missing() {
    let h = harness(
        Config {
            rfc8414_missing: true,
            ..Config::default()
        },
        None,
        None,
    )
    .await;
    let start = h.oauth.start(SERVER_ID, Via::Loopback).await.unwrap();
    assert!(
        start
            .authorization_url
            .starts_with(&format!("{}/as/authorize?", h.mock.base))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_configured_client_is_used_and_not_saved() {
    let h = harness(
        Config {
            auth_methods: Some(vec!["client_secret_post"]),
            ..Config::default()
        },
        Some(PUBLIC_ORIGIN),
        Some(("configured-client", Some("synthetic-secret"))),
    )
    .await;
    let start = h.oauth.start(SERVER_ID, Via::Auto).await.unwrap();
    assert_eq!(
        query(&start.authorization_url)["client_id"],
        "configured-client"
    );
    assert!(h.mock.with(|state| state.evidence.registrations.is_empty()));
    let location = authorise(&start.authorization_url).await;
    h.oauth.complete(&location).await.unwrap();
    let (form, authorization) = h
        .mock
        .with(|state| state.evidence.token_requests[0].clone());
    assert_eq!(form["client_id"], "configured-client");
    assert_eq!(form["client_secret"], "synthetic-secret");
    assert!(authorization.is_none());
    assert!(h.store.get().client_information.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_out_and_cancel_forget_state() {
    let h = harness(Config::default(), Some(PUBLIC_ORIGIN), None).await;
    let start = h.oauth.start(SERVER_ID, Via::Auto).await.unwrap();
    let location = authorise(&start.authorization_url).await;
    h.oauth.cancel(SERVER_ID);
    assert!(!h.oauth.matches(&location));
    h.store.put(h.mock.ts_row(0));
    h.oauth.sign_out(SERVER_ID).await.unwrap();
    assert_eq!(h.store.get(), Default::default());
    assert!(!h.oauth.status(SERVER_ID).await.unwrap().signed_in);
}

#[test]
fn the_metadata_url_comes_from_the_environment() {
    assert_eq!(
        client_metadata_url_from_env(None).as_deref(),
        Some(DEFAULT_CLIENT_METADATA_URL)
    );
    assert_eq!(
        client_metadata_url_from_env(Some(" ")).as_deref(),
        Some(DEFAULT_CLIENT_METADATA_URL)
    );
    assert_eq!(client_metadata_url_from_env(Some("off")), None);
    assert_eq!(client_metadata_url_from_env(Some("NONE")), None);
    assert_eq!(
        client_metadata_url_from_env(Some("http://insecure.invalid/doc.json")).as_deref(),
        Some(DEFAULT_CLIENT_METADATA_URL)
    );
    assert_eq!(
        client_metadata_url_from_env(Some("https://custom.invalid/doc.json")).as_deref(),
        Some("https://custom.invalid/doc.json")
    );
}
