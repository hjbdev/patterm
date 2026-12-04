//! The refresh coordinator over TypeScript-written credential rows.

#![allow(clippy::unwrap_used)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use patterm_mcp_client::{CredentialRecord, ServerConfig, Tokens, TokensOptions};
use serde_json::Value;
use support::*;

struct Harness {
    mock: Mock,
    store: Arc<MemoryStore>,
    tokens: Tokens,
    /// The settings the store holds, as a connection would have read them.
    server: ServerConfig,
    clock: TestClock,
    changes: Arc<AtomicUsize>,
}

async fn harness(config: Config) -> Harness {
    let mock = Mock::start(config).await;
    let server = oauth_server(&mock, None);
    let clock = TestClock::new();
    let store = Arc::new(MemoryStore::default());
    store.put(mock.ts_row(clock.now()));
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = changes.clone();
    let tokens = Tokens::with_options(
        store.clone(),
        servers(server.clone()),
        TokensOptions {
            on_changed: Some(Arc::new(move |_| {
                counter.fetch_add(1, Ordering::SeqCst);
            })),
            clock: Some(clock.clock()),
        },
    );
    Harness {
        mock,
        store,
        tokens,
        server,
        clock,
        changes,
    }
}

const EXPIRED: i64 = 3_600_000;

#[tokio::test(flavor = "multi_thread")]
async fn a_ts_row_is_used_as_written() {
    let h = harness(Config::default()).await;
    let before = h.store.get();
    let headers = h.tokens.headers(&h.server, None).await.unwrap();
    assert_eq!(headers["Authorization"], "Bearer at-old");
    assert_eq!(headers["X-Static"], "1");
    assert_eq!(h.mock.with(|state| state.evidence.refreshes), 0);
    // Reading changed nothing, down to key order.
    let after = h.store.get();
    assert_eq!(
        serde_json::to_string(&after.tokens).unwrap(),
        serde_json::to_string(&before.tokens).unwrap()
    );
    assert_eq!(after.expires_at(), before.expires_at());
    assert!(before.to_rmcp().is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_token_the_request_goes_unauthenticated() {
    let h = harness(Config::default()).await;
    h.store.put(CredentialRecord::default());
    let headers = h.tokens.headers(&h.server, None).await.unwrap();
    assert!(!headers.contains_key("Authorization"));
    assert_eq!(headers["X-Static"], "1");
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_expired_requests_share_one_refresh() {
    let h = harness(Config {
        refresh_delay: Duration::from_millis(200),
        ..Config::default()
    })
    .await;
    h.clock.advance(EXPIRED);
    let mut calls = Vec::new();
    for _ in 0..12 {
        let (tokens, server) = (h.tokens.clone(), h.server.clone());
        calls.push(tokio::spawn(async move {
            tokens.headers(&server, None).await.unwrap()
        }));
    }
    for call in calls {
        assert_eq!(call.await.unwrap()["Authorization"], "Bearer at-1");
    }
    assert_eq!(h.mock.with(|state| state.evidence.refreshes), 1);
    let (form, _) = h
        .mock
        .with(|state| state.evidence.token_requests[0].clone());
    assert_eq!(form["grant_type"], "refresh_token");
    assert_eq!(form["refresh_token"], "rt-old");
    assert_eq!(form["client_id"], "dcr-client");
    assert_eq!(form["resource"], h.mock.mcp_url());
    let tokens = h.store.get().tokens.unwrap();
    assert_eq!(tokens["refresh_token"], "rt-1");
    assert_eq!(tokens["expires_at"], Value::from(h.clock.now() + 3_600_000));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_bearer_refreshes_once_and_stale_rejections_reuse_it() {
    let h = harness(Config::default()).await;
    let first = h.tokens.headers(&h.server, Some("at-old")).await.unwrap();
    assert_eq!(first["Authorization"], "Bearer at-1");
    // Another request that was refused with the old token gets the new one.
    let second = h.tokens.headers(&h.server, Some("at-old")).await.unwrap();
    assert_eq!(second["Authorization"], "Bearer at-1");
    assert_eq!(h.mock.with(|state| state.evidence.refreshes), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_near_expiry_refreshes_in_the_background() {
    let h = harness(Config {
        refresh_delay: Duration::from_millis(100),
        ..Config::default()
    })
    .await;
    h.clock.advance(EXPIRED - 30_000);
    let headers = h.tokens.headers(&h.server, None).await.unwrap();
    assert_eq!(headers["Authorization"], "Bearer at-old");
    for _ in 0..50 {
        if h.store.get().access_token() == Some("at-1") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(h.store.get().access_token(), Some("at-1"));
    assert_eq!(h.mock.with(|state| state.evidence.refreshes), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_grant_signs_out() {
    let h = harness(Config {
        refresh: RefreshMode::InvalidGrant,
        ..Config::default()
    })
    .await;
    h.clock.advance(EXPIRED);
    let headers = h.tokens.headers(&h.server, None).await.unwrap();
    assert!(!headers.contains_key("Authorization"));
    let row = h.store.get();
    assert!(row.tokens.is_none());
    assert!(row.client_information.is_some());
    assert_eq!(h.changes.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn transient_failures_keep_the_tokens() {
    let h = harness(Config {
        refresh: RefreshMode::ServerError,
        ..Config::default()
    })
    .await;
    h.clock.advance(EXPIRED);
    let headers = h.tokens.headers(&h.server, None).await.unwrap();
    assert_eq!(headers["Authorization"], "Bearer at-old");
    assert_eq!(h.store.get().access_token(), Some("at-old"));
    assert_eq!(h.changes.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rotation_without_a_refresh_token_keeps_the_old_one() {
    let h = harness(Config {
        refresh: RefreshMode::OmitRefreshToken,
        ..Config::default()
    })
    .await;
    h.clock.advance(EXPIRED);
    h.tokens.headers(&h.server, None).await.unwrap();
    let tokens = h.store.get().tokens.unwrap();
    assert_eq!(tokens["access_token"], "at-1");
    assert_eq!(tokens["refresh_token"], "rt-old");
    assert_eq!(tokens["issuer"], Value::String(h.mock.issuer()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_row_without_a_redirect_is_not_refreshed() {
    let h = harness(Config::default()).await;
    let mut row = h.store.get();
    row.redirect_uri = None;
    h.store.put(row);
    h.clock.advance(EXPIRED);
    let headers = h.tokens.headers(&h.server, None).await.unwrap();
    assert_eq!(headers["Authorization"], "Bearer at-old");
    assert_eq!(h.mock.with(|state| state.evidence.refreshes), 0);
}
