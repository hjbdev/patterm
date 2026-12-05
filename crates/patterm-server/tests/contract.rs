//! Contract tests: the imported password signs in through Laravel's browser
//! session, settings round-trip as the client expects, and the `/api/events`
//! socket keeps its lanes, control gate and bounds. Projects, folder listing
//! and the workbench round-trip as the client expects, and the server refuses
//! work past its request bounds. MCP tools answer agents as the TypeScript
//! server's did, notifications round-trip as the client reads them, and
//! status labels and app search round-trip.
//!
//! The hash golden came from the TypeScript `ServerAccess`
//! (`app/Http/ServerAccess.ts`), bundled with esbuild and run under Node 26:
//! `hashPassword("correct horse ﬁ")`. The TypeScript HMAC cookie is no longer
//! accepted; every browser signs in once through the Laravel session.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL;

use laravel::Application;
use laravel::testing::prelude::*;
use patterm_history::SummaryMask;
use patterm_protocol::remote::{RemoteAccess, RemoteAccessMode};
use patterm_server::access::ServerAccess;
use patterm_server::config::ServerConfig;
use patterm_server::events::DataChanged;
use patterm_server::remote::{self, RouteAction, Tailscale};
use patterm_server::socket::{Access, Caller, Lane, Operations, Sockets};
use patterm_server::{configure, database};
use std::sync::{Arc, Mutex};

const PORT: u16 = 48019;
const HOST: &str = "127.0.0.1:48019";
const ORIGIN: &str = "http://127.0.0.1:48019";

const NODE_HASH: &str =
    "scrypt$32768$8$1$LETN2E8Vi86CUPPfMmmTTg$Y1R0tqYtC22Rl2vgacKAt5bfhr4R-jkwXRJlXUYLN5c";
const NODE_SECRET: &str = "S3cr3t-golden-key_for-patterm-contract-tests-0123456789";
/// A TypeScript `server-access.json` cookie, no longer a valid session.
const OLD_COOKIE: &str = "1700000000000.v2_g6EgIkVTmaP_aojhpa9lxGAI-nlYoxNpjP4iYudI";

struct Server {
    app: Application,
    _data: tempfile::TempDir,
}

/// A booted, migrated server on its own data directory, optionally with a
/// `server-access.json` written by the TypeScript server.
async fn server(access: Option<serde_json::Value>) -> Server {
    server_with(PORT, access, None).await
}

/// As [`server`], on `port`, with `operations` on its socket.
async fn server_with(
    port: u16,
    access: Option<serde_json::Value>,
    operations: Option<Operations>,
) -> Server {
    let data = tempfile::tempdir().expect("data directory");
    if let Some(access) = access {
        std::fs::write(data.path().join("server-access.json"), access.to_string())
            .expect("server-access.json");
    }
    let config = ServerConfig {
        data_dir: data.path().to_path_buf(),
        port,
        public_origin: format!("http://127.0.0.1:{port}"),
        owner_login: None,
        renderer_dir: data.path().join("renderer"),
        app_root: data.path().join("app"),
        browser_idle_retire: None,
        service_data_dir: false,
        listen: vec![[127, 0, 0, 1].into()],
        host_binary: data.path().join("patterm-host"),
        mcp_binary: data.path().join("patterm-mcp"),
        history_home: patterm_server::history::HistoryHome::Isolated(data.path().join("home")),
        origin_from_env: false,
        supervised: false,
    };
    let access = ServerAccess::load(data.path()).expect("access");
    let mut builder = configure(config, access);
    if let Some(operations) = operations {
        builder = builder.with_services(move |app| {
            app.instance(Sockets::new(operations));
        });
    }
    let app = builder.create();
    app.boot().await.expect("boot");
    let migrations = database::migrations();
    app.scope(async || database::migrate(&migrations).await)
        .await
        .expect("migrate");
    // As `serve` does after migrating.
    app.scope(async || patterm_server::projects::ensure_personal_project(data.path()).await)
        .await
        .expect("Personal");
    Server { app, _data: data }
}

async fn call_conversation_output_result(
    server: &Server,
    tools: &patterm_server::mcp::Tools,
    caller: &Arc<patterm_server::mcp::Caller>,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let caller = caller.clone();
    let tool_tools = tools.clone();
    let raw = server
        .app
        .scope(async move || {
            tool_tools
                .get("get_conversation_output")
                .expect("get_conversation_output")
                .run(
                    patterm_server::mcp::Call {
                        caller,
                        tools: tool_tools.clone(),
                    },
                    args,
                )
                .await
        })
        .await
        .map_err(|error| error.to_string())?;
    serde_json::from_str(raw.get()).map_err(|error| error.to_string())
}

async fn call_conversation_output(
    server: &Server,
    tools: &patterm_server::mcp::Tools,
    caller: &Arc<patterm_server::mcp::Caller>,
    args: serde_json::Value,
) -> serde_json::Value {
    call_conversation_output_result(server, tools, caller, args)
        .await
        .expect("conversation output")
}

fn node_access() -> serde_json::Value {
    json!({ "version": 1, "password": NODE_HASH, "secret": NODE_SECRET })
}

/// The session cookie's value from a `Set-Cookie` header.
fn session_cookie(response: &laravel::testing::TestResponse) -> String {
    let set_cookie = response
        .header("set-cookie")
        .unwrap_or_else(|| panic!("set-cookie"));
    let value = set_cookie
        .strip_prefix("patterm_session=")
        .and_then(|rest| rest.split_once(';'))
        .map(|(value, _)| value)
        .expect("cookie value")
        .to_owned();
    assert!(
        value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_alphanumeric()),
        "a Laravel session ID: {value}"
    );
    for attribute in ["Path=/", "Max-Age=31536000", "HttpOnly", "SameSite=Strict"] {
        assert!(
            set_cookie.split(';').any(|part| part.trim() == attribute),
            "{attribute} in {set_cookie}"
        );
    }
    value
}

#[tokio::test]
async fn an_imported_password_signs_in_through_a_laravel_session() {
    let server = server(Some(node_access())).await;
    let app = &server.app;

    let stored_sessions = || async {
        app.scope(async || {
            let count: i64 = laravel::db::connection(database::APP)?
                .query("select count(*) from owner_sessions")
                .scalar()
                .await?
                .expect("count");
            Ok::<_, laravel::Error>(count)
        })
        .await
        .expect("session count")
    };
    assert_eq!(stored_sessions().await, 0);

    // A refused login is checked before Laravel starts a session: no row and
    // no reissued cookie.
    let refused = app
        .post("/api/login")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "password": "correct horse" }))
        .await;
    refused
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Wrong password" }));
    assert!(
        refused.header("set-cookie").is_none(),
        "a refused login must not set a cookie"
    );
    assert_eq!(
        stored_sessions().await,
        0,
        "a refused login must not persist an anonymous session"
    );

    // The TypeScript cookie is not a session ID; a browser with it is refused
    // and reads as signed out.
    app.get("/api/settings/layout")
        .header("host", HOST)
        .header("cookie", format!("other=1; patterm_session={OLD_COOKIE}"))
        .await
        .assert_status(401);
    app.get("/api/session")
        .header("host", HOST)
        .header("cookie", format!("patterm_session={OLD_COOKIE}"))
        .await
        .assert_exact_json(json!({ "password_set": true, "signed_in": false, "tailnet": false }));

    // NFKC: the hash was made from "ﬁ", the sign-in sends "fi".
    let response = app
        .post("/api/login")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "password": "correct horse fi" }))
        .await;
    response
        .assert_ok()
        .assert_exact_json(json!({ "signed_in": true }));
    let cookie = session_cookie(&response);
    let header = format!("other=1; patterm_session={cookie}");

    // The real protected route now answers, and the page carries the state.
    // An ordinary request validates the session but never reissues its cookie.
    let protected = app
        .get("/api/settings/layout")
        .header("host", HOST)
        .header("cookie", &header)
        .await;
    protected.assert_ok();
    assert!(
        protected.header("set-cookie").is_none(),
        "an ordinary request must not reissue the session cookie"
    );
    let session = app
        .get("/api/session")
        .header("host", HOST)
        .header("cookie", &header)
        .await;
    session.assert_exact_json(json!({ "password_set": true, "signed_in": true, "tailnet": false }));
    assert!(
        session.header("set-cookie").is_none(),
        "a session read must not reissue the session cookie"
    );

    // The page carries the same state, so it starts signed in without asking.
    let renderer = server._data.path().join("renderer");
    std::fs::create_dir_all(&renderer).expect("renderer");
    std::fs::write(
        renderer.join("index.html"),
        "<html><head></head><body></body></html>",
    )
    .expect("index");
    let page = app
        .get("/")
        .header("host", HOST)
        .header("cookie", &header)
        .await;
    page.assert_ok();
    assert!(
        page.text().contains(r#"&quot;signed_in&quot;:true"#),
        "{}",
        page.text()
    );
    assert!(
        page.header("set-cookie").is_none(),
        "a page load must not reissue the session cookie"
    );
    let page = app.get("/").header("host", HOST).await;
    page.assert_ok();
    assert!(
        page.text().contains(r#"&quot;signed_in&quot;:false"#),
        "{}",
        page.text()
    );

    // Health carries the cookie back but never starts a session for it.
    let health = app
        .get("/health")
        .header("host", HOST)
        .header("cookie", &header)
        .await;
    health.assert_ok();
    assert!(
        health.header("set-cookie").is_none(),
        "health must not write a session"
    );

    // A second browser signs in separately.
    let second = app
        .post("/api/login")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "password": "correct horse fi" }))
        .await;
    second.assert_ok();
    let second_cookie = session_cookie(&second);
    assert_ne!(cookie, second_cookie);

    // Logging out invalidates the first session only. A copy of its cookie no
    // longer works; the second browser stays signed in. Logout is a lifecycle
    // change, so it does send the browser its new empty cookie.
    let logged_out = app
        .post("/api/logout")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("cookie", &header)
        .await;
    logged_out
        .assert_ok()
        .assert_exact_json(json!({ "signed_in": false }));
    assert!(
        logged_out.header("set-cookie").is_some(),
        "logout must send the fresh session cookie"
    );
    app.get("/api/settings/layout")
        .header("host", HOST)
        .header("cookie", &header)
        .await
        .assert_status(401);
    app.get("/api/settings/layout")
        .header("host", HOST)
        .header("cookie", format!("patterm_session={second_cookie}"))
        .await
        .assert_ok();

    // The old absolute one-year limit still applies, even though Laravel
    // refreshes an active session's row on every request.
    let payload: Option<String> = app
        .scope(async || {
            laravel::db::connection(database::APP)?
                .query("select payload from owner_sessions where id = ?")
                .bind(&second_cookie)
                .scalar()
                .await
        })
        .await
        .expect("session payload");
    let mut payload: serde_json::Value =
        serde_json::from_str(&payload.expect("the second session's row")).expect("payload");
    let issued = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs()
        - 366 * 24 * 60 * 60;
    payload["patterm"]["owner"]["issued_at"] = json!(issued);
    let payload = payload.to_string();
    app.scope(async || {
        laravel::db::connection(database::APP)?
            .query("update owner_sessions set payload = ? where id = ?")
            .bind(&payload)
            .bind(&second_cookie)
            .statement()
            .await?;
        Ok::<_, laravel::Error>(())
    })
    .await
    .expect("age the session");
    app.get("/api/settings/layout")
        .header("host", HOST)
        .header("cookie", format!("patterm_session={second_cookie}"))
        .await
        .assert_status(401);
    app.get("/api/session")
        .header("host", HOST)
        .header("cookie", format!("patterm_session={second_cookie}"))
        .await
        .assert_exact_json(json!({ "password_set": true, "signed_in": false, "tailnet": false }));
}

#[tokio::test]
async fn rotating_the_password_closes_sockets_and_revokes_other_sessions() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let origin = format!("http://127.0.0.1:{port}");
    let host = format!("127.0.0.1:{port}");
    let server = server_with(port, Some(node_access()), Some(lane_operations())).await;
    let app = &server.app;
    let router = app.clone().into_router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });

    let first = app
        .post("/api/login")
        .header("host", &host)
        .header("origin", &origin)
        .json(json!({ "password": "correct horse fi" }))
        .await;
    first.assert_ok();
    let first_cookie = session_cookie(&first);
    let second = app
        .post("/api/login")
        .header("host", &host)
        .header("origin", &origin)
        .json(json!({ "password": "correct horse fi" }))
        .await;
    second.assert_ok();
    let second_cookie = session_cookie(&second);

    // Both browsers hold authenticated sockets.
    let first_header = format!("patterm_session={first_cookie}");
    let second_header = format!("patterm_session={second_cookie}");
    let mut first_socket = Client::connect_with_cookie(port, Some(&origin), Some(&first_header))
        .await
        .expect("first socket");
    let mut second_socket = Client::connect_with_cookie(port, Some(&origin), Some(&second_header))
        .await
        .expect("second socket");
    assert_eq!(
        first_socket.call("nope", json!({})).await["error"],
        "Unknown operation"
    );
    assert_eq!(
        second_socket.call("nope", json!({})).await["error"],
        "Unknown operation"
    );

    // Changing the password as the first browser closes every live socket,
    // gives that browser a fresh session, and revokes the second's session.
    let rotated = app
        .post("/api/access/password")
        .header("host", &host)
        .header("origin", &origin)
        .header("cookie", &first_header)
        .json(json!({
            "current": "correct horse fi",
            "password": "correct horse battery"
        }))
        .await;
    rotated
        .assert_ok()
        .assert_exact_json(json!({ "password_set": true }));
    let rotated_cookie = session_cookie(&rotated);
    assert_ne!(rotated_cookie, first_cookie);
    assert_eq!(first_socket.close_code().await, Some(4001));
    assert_eq!(second_socket.close_code().await, Some(4001));

    for cookie in [&first_cookie, &second_cookie] {
        app.get("/api/settings/layout")
            .header("host", &host)
            .header("cookie", format!("patterm_session={cookie}"))
            .await
            .assert_status(401);
    }
    app.get("/api/settings/layout")
        .header("host", &host)
        .header("cookie", format!("patterm_session={rotated_cookie}"))
        .await
        .assert_ok();

    // A reconnect with the revoked cookie is refused; the changing browser's
    // new one is accepted.
    assert!(
        Client::connect_with_cookie(port, Some(&origin), Some(&second_header))
            .await
            .is_err()
    );
    let mut reconnected = Client::connect_with_cookie(
        port,
        Some(&origin),
        Some(&format!("patterm_session={rotated_cookie}")),
    )
    .await
    .expect("reconnect");
    assert_eq!(
        reconnected.call("nope", json!({})).await["error"],
        "Unknown operation"
    );

    // A refused password change leaves the browser's cookie alone: only a
    // successful lifecycle change may reissue it.
    let refused = app
        .post("/api/access/password")
        .header("host", &host)
        .header("origin", &origin)
        .header("cookie", format!("patterm_session={rotated_cookie}"))
        .json(json!({
            "current": "not the password",
            "password": "another password"
        }))
        .await;
    refused
        .assert_status(422)
        .assert_exact_json(json!({ "message": "The current password is wrong" }));
    assert!(
        refused.header("set-cookie").is_none(),
        "a refused password change must not reissue the cookie"
    );

    // The new password signs in a fresh browser.
    app.post("/api/login")
        .header("host", &host)
        .header("origin", &origin)
        .json(json!({ "password": "correct horse battery" }))
        .await
        .assert_ok();
}

/// The owner UI's peer link authenticates as a host; it is not a browser
/// session. A browser with no session is refused, while a `client.api`
/// request carrying the link's marker reaches the same owner route.
#[tokio::test]
async fn an_authenticated_peer_reaches_owner_routes_without_a_browser_session() {
    let server = server(Some(node_access())).await;
    server
        .app
        .get("/api/projects")
        .header("host", HOST)
        .await
        .assert_status(401);

    let routes = server.app.clone().into_router();
    let sockets = server.app.resolve::<Sockets>().await;
    let peers = server.app.resolve::<patterm_server::pairing::Peers>().await;
    patterm_server::relay::start(&peers, Sockets::clone(&sockets), routes);
    let caller = patterm_server::pairing::PeerCaller {
        host_id: "host_a".to_owned(),
        name: "workstation".to_owned(),
        generation: 1,
    };
    let listed = server
        .app
        .scope(async || {
            patterm_server::relay::serve::api(
                &peers,
                &caller,
                json!({ "method": "GET", "path": "/api/projects" }),
            )
            .await
        })
        .await
        .expect("the relayed owner read runs");
    assert!(
        listed
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["id"] == "project_personal")),
        "{listed}"
    );
}

#[test]
fn an_access_file_without_a_password_field_is_refused() {
    let data = tempfile::tempdir().expect("data directory");
    let file = data.path().join("server-access.json");
    let write = |access: serde_json::Value| {
        std::fs::write(&file, access.to_string()).expect("server-access.json");
    };

    write(json!({ "version": 1, "secret": NODE_SECRET }));
    assert!(ServerAccess::load(data.path()).is_err());

    // An explicit null is deliberate passwordless mode, as in TypeScript.
    write(json!({ "version": 1, "password": null, "secret": NODE_SECRET }));
    let access = ServerAccess::load(data.path()).expect("passwordless");
    assert!(!access.password_set());
    assert!(access.allows(false));

    write(node_access());
    let access = ServerAccess::load(data.path()).expect("with a password");
    assert!(!access.allows(false));
    assert!(access.allows(true));
}

/// Presets, models and transcript images as the client reads them. The
/// shapes are the TypeScript server's (`HarnessPresets`, `ModelCatalog`,
/// `integrated_image`), written from its schemas; the agent-facing replies
/// are goldened in `goldens/mcp`.
#[tokio::test]
async fn harness_settings_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let images = server._data.path().join("transcript-images");
    app.scope(async || {
        let events = laravel::event::fake();
        let get = |path: String| app.get(&path).header("host", HOST);
        let put = |body: serde_json::Value| {
            app.put("/api/settings/harness-presets")
                .header("host", HOST)
                .header("origin", ORIGIN)
                .json(body)
        };
        let seeded: Vec<_> = ["claude", "codex", "opencode", "agy"]
            .iter()
            .map(|harness| json!({ "id": format!("preset_default_{harness}"), "harness": harness, "name": "Default", "model": null, "reasoning": null, "serviceTier": null, "look": null }))
            .collect();
        get("/api/settings/harness-presets".into())
            .await
            .assert_ok()
            .assert_exact_json(json!({
                "presets": seeded,
                "defaultPresetIdByHarness": { "claude": "preset_default_claude", "codex": "preset_default_codex", "opencode": "preset_default_opencode", "agy": "preset_default_agy" }
            }));

        for refused in [
            json!({ "presets": [{ "id": "a", "harness": "claude", "name": "x", "reasoning": "high" }] }),
            json!({ "presets": [{ "id": "a", "harness": "claude", "name": "x", "model": "m", "serviceTier": "priority" }] }),
            json!({ "presets": [{ "id": "a", "harness": "codex", "name": "x" }, { "id": "b", "harness": "codex", "name": "X" }] }),
            json!({ "presets": [{ "id": "a", "harness": "codex", "name": "   " }] }),
            json!({ "presets": [], "defaultPresetIdByHarness": { "codex": "missing" } }),
            json!({ "presets": [{ "id": "a", "harness": "rawpty", "name": "x" }] }),
        ] {
            put(refused).await.assert_status(422);
        }

        // Strings are trimmed, a look this version can't draw reads as none,
        // and unknown fields are dropped.
        let look = json!({ "color": "teal", "shape": "egg", "finish": "soft", "marking": "none", "eyes": "dots", "mouth": "smile", "cheeks": true, "hat": "none", "accent": "pink", "idle": "blink" });
        let saved = json!({
            "presets": [
                { "id": "preset_fast", "harness": "codex", "name": "Fast", "model": "gpt-5.5", "reasoning": "high", "serviceTier": "priority", "look": look },
                { "id": "preset_deep", "harness": "claude", "name": "Deep", "model": null, "reasoning": null, "serviceTier": null, "look": null }
            ],
            "defaultPresetIdByHarness": { "claude": null, "codex": "preset_fast", "opencode": null, "agy": null }
        });
        put(json!({
            "presets": [
                { "id": "preset_fast", "harness": "codex", "name": " Fast ", "model": "gpt-5.5", "reasoning": "high", "serviceTier": "priority", "look": look, "retired": 1 },
                { "id": "preset_deep", "harness": "claude", "name": "Deep", "look": { "color": "chartreuse" } }
            ],
            "defaultPresetIdByHarness": { "codex": "preset_fast" }
        }))
        .await
        .assert_ok()
        .assert_exact_json(&saved);
        get("/api/settings/harness-presets".into()).await.assert_exact_json(&saved);
        events.assert_dispatched_times::<DataChanged>(1);

        get("/api/harnesses/models".into())
            .await
            .assert_ok()
            .assert_exact_json(json!({ "providers": { "claude": null, "codex": null, "opencode": null, "agy": null } }));
        get("/api/harnesses".into()).await.assert_ok().assert_exact_json(json!({ "harnesses": [] }));

        let png = PNG.split_once(',').expect("data URL").1;
        let bytes = base64::engine::general_purpose::STANDARD.decode(png).expect("PNG");
        let hash: String = sha2::Digest::finalize(sha2::Digest::chain_update(
            <sha2::Sha256 as sha2::Digest>::new(),
            &bytes,
        ))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
        get(format!("/api/transcript-images/{hash}")).await.assert_status(404);
        std::fs::create_dir_all(&images).expect("image directory");
        std::fs::write(
            images.join(format!("{hash}.png")),
            base64::engine::general_purpose::STANDARD.decode(png).expect("PNG"),
        )
        .expect("stored image");
        get(format!("/api/transcript-images/{hash}"))
            .await
            .assert_ok()
            .assert_exact_json(json!({ "mime": "image/png", "data": png }));
        // A file that isn't what its name says is never served.
        let other = "cd".repeat(32);
        std::fs::write(images.join(format!("{other}.png")), b"GIF89a....").expect("wrong type");
        get(format!("/api/transcript-images/{other}")).await.assert_status(404);
        // Nor one whose bytes don't hash to its name.
        let renamed = "ef".repeat(32);
        std::fs::write(images.join(format!("{renamed}.png")), &bytes).expect("renamed");
        get(format!("/api/transcript-images/{renamed}")).await.assert_status(404);
        get("/api/transcript-images/..%2Fapp.db".into()).await.assert_status(404);
        Ok::<_, laravel::Error>(())
    })
    .await
    .expect("round trip");
}

#[tokio::test]
async fn settings_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    app.scope(async || {
        let events = laravel::event::fake();
        let defaults = json!({
            "uiFont": { "preset": "inter", "customFamily": "" },
            "terminalFont": { "preset": "jetbrains-nerd", "customFamily": "" },
            "terminalFontSizePx": 14,
            "mobileTerminalFontSizePx": 12,
            "terminalContainer": true,
            "conversationFontSizePx": 14,
            "mobileConversationFontSizePx": 14,
            "conversationWidth": "default",
            "conversationBreakout": "off",
            "conversationToolNames": false,
            "historyImportToasts": true,
            "diffViewer": "drawer",
            "personalProject": false
        });
        let get = |path: &'static str| app.get(path).header("host", HOST);
        let put = |path: &'static str, body: serde_json::Value| {
            app.put(path).header("host", HOST).header("origin", ORIGIN).json(body)
        };
        get("/api/settings/appearance").await.assert_ok().assert_exact_json(&defaults);
        get("/api/settings/layout").await.assert_exact_json(json!({ "terminalWidthPercent": 100 }));
        get("/api/settings/sidebar")
            .await
            .assert_exact_json(json!({ "projects": [], "sections": [], "knownProjects": [], "knownSections": [] }));

        // Missing fields take defaults, unknown ones are dropped, sizes round
        // after the range check, and a custom family is trimmed.
        let mut saved = defaults.clone();
        saved["terminalFont"] = json!({ "preset": "comic-mono", "customFamily": "Iosevka Term" });
        saved["terminalFontSizePx"] = json!(24);
        saved["conversationFontSizePx"] = json!(14);
        saved["personalProject"] = json!(true);
        put(
            "/api/settings/appearance",
            json!({
                "terminalFont": { "preset": "comic-mono", "customFamily": "  Iosevka Term " },
                "terminalFontSizePx": 23.6,
                "conversationFontSizePx": 13.5,
                "personalProject": true,
                "retired": "ignored"
            }),
        )
        .await
        .assert_ok()
        .assert_exact_json(&saved);
        get("/api/settings/appearance").await.assert_exact_json(&saved);

        for refused in [
            json!({ "terminalFontSizePx": 24.4 }),
            json!({ "terminalFontSizePx": "14" }),
            json!({ "diffViewer": "tree" }),
            json!({ "uiFont": { "customFamily": "x".repeat(241) } }),
        ] {
            put("/api/settings/appearance", refused).await.assert_status(422);
        }
        get("/api/settings/appearance").await.assert_exact_json(&saved);

        put("/api/settings/layout", json!({ "terminalWidthPercent": 99.5 }))
            .await
            .assert_exact_json(json!({ "terminalWidthPercent": 100 }));
        put("/api/settings/layout", json!({ "terminalWidthPercent": 29.5 })).await.assert_status(422);
        let sidebar = json!({ "projects": ["project_1"], "sections": ["todos"], "knownProjects": ["project_1"], "knownSections": [] });
        put("/api/settings/sidebar", sidebar.clone()).await.assert_exact_json(&sidebar);
        get("/api/settings/sidebar").await.assert_exact_json(&sidebar);

        // Appearance and sidebar changes refresh the workbench; the layout is
        // each browser's own.
        events.assert_dispatched_times::<DataChanged>(2);

        // A stored value that no longer reads gives the defaults.
        laravel::db::connection(database::APP)
            .expect("writer")
            .query("update settings set value = ? where key = 'ui.appearance.v1'")
            .bind(r#"{"terminalFontSizePx": 99}"#)
            .statement()
            .await
            .expect("overwrite");
        get("/api/settings/appearance").await.assert_exact_json(&defaults);

        // Usage: the plans, and the summary for each range the page offers.
        let plans = json!({
            "currency": "GBP",
            "usdRate": 0.764,
            "plans": { "claude": null, "codex": null, "agy": null },
            "runawayAlerts": true
        });
        get("/api/settings/usage-plans").await.assert_ok().assert_exact_json(&plans);
        let mut chosen = plans.clone();
        chosen["currency"] = json!("EUR");
        chosen["plans"]["claude"] = json!(90.0);
        put("/api/settings/usage-plans", json!({ "currency": " eur ", "plans": { "claude": 90 } }))
            .await
            .assert_ok()
            .assert_exact_json(&chosen);
        put("/api/settings/usage-plans", json!({ "usdRate": 0 })).await.assert_status(422);
        get("/api/settings/usage-plans").await.assert_exact_json(&chosen);
        let summary = get("/api/usage?days=7").await.assert_ok().json();
        assert_eq!(summary["days"], json!(7));
        assert_eq!(summary["dayKeys"].as_array().map(Vec::len), Some(7));
        get("/api/usage?days=5").await.assert_status(422);

        // Telemetry is off until turned on with a project key; each opt-in
        // gets a new epoch, and reports under any other are refused.
        let off = json!({ "enabled": false, "apiKey": "", "host": "us", "epoch": null });
        get("/api/settings/telemetry").await.assert_ok().assert_exact_json(&off);
        let report = |epoch: &str| json!({ "epoch": epoch, "clicks": { "Usage:button": 2 }, "views": { "usage": 1 } });
        let post = |path: &'static str, body: serde_json::Value| {
            app.post(path).header("host", HOST).header("origin", ORIGIN).json(body)
        };
        let stray = "00000000-0000-4000-8000-000000000000";
        post("/api/telemetry/record", report(stray))
            .await
            .assert_exact_json(json!({ "accepted": false }));
        let refused = put("/api/settings/telemetry", json!({ "enabled": true, "apiKey": "not-a-key", "host": "eu" })).await;
        refused.assert_status(422);
        assert!(
            refused.json()["errors"]["apiKey"]
                .as_array()
                .is_some_and(|messages| !messages.is_empty()),
            "the validation error names apiKey: {}",
            refused.json()
        );
        // Without a key, turning it on leaves it off.
        put("/api/settings/telemetry", json!({ "enabled": true, "apiKey": "", "host": "eu" }))
            .await
            .assert_exact_json(json!({ "enabled": false, "apiKey": "", "host": "eu", "epoch": null }));
        let on = put("/api/settings/telemetry", json!({ "enabled": true, "apiKey": " phc_test-key ", "host": "eu" }))
            .await
            .assert_ok()
            .json();
        let epoch = on["epoch"].as_str().expect("an epoch").to_owned();
        assert_eq!(on["apiKey"], json!("phc_test-key"));
        let again = put("/api/settings/telemetry", json!({ "enabled": true, "apiKey": "phc_test-key", "host": "us" }))
            .await
            .json();
        assert_eq!(again["epoch"], json!(epoch), "a saved change keeps the opt-in");
        post("/api/telemetry/record", report(stray))
            .await
            .assert_exact_json(json!({ "accepted": false }));
        post("/api/telemetry/record", report(&epoch))
            .await
            .assert_exact_json(json!({ "accepted": true }));
        post("/api/telemetry/record", json!({ "epoch": epoch, "clicks": { "has spaces": 1 } }))
            .await
            .assert_status(422);
        // As Zod read them: optional fields may be left out but not null, and
        // the note's limit is in UTF-16 units.
        for refused in [
            ("/api/telemetry/record", json!({ "epoch": epoch, "app_version": null })),
            ("/api/telemetry/record", json!({ "epoch": epoch, "components": null })),
            ("/api/telemetry/feedback", json!({ "sentiment": "like", "feature": null })),
            ("/api/telemetry/feedback", json!({ "sentiment": "like", "note": "😀".repeat(1001) })),
        ] {
            post(refused.0, refused.1).await.assert_status(422);
        }
        post("/api/telemetry/feedback", json!({ "sentiment": "like", "note": " handy " }))
            .await
            .assert_exact_json(json!({ "accepted": true }));
        // A send holds the opt-in's ID and identifiers, and turned off,
        // nothing is sent.
        let telemetry = laravel::resolve::<patterm_server::telemetry::Telemetry>().await.expect("telemetry");
        // Whether consent was still in force, and no opt-out acknowledged,
        // as each request reached the transport.
        let opted_out = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let submitted = Arc::new(Mutex::new(Vec::<bool>::new()));
        let http = {
            let (telemetry, opted_out, submitted) = (telemetry.clone(), Arc::clone(&opted_out), Arc::clone(&submitted));
            laravel::http::client::fake().with("*", move |_: &laravel::http::client::Request| {
                let consented = telemetry.enabled() && !opted_out.load(std::sync::atomic::Ordering::SeqCst);
                submitted.lock().expect("submissions").push(consented);
                laravel::http::client::response()
            })
        };
        telemetry.flush().await;
        let sent = http.sent();
        assert_eq!(sent.len(), 1, "one batch");
        assert_eq!(sent[0].url(), "https://us.i.posthog.com/batch/");
        let body: serde_json::Value = sent[0].json().expect("a JSON batch");
        assert_eq!(body["api_key"], json!("phc_test-key"));
        let batch = body["batch"].as_array().expect("events").clone();
        assert!(batch.iter().all(|event| event["distinct_id"] == json!(epoch)
            && event["properties"]["$process_person_profile"] == json!(false)
            && event["properties"]["$geoip_disable"] == json!(true)));
        let named = |name: &str| {
            batch.iter().filter(|event| event["event"] == json!(name)).map(|event| event["properties"].clone()).collect::<Vec<_>>()
        };
        assert_eq!(named("ui_clicked")[0]["feature"], json!("Usage:button"));
        assert_eq!(named("ui_clicked")[0]["count"], json!(2));
        assert_eq!(named("feedback")[0]["note"], json!("handy"));
        assert_eq!(named("telemetry_enabled").len(), 1);
        let channels = named("channel_called");
        assert!(channels.iter().any(|properties| properties["channel"] == json!("PUT /api/settings/telemetry")));
        assert!(channels.iter().all(|properties| !properties["channel"].as_str().unwrap_or("").contains("/telemetry/")));
        assert!(named("feature_inventory")[0]["tools"].as_array().is_some_and(|tools| tools.contains(&json!("usage_summary"))));
        telemetry.flush().await;
        assert_eq!(http.sent().len(), 1, "nothing new, nothing sent");
        put("/api/settings/telemetry", json!({ "enabled": false, "apiKey": "phc_test-key", "host": "us" }))
            .await
            .assert_exact_json(json!({ "enabled": false, "apiKey": "phc_test-key", "host": "us", "epoch": null }));
        post("/api/telemetry/feedback", json!({ "sentiment": "dislike" }))
            .await
            .assert_exact_json(json!({ "accepted": false }));
        telemetry.flush().await;
        assert_eq!(http.sent().len(), 1, "off sends nothing");
        let reopened = put("/api/settings/telemetry", json!({ "enabled": true, "apiKey": "phc_test-key", "host": "us" }))
            .await
            .json();
        assert_ne!(reopened["epoch"], json!(epoch), "turning it on again starts a new opt-in");
        // Opting out while a send gathers and submits: the opt-out waits for
        // the send, so nothing reaches the transport after it is acknowledged,
        // and what goes out carries the opt-in it was gathered under.
        let reopened = reopened["epoch"].as_str().expect("a new epoch").to_owned();
        let before = http.sent().len();
        let opt_out = patterm_protocol::telemetry::TelemetrySettingsUpdate {
            enabled: false,
            api_key: "phc_test-key".into(),
            host: patterm_protocol::telemetry::TelemetryHost::Us,
        };
        let ((), off) = tokio::join!(telemetry.flush(), async {
            let off = telemetry.update(opt_out).await;
            opted_out.store(true, std::sync::atomic::Ordering::SeqCst);
            off
        });
        assert_eq!(off.expect("opted out").epoch, None);
        assert!(submitted.lock().expect("submissions").iter().all(|consented| *consented), "a request reached the transport after opting out");
        let sent = http.sent();
        for request in &sent[before..] {
            let body: serde_json::Value = request.json().expect("a JSON batch");
            assert!(
                body["batch"].as_array().expect("events").iter().all(|event| event["distinct_id"] == json!(reopened)),
                "each event carries the opt-in it was gathered under"
            );
        }
        let after = sent.len();
        telemetry.flush().await;
        assert_eq!(http.sent().len(), after, "nothing is sent after opting out");

        // Writes need this server's origin.
        app.put("/api/settings/layout")
            .header("host", HOST)
            .json(json!({}))
            .await
            .assert_status(403)
            .assert_exact_json(json!({ "message": "Request origin is not allowed" }));
    })
    .await;
}

#[tokio::test]
async fn auto_summary_settings_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    app.scope(async || {
        let get = |path: &'static str| app.get(path).header("host", HOST);
        let put = |body: serde_json::Value| {
            app.put("/api/settings/auto-summaries")
                .header("host", HOST)
                .header("origin", ORIGIN)
                .json(body)
        };
        run_sql(
            "insert into harness_installations (id, harness, executable_path, version, status, discovered_at, last_checked_at) values
               ('harness_codex', 'codex', '/usr/bin/codex', '1', 'available', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
             insert into projects (id, name, path, created_at, updated_at, kind) values
               ('project_alpha', 'Alpha', '/tmp/alpha', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace');
             insert into processes (id, project_id, kind, name, status, created_at, updated_at,
                 auto_summary, auto_summary_at, auto_summary_provider, auto_summary_model, auto_summary_coverage, auto_status) values
               ('process_1', 'project_alpha', 'agent', 'Agent', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z',
                 'Split the parser.', '2026-12-01T00:01:00.000Z', 'codex', 'gpt-5.6-luna', 'complete', 'Writing tests');
             insert into sessions (id, project_id, process_id, harness, session_role, started_at, auto_title) values
               ('session_1', 'project_alpha', 'process_1', 'codex', 'orchestrator', '2026-12-01T00:00:00.000Z', 'Parser split')",
        )
        .await
        .expect("fixture");

        let defaults = json!({
            "enabled": false,
            "provider": "claude",
            "models": { "claude": "haiku", "codex": "gpt-5.6-luna", "opencode": "gpt-5.6-luna" },
            "reasoning": { "claude": null, "codex": "low" },
            "intervalSeconds": 30,
            "titles": true
        });
        let status: serde_json::Value = get("/api/settings/auto-summaries").await.assert_ok().json();
        assert_eq!(status["settings"], defaults);
        assert_eq!(status["inFlight"], json!(0));
        assert_eq!(
            status["providers"],
            json!([
                { "provider": "claude", "available": false, "reason": "Claude Code was not discovered. Install it and sign in with its native CLI." },
                { "provider": "codex", "available": true, "reason": null },
                { "provider": "opencode", "available": false, "reason": "OpenCode was not discovered. Install it and sign in with its native CLI." }
            ])
        );

        // Turning summaries on needs the provider's CLI.
        put(json!({ "enabled": true }))
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "message": "Claude Code was not discovered. Install it and sign in with its native CLI." }));

        // A save changes only the fields it names, trimming model IDs.
        let mut saved = defaults.clone();
        saved["enabled"] = json!(true);
        saved["provider"] = json!("codex");
        saved["models"]["codex"] = json!("gpt-5.6-mini");
        put(json!({ "enabled": true, "provider": "codex", "models": { "codex": " gpt-5.6-mini " } }))
            .await
            .assert_ok()
            .assert_exact_json(&saved);
        // Null puts a level back to the model's own; one left out stays.
        saved["reasoning"]["codex"] = json!(null);
        put(json!({ "reasoning": { "codex": null } })).await.assert_exact_json(&saved);
        // The whole setting, as the client sends it, reads as a patch too.
        saved["intervalSeconds"] = json!(60);
        put(saved.clone()).await.assert_exact_json(&saved);

        for refused in [
            json!({ "intervalSeconds": 45 }),
            json!({ "models": { "claude": "  " } }),
            json!({ "reasoning": { "claude": "-high" } }),
            json!({ "provider": "opencode" }),
        ] {
            put(refused).await.assert_status(422);
        }
        let status: serde_json::Value = get("/api/settings/auto-summaries").await.json();
        assert_eq!(status["settings"], saved);

        // The workbench shows the recap, and turning titles off clears the
        // titles summaries gave.
        let session = async || {
            let workbench: serde_json::Value = get("/api/workbench").await.assert_ok().json();
            workbench["projects"]
                .as_array()
                .expect("projects")
                .iter()
                .find(|project| project["project"]["id"] == "project_alpha")
                .expect("Alpha")["projectSessions"][0]
                .clone()
        };
        let before = session().await;
        assert_eq!(
            before["summary"],
            json!({
                "coverage": "complete",
                "text": "Split the parser.",
                "status": "Writing tests",
                "generatedAt": "2026-12-01T00:01:00.000Z",
                "provider": "codex",
                "model": "gpt-5.6-luna"
            })
        );
        assert_eq!(before["title"], json!("Parser split"));
        // A refused save writes nothing, titles included.
        put(json!({ "titles": false, "provider": "claude" })).await.assert_status(422);
        assert_eq!(session().await["title"], json!("Parser split"));
        put(json!({ "titles": false })).await.assert_ok();
        assert_eq!(session().await["title"], json!(null));
        // Another panel's edit to a different field keeps titles off.
        saved["titles"] = json!(false);
        saved["intervalSeconds"] = json!(15);
        put(json!({ "intervalSeconds": 15 })).await.assert_exact_json(&saved);
    })
    .await;
}

#[derive(serde::Deserialize)]
struct Args {
    process_id: String,
    #[serde(default)]
    ms: u64,
}

/// Throwaway operations that wait `ms`, so the lanes show in reply order.
fn lane_operations() -> Operations {
    async fn wait(args: &Args, done: &'static str) -> laravel::Result<&'static str> {
        tokio::time::sleep(std::time::Duration::from_millis(args.ms)).await;
        Ok(done)
    }
    let mut operations = Operations::default();
    operations
        .add(
            "subscribe",
            Lane::Ordered,
            Access::Any,
            async |caller: Caller, args: Args| {
                caller.sockets.subscribe(caller.client, &args.process_id)
            },
        )
        .add(
            "take",
            Lane::Ordered,
            Access::Any,
            async |caller: Caller, args: Args| {
                caller.sockets.take_control(caller.client, &args.process_id)
            },
        )
        .add(
            "write",
            Lane::Ordered,
            Access::Controller,
            async |_: Caller, args: Args| wait(&args, "wrote").await,
        )
        .add(
            "send",
            Lane::Interruptible,
            Access::Controller,
            async |_: Caller, args: Args| wait(&args, "sent").await,
        )
        .add(
            "stop",
            Lane::Interrupt,
            Access::Controller,
            async |_: Caller, args: Args| wait(&args, "stopped").await,
        )
        .add(
            "read",
            Lane::Concurrent,
            Access::Any,
            async |_: Caller, args: Args| wait(&args, "read").await,
        );
    operations
}

type Stream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Client {
    stream: Stream,
    next_id: u64,
    events: Vec<serde_json::Value>,
}

impl Client {
    async fn connect(
        port: u16,
        origin: Option<&str>,
    ) -> Result<Self, tokio_tungstenite::tungstenite::Error> {
        Self::connect_with_cookie(port, origin, None).await
    }

    async fn connect_with_cookie(
        port: u16,
        origin: Option<&str>,
        cookie: Option<&str>,
    ) -> Result<Self, tokio_tungstenite::tungstenite::Error> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
        let mut request = format!("ws://127.0.0.1:{port}/api/events")
            .into_client_request()
            .expect("request");
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("origin", origin.parse().expect("origin"));
        }
        if let Some(cookie) = cookie {
            request
                .headers_mut()
                .insert("cookie", cookie.parse().expect("cookie"));
        }
        let (stream, _) = tokio_tungstenite::connect_async(request).await?;
        Ok(Self {
            stream,
            next_id: 0,
            events: Vec::new(),
        })
    }

    async fn send(&mut self, channel: &str, args: serde_json::Value) -> u64 {
        use futures_util::SinkExt as _;
        self.next_id += 1;
        let request = json!({ "id": self.next_id, "channel": channel, "args": args });
        self.stream
            .send(Message::Text(request.to_string().into()))
            .await
            .expect("send");
        self.next_id
    }

    /// The next message, or `None` once the server has closed the socket.
    async fn message(&mut self) -> Option<Message> {
        use futures_util::StreamExt as _;
        let next = tokio::time::timeout(std::time::Duration::from_secs(5), self.stream.next())
            .await
            .expect("the server answers within 5 s");
        next.and_then(Result::ok)
    }

    /// The next `count` replies in arrival order; events go to `events`.
    async fn replies(&mut self, count: usize) -> Vec<serde_json::Value> {
        let mut replies = Vec::new();
        while replies.len() < count {
            let text = match self.message().await {
                Some(Message::Text(text)) => text,
                Some(Message::Close(_)) | None => panic!("the socket closed with replies due"),
                Some(_) => continue,
            };
            let message: serde_json::Value = serde_json::from_str(&text).expect("JSON");
            if message.get("event").is_some() {
                self.events.push(message);
            } else {
                replies.push(message);
            }
        }
        replies
    }

    async fn call(&mut self, channel: &str, args: serde_json::Value) -> serde_json::Value {
        let id = self.send(channel, args).await;
        let reply = self.replies(1).await.remove(0);
        assert_eq!(reply["id"], id);
        reply
    }

    /// Reads to the end. Returns the close code the server sent, if any.
    async fn close_code(&mut self) -> Option<u16> {
        loop {
            match self.message().await {
                Some(Message::Close(frame)) => return frame.map(|frame| frame.code.into()),
                Some(_) => {}
                None => return None,
            }
        }
    }
}

use tokio_tungstenite::tungstenite::Message;

fn ids(replies: &[serde_json::Value]) -> Vec<u64> {
    replies
        .iter()
        .map(|reply| reply["id"].as_u64().expect("id"))
        .collect()
}

#[tokio::test]
async fn the_socket_keeps_its_lanes_gate_and_bounds() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let origin = format!("http://127.0.0.1:{port}");
    let server = server_with(port, None, Some(lane_operations())).await;
    let app = &server.app;
    let router = app.clone().into_router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    let p = |extra: serde_json::Value| {
        let mut args = json!({ "process_id": "process_1" });
        args.as_object_mut()
            .expect("object")
            .extend(extra.as_object().expect("object").clone());
        args
    };

    // A socket's requests write, so it needs an Origin, and this one.
    assert!(Client::connect(port, None).await.is_err());
    assert!(
        Client::connect(port, Some("http://evil.example"))
            .await
            .is_err()
    );
    let mut a = Client::connect(port, Some(&origin)).await.expect("a");
    let mut b = Client::connect(port, Some(&origin)).await.expect("b");

    let unknown = a.call("nope", json!({})).await;
    assert_eq!(unknown["error"], "Unknown operation");
    assert_eq!(
        a.call("write", json!({})).await["error"],
        "process_id is required"
    );

    // The first subscriber controls; others are refused until they take over.
    assert_eq!(a.call("subscribe", p(json!({}))).await["result"], true);
    assert_eq!(b.call("subscribe", p(json!({}))).await["result"], false);
    assert_eq!(
        b.call("write", p(json!({}))).await["error"],
        "Take control of this terminal first"
    );
    assert_eq!(a.call("write", p(json!({}))).await["result"], "wrote");
    b.call("take", p(json!({}))).await;
    assert_eq!(
        a.call("write", p(json!({}))).await["error"],
        "Take control of this terminal first"
    );
    let lost = json!({ "event": "terminal-control", "payload": { "processId": "process_1", "controlling": false } });
    assert!(a.events.contains(&lost), "{:?}", a.events);
    assert!(b.events.contains(&lost), "the gate corrects a stale client");

    // Stop overtakes its Send, and the Send waits for it.
    let send = b.send("send", p(json!({ "ms": 500 }))).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let stop = b.send("stop", p(json!({}))).await;
    assert_eq!(ids(&b.replies(2).await), [stop, send]);

    // A second Stop while one runs is refused.
    let send = b.send("send", p(json!({ "ms": 500 }))).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let stop = b.send("stop", p(json!({ "ms": 200 }))).await;
    let again = b.send("stop", p(json!({}))).await;
    let replies = b.replies(3).await;
    assert_eq!(ids(&replies), [again, stop, send]);
    assert_eq!(replies[0]["error"], "Stop is already in progress");

    // With other work queued behind the Send, Stop waits its turn.
    let send = b.send("send", p(json!({ "ms": 300 }))).await;
    let write = b.send("write", p(json!({}))).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let stop = b.send("stop", p(json!({}))).await;
    assert_eq!(ids(&b.replies(3).await), [send, write, stop]);

    // Four reads run beside the ordered lane; the fifth waits in it.
    let send = b.send("send", p(json!({ "ms": 500 }))).await;
    let mut reads = Vec::new();
    for _ in 0..5 {
        reads.push(b.send("read", p(json!({ "ms": 100 }))).await);
    }
    let order = ids(&b.replies(6).await);
    assert_eq!(order[4..], [send, reads[4]], "{order:?}");

    // Workbench changes reach every client as one patch, against the
    // snapshot a client loaded.
    app.get("/api/workbench")
        .header("host", format!("127.0.0.1:{port}"))
        .await
        .assert_ok();
    a.events.clear();
    b.events.clear();
    app.put("/api/settings/sidebar")
        .header("host", format!("127.0.0.1:{port}"))
        .header("origin", &origin)
        .json(json!({ "projects": ["x"] }))
        .await
        .assert_ok();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    for client in [&mut a, &mut b] {
        client.send("nope", json!({})).await;
        client.replies(1).await;
        let [patch] = client.events.as_slice() else {
            panic!("expected one event, got {:?}", client.events);
        };
        assert_eq!(patch["event"], "workbench-patch");
        assert_eq!(
            patch["payload"]["changes"]["sidebarState"]["projects"],
            json!(["x"])
        );
    }

    // A binary message, or more than 128 pending requests, drops the client.
    let mut binary = Client::connect(port, Some(&origin)).await.expect("binary");
    {
        use futures_util::SinkExt as _;
        binary
            .stream
            .send(Message::Binary(vec![1, 2, 3].into()))
            .await
            .expect("send");
    }
    assert_eq!(binary.close_code().await, None);
    let mut flood = Client::connect(port, Some(&origin)).await.expect("flood");
    flood
        .call("subscribe", json!({ "process_id": "process_9" }))
        .await;
    for _ in 0..140 {
        flood
            .send("send", json!({ "process_id": "process_9", "ms": 1000 }))
            .await;
    }
    assert_eq!(flood.close_code().await, None);

    // Setting a password closes every socket with 4001.
    app.post("/api/access/password")
        .header("host", format!("127.0.0.1:{port}"))
        .header("origin", &origin)
        .json(json!({ "password": "correct horse battery" }))
        .await
        .assert_ok();
    assert_eq!(a.close_code().await, Some(4001));
    assert_eq!(b.close_code().await, Some(4001));
}

/// A one-pixel PNG.
const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jA1sAAAAASUVORK5CYII=";

#[tokio::test]
async fn projects_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let folders = tempfile::tempdir().expect("folders");
    let root = folders.path().to_str().expect("UTF-8").to_owned();
    let repo = format!("{root}/repo");
    std::fs::create_dir(&repo).expect("repo");
    std::fs::write(
        format!("{repo}/logo.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg"></svg>"#,
    )
    .expect("logo");

    let get = |path: String| app.get(path).header("host", HOST);
    let send = |method: &str, path: String, body: serde_json::Value| {
        let request = match method {
            "POST" => app.post(path),
            "PUT" => app.put(path),
            _ => app.delete(path),
        };
        request
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };

    // Personal is listed while it's the only project.
    let listed: serde_json::Value = get("/api/projects".into()).await.assert_ok().json();
    assert_eq!(listed[0]["id"], "project_personal");
    assert_eq!(listed[0]["kind"], "personal");
    assert_eq!(listed.as_array().map(Vec::len), Some(1));
    let workbench: serde_json::Value = get("/api/workbench".into()).await.assert_ok().json();
    let version = workbench["version"].as_u64().expect("version");
    assert!(workbench["epoch"].is_string());
    let mut shown = listed[0].clone();
    shown["contextRevision"] = json!(0);
    assert_eq!(workbench["projects"][0]["project"], shown);
    assert_eq!(
        workbench["sidebarState"],
        json!({ "projects": [], "sections": [], "knownProjects": [], "knownSections": [] })
    );

    let created: serde_json::Value = send("POST", "/api/projects".into(), json!({ "path": repo }))
        .await
        .assert_ok()
        .json();
    let id = created["project"]["id"].as_str().expect("id").to_owned();
    assert!(id.starts_with("project_"));
    assert_eq!(
        created,
        json!({
            "project": {
                "id": id, "name": "repo", "path": repo, "logo": null, "kind": "workspace",
                "snoozedUntil": null
            },
            "existed": false,
            "createdDirectory": false
        })
    );
    // The same folder, spelt differently, is the same project.
    send(
        "POST",
        "/api/projects".into(),
        json!({ "path": format!("{root}/./repo/../repo/") }),
    )
    .await
    .assert_ok()
    .assert_json_path("existed", true)
    .assert_json_path("project.id", id.as_str());
    send(
        "POST",
        "/api/projects".into(),
        json!({ "path": format!("{root}/made"), "name": "Made", "createDirectory": true }),
    )
    .await
    .assert_ok()
    .assert_json_path("createdDirectory", true)
    .assert_json_path("project.name", "Made");
    for (body, message) in [
        (
            json!({ "path": "repo" }),
            "path must be absolute or start with ~/: repo".to_owned(),
        ),
        (
            json!({ "path": format!("{root}/missing") }),
            format!("path does not exist: {root}/missing"),
        ),
        (
            json!({ "path": format!("{repo}/logo.svg") }),
            format!("path is not a directory: {repo}/logo.svg"),
        ),
        (
            json!({ "path": format!("{root}/no/such"), "createDirectory": true }),
            format!("parent directory does not exist: {root}/no"),
        ),
    ] {
        send("POST", "/api/projects".into(), body)
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "message": message }));
    }

    // Personal is hidden once there are workspace projects.
    let listed: serde_json::Value = get("/api/projects".into()).await.assert_ok().json();
    let names: Vec<&str> = listed
        .as_array()
        .expect("list")
        .iter()
        .map(|project| project["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, ["repo", "Made"]);
    let workbench: serde_json::Value = get("/api/workbench".into()).await.assert_ok().json();
    assert!(workbench["version"].as_u64().expect("version") > version);

    let project = format!("/api/projects/{id}");
    send(
        "PUT",
        format!("{project}/name"),
        json!({ "name": "  Renamed  " }),
    )
    .await
    .assert_ok()
    .assert_json_path("name", "Renamed");
    send("PUT", format!("{project}/name"), json!({ "name": " " }))
        .await
        .assert_status(422);

    let candidates: serde_json::Value = get(format!("{project}/logo-candidates"))
        .await
        .assert_ok()
        .json();
    assert_eq!(candidates["candidates"][0]["path"], "logo.svg");
    assert!(
        candidates["candidates"][0]["dataUrl"]
            .as_str()
            .is_some_and(|url| url.starts_with("data:image/svg+xml;base64,"))
    );
    send("PUT", format!("{project}/logo"), json!({ "logo": PNG }))
        .await
        .assert_ok()
        .assert_json_path("logo", PNG);
    // A body without the field mustn't remove the logo.
    send("PUT", format!("{project}/logo"), json!({}))
        .await
        .assert_status(422);
    send(
        "PUT",
        format!("{project}/logo"),
        json!({ "logo": PNG.replace("png", "jpeg") }),
    )
    .await
    .assert_status(422)
    .assert_exact_json(json!({ "message": "Logo content does not match its type" }));
    send("PUT", format!("{project}/logo"), json!({ "logo": null }))
        .await
        .assert_ok()
        .assert_json_path("logo", serde_json::Value::Null);

    send("DELETE", "/api/projects/project_personal".into(), json!({}))
        .await
        .assert_status(422);
    send("DELETE", project.clone(), json!({}))
        .await
        .assert_status(204);
    send("DELETE", project, json!({}))
        .await
        .assert_status(404)
        .assert_exact_json(json!({ "message": format!("unknown project {id}") }));
}

/// A `tailscale` CLI that records its calls: `status` reports a connected
/// machine, and `serve status` the given Serve configuration.
fn fake_tailscale(serve: serde_json::Value) -> (Tailscale, Arc<Mutex<Vec<String>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&calls);
    let tailscale = Tailscale::with_runner(move |args: Vec<String>| {
        let command = args.join(" ");
        log.lock().expect("calls").push(command.clone());
        let serve = serve.clone();
        async move {
            Ok(match command.as_str() {
                "status --json" => json!({
                    "BackendState": "Running",
                    "Self": { "DNSName": "box.tail1234.ts.net.", "UserID": 7 },
                    "User": { "7": { "LoginName": "owner@example.com" } }
                })
                .to_string(),
                "serve status --json" => serve.to_string(),
                _ => String::new(),
            })
        }
    });
    (tailscale, calls)
}

/// A server on any data directory but the installed service's, such as an
/// import rehearsal's, never runs `tailscale` even when its copied setting
/// asks for Tailscale access.
#[tokio::test]
async fn remote_access_leaves_tailscale_alone_off_the_service_directory() {
    let data = tempfile::tempdir().expect("data directory");
    let config = ServerConfig {
        data_dir: data.path().to_path_buf(),
        port: PORT,
        public_origin: ORIGIN.to_owned(),
        owner_login: None,
        renderer_dir: data.path().join("renderer"),
        app_root: data.path().join("app"),
        browser_idle_retire: None,
        service_data_dir: false,
        listen: vec![[127, 0, 0, 1].into()],
        host_binary: data.path().join("patterm-host"),
        mcp_binary: data.path().join("patterm-mcp"),
        history_home: patterm_server::history::HistoryHome::Isolated(data.path().join("home")),
        origin_from_env: false,
        supervised: false,
    };
    let (tailscale, calls) = fake_tailscale(json!({}));
    let machine = remote::machine_addresses();
    for mode in [RemoteAccessMode::Tailscale, RemoteAccessMode::Local] {
        let access = RemoteAccess {
            mode,
            bind: None,
            owner_login: Some("owner@example.com".into()),
        };
        let plan = remote::plan(Some(&access), false, &config, &tailscale, &machine).await;
        assert_eq!(
            (plan.mode, plan.origin.as_str(), plan.route.clone()),
            (RemoteAccessMode::Local, ORIGIN, None)
        );
        assert_eq!(remote::apply_route(&plan, PORT, &tailscale).await, None);
    }
    assert!(calls.lock().expect("calls").is_empty());
}

#[tokio::test]
async fn remote_access_plans_routes_and_owner_checks() {
    let data = tempfile::tempdir().expect("data directory");
    let mut config = ServerConfig {
        data_dir: data.path().to_path_buf(),
        port: PORT,
        public_origin: ORIGIN.to_owned(),
        owner_login: None,
        renderer_dir: data.path().join("renderer"),
        app_root: data.path().join("app"),
        browser_idle_retire: None,
        service_data_dir: true,
        listen: vec![[127, 0, 0, 1].into()],
        host_binary: data.path().join("patterm-host"),
        mcp_binary: data.path().join("patterm-mcp"),
        history_home: patterm_server::history::HistoryHome::Isolated(data.path().join("home")),
        origin_from_env: false,
        supervised: false,
    };
    let (tailscale, calls) = fake_tailscale(json!({}));
    let down = Tailscale::with_runner(|_| async {
        Err("tailscale status --json failed: not running".to_owned())
    });
    let machine = remote::machine_addresses();
    let tailnet = RemoteAccess {
        mode: RemoteAccessMode::Tailscale,
        bind: None,
        owner_login: Some("owner@example.com".into()),
    };
    let local = RemoteAccess {
        mode: RemoteAccessMode::Local,
        bind: None,
        owner_login: None,
    };

    // Without the setting, this machine only, and the route is left alone.
    let plan = remote::plan(None, false, &config, &tailscale, &machine).await;
    assert_eq!(
        (plan.mode, plan.origin.as_str(), plan.route.clone()),
        (RemoteAccessMode::Local, ORIGIN, None)
    );
    // A server set up before the setting keeps its tailnet origin and owner.
    let legacy = ServerConfig {
        public_origin: "https://box.tail1234.ts.net".into(),
        owner_login: Some("owner@example.com".into()),
        origin_from_env: true,
        ..config.clone()
    };
    let plan = remote::plan(None, false, &legacy, &tailscale, &machine).await;
    assert_eq!(
        (
            plan.mode,
            plan.origin.as_str(),
            plan.owner_login.as_deref(),
            plan.route.clone()
        ),
        (
            RemoteAccessMode::Tailscale,
            "https://box.tail1234.ts.net",
            Some("owner@example.com"),
            None
        )
    );
    // Chosen here: serve through Tailscale, with its owner.
    let plan = remote::plan(Some(&tailnet), false, &config, &tailscale, &machine).await;
    assert_eq!(
        (plan.origin.as_str(), plan.owner_login.as_deref()),
        ("https://box.tail1234.ts.net", Some("owner@example.com"))
    );
    assert_eq!(
        plan.route,
        Some((RouteAction::Ensure, "box.tail1234.ts.net".to_owned()))
    );
    // Tailscale down, or network mode without a password or a missing
    // address: this machine only, with a warning.
    let plan = remote::plan(Some(&tailnet), false, &config, &down, &machine).await;
    assert_eq!(
        (plan.mode, plan.route.clone()),
        (RemoteAccessMode::Local, None)
    );
    assert!(
        plan.warnings[0].starts_with("Tailscale access is off: "),
        "{:?}",
        plan.warnings
    );
    let network = RemoteAccess {
        mode: RemoteAccessMode::Network,
        bind: Some("192.0.2.7".into()),
        owner_login: None,
    };
    let plan = remote::plan(Some(&network), false, &config, &tailscale, &machine).await;
    assert_eq!(
        plan.warnings,
        ["Network access is off because no password is set."]
    );
    let plan = remote::plan(Some(&network), true, &config, &tailscale, &machine).await;
    assert_eq!(
        plan.warnings,
        ["Network access is off because this machine no longer has the address 192.0.2.7."]
    );
    let plan = remote::plan(
        Some(&network),
        true,
        &config,
        &tailscale,
        &["192.0.2.7".parse().expect("address")],
    )
    .await;
    assert_eq!(
        (plan.origin.as_str(), plan.listen.clone()),
        (
            "http://192.0.2.7:48019",
            vec!["192.0.2.7".parse::<std::net::IpAddr>().expect("address")]
        )
    );
    // Leaving Tailscale for this machine removes Patterm's route, if it's ours.
    let plan = remote::plan(Some(&local), false, &config, &tailscale, &machine).await;
    assert_eq!(
        plan.route,
        Some((RouteAction::Remove, "box.tail1234.ts.net".to_owned()))
    );

    // Routes: never over Funnel or someone else's root, added once, and
    // removed only when they point at this server.
    let ours = json!({ "TCP": { "443": { "HTTPS": true } }, "Web": { "box.tail1234.ts.net:443": { "Handlers": { "/": { "Proxy": ORIGIN } } } } });
    let theirs = json!({ "Web": { "box.tail1234.ts.net:443": { "Handlers": { "/": { "Path": "/srv/www" } } } } });
    let funnel = json!({ "AllowFunnel": { "box.tail1234.ts.net:443": true } });
    let ensure = remote::Plan {
        route: Some((RouteAction::Ensure, "box.tail1234.ts.net".into())),
        ..plan.clone()
    };
    let remove = remote::Plan {
        route: Some((RouteAction::Remove, "box.tail1234.ts.net".into())),
        ..plan.clone()
    };
    for (serve, plan, warning, changed) in [
        (
            json!({}),
            &ensure,
            None,
            Some("serve --bg --https=443 --set-path=/ http://127.0.0.1:48019"),
        ),
        (ours.clone(), &ensure, None, None),
        (
            theirs.clone(),
            &ensure,
            Some("Tailscale Serve was not changed: Tailscale already serves something else"),
            None,
        ),
        (
            funnel,
            &ensure,
            Some("Tailscale Serve was not changed: Tailscale Funnel is on"),
            None,
        ),
        (
            ours,
            &remove,
            None,
            Some("serve --https=443 --set-path=/ off"),
        ),
        (theirs, &remove, None, None),
    ] {
        let (fake, log) = fake_tailscale(serve);
        let found = remote::apply_route(plan, PORT, &fake).await;
        match warning {
            Some(warning) => assert!(
                found
                    .as_deref()
                    .is_some_and(|found| found.starts_with(warning)),
                "{found:?}"
            ),
            None => assert_eq!(found, None),
        }
        let changes: Vec<String> = log
            .lock()
            .expect("calls")
            .iter()
            .filter(|call| !call.ends_with("--json"))
            .cloned()
            .collect();
        assert_eq!(
            changes,
            changed.into_iter().map(str::to_owned).collect::<Vec<_>>()
        );
        assert!(
            log.lock()
                .expect("calls")
                .iter()
                .all(|call| !call.contains("funnel")),
            "Funnel is never touched"
        );
    }

    // Settings › Remote access, with the fake CLI and owner checks on a
    // tailnet origin.
    config.public_origin = "https://box.tail1234.ts.net".into();
    config.owner_login = Some("owner@example.com".into());
    let access = ServerAccess::load(data.path()).expect("access");
    let app = configure(config, access)
        .with_services(move |app| {
            app.instance(tailscale);
        })
        .create();
    app.boot().await.expect("boot");
    let migrations = database::migrations();
    app.scope(async || database::migrate(&migrations).await)
        .await
        .expect("migrate");
    app.scope(async || {
        let tailnet_host = "box.tail1234.ts.net";
        let as_login = |login: &str| {
            app.get("/api/access/remote").header("host", tailnet_host).header("tailscale-user-login", login)
        };
        as_login("someone@example.com").await.assert_status(403);
        app.get("/api/access/remote")
            .header("host", tailnet_host)
            .header("tailscale-user-login", "owner@example.com")
            .header("tailscale-funnel-request", "?1")
            .await
            .assert_status(403);
        let view: serde_json::Value = as_login("owner@example.com").await.assert_ok().json();
        assert_eq!(view["saved"], json!(null));
        assert_eq!(view["running"], json!({ "mode": "local", "origin": "https://box.tail1234.ts.net", "warnings": [] }));
        assert_eq!(view["tailscale"], json!({ "hostname": "box.tail1234.ts.net", "owner_login": "owner@example.com" }));
        assert_eq!((&view["password_set"], &view["can_restart"]), (&json!(false), &json!(false)));
        assert!(view["addresses"].as_array().is_some_and(|addresses| addresses.iter().all(|address| address != "127.0.0.1")));

        let post = |body: serde_json::Value| {
            app.post("/api/access/remote")
                .header("host", HOST)
                .header("origin", ORIGIN)
                .json(body)
        };
        post(json!({ "mode": "network", "bind": "192.0.2.7" })).await.assert_status(422);
        if let Some(address) = remote::machine_addresses().first() {
            post(json!({ "mode": "network", "bind": address.to_string() }))
                .await
                .assert_status(422)
                .assert_exact_json(json!({ "message": "Set a password before opening Patterm to a network" }));
        }
        post(json!({ "mode": "tailscale", "owner_login": "someone@example.com" }))
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "message": "Only this machine's own Tailscale login can be the owner" }));
        post(json!({ "mode": "tailscale", "owner_login": "owner@example.com", "extra": 1 })).await.assert_status(422);
        let saved: serde_json::Value = post(json!({ "mode": "tailscale", "bind": "10.0.0.1", "owner_login": " owner@example.com " }))
            .await
            .assert_ok()
            .json();
        assert_eq!(saved["saved"], json!({ "mode": "tailscale", "bind": null, "owner_login": "owner@example.com" }));
        assert_eq!(saved["restarting"], json!(false));
        let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(data.path().join("server-access.json")).expect("server-access.json")).expect("JSON");
        assert_eq!(stored["remote"], saved["saved"]);
        // Saving changes nothing in Tailscale Serve: routes change at start.
        assert!(calls.lock().expect("calls").iter().all(|call| call.ends_with("--json")));
    })
    .await;
    // A stored setting that isn't valid is refused, as TypeScript refused it.
    let mut stored: serde_json::Value = serde_json::from_slice(
        &std::fs::read(data.path().join("server-access.json")).expect("file"),
    )
    .expect("JSON");
    stored["remote"] = json!({ "mode": "everywhere" });
    std::fs::write(data.path().join("server-access.json"), stored.to_string()).expect("write");
    assert!(ServerAccess::load(data.path()).is_err());
}

/// Signs like minisign before 0.11 (unhashed "Ed"), with a key made for the
/// test: minisign's own format, which `minisign-verify` reads.
struct Signer {
    key: ring::signature::Ed25519KeyPair,
    id: [u8; 8],
}

impl Signer {
    fn new() -> Self {
        let pkcs8 =
            ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                .expect("key");
        Self {
            key: ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("key"),
            id: *b"patterm!",
        }
    }

    fn public_key(&self) -> String {
        use base64::Engine as _;
        use ring::signature::KeyPair as _;
        base64::engine::general_purpose::STANDARD
            .encode([b"Ed".as_slice(), &self.id, self.key.public_key().as_ref()].concat())
    }

    fn sign(&self, contents: &[u8], trusted: &str) -> String {
        use base64::Engine as _;
        let base64 = base64::engine::general_purpose::STANDARD;
        let signature = self.key.sign(contents);
        let global = self
            .key
            .sign(&[signature.as_ref(), trusted.as_bytes()].concat());
        format!(
            "untrusted comment: test\n{}\ntrusted comment: {trusted}\n{}\n",
            base64.encode([b"Ed".as_slice(), &self.id, signature.as_ref()].concat()),
            base64.encode(global.as_ref())
        )
    }
}

/// A release manifest as `scripts/release/manifest.mjs` writes it.
fn release_manifest(version: &str, platforms: &[&str]) -> Vec<u8> {
    let mut body = json!({ "version": version, "prerelease": version.contains('-'), "commit": "0".repeat(40), "published_at": "2026-10-14T00:00:00Z" });
    for platform in platforms {
        body[*platform] = json!(format!("patterm-{version}-{platform}.tar.gz"));
        body[format!("{platform}-sha256")] = json!("a".repeat(64));
    }
    format!(
        "{}\n",
        serde_json::to_string_pretty(&body).expect("manifest")
    )
    .into_bytes()
}

#[tokio::test]
async fn updates_check_signed_releases_and_plan_the_installer() {
    use patterm_server::updates::{self, Updates};

    // Version order, from semver.org item 11 plus multi-digit numbers.
    let order = [
        "1.0.0-alpha",
        "1.0.0-alpha.1",
        "1.0.0-alpha.beta",
        "1.0.0-beta",
        "1.0.0-beta.2",
        "1.0.0-beta.11",
        "1.0.0-rc.1",
        "1.0.0",
        "1.0.1",
        "1.2.0",
        "1.10.0",
        "2.0.0",
    ];
    for (i, a) in order.iter().enumerate() {
        for (j, b) in order.iter().enumerate() {
            assert_eq!(updates::compare_versions(a, b), i.cmp(&j), "{a} vs {b}");
        }
    }

    // minisign 0.11's prehashed signatures, and older ones, from the
    // fixtures the TypeScript tests used.
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/minisign");
    let read = |name: &str| std::fs::read_to_string(fixtures.join(name)).expect("fixture");
    let fixture_key = read("test.pub")
        .trim()
        .lines()
        .last()
        .expect("key")
        .to_owned();
    let body = read("manifest.json");
    for signature in ["manifest.json.minisig", "manifest.json.legacy.minisig"] {
        // Signed, but not a release manifest.
        assert_eq!(
            updates::parse_manifest(&fixture_key, body.as_bytes(), &read(signature), None),
            Err("the release manifest is malformed".into())
        );
    }
    assert_eq!(
        updates::parse_manifest(
            &fixture_key,
            body.replace("1.2.0", "9.9.9").as_bytes(),
            &read("manifest.json.minisig"),
            None
        ),
        Err("Signature verification failed".into())
    );
    let other = Signer::new();
    assert_eq!(
        updates::parse_manifest(
            &fixture_key,
            body.as_bytes(),
            &other.sign(body.as_bytes(), "patterm 1.2.0"),
            None
        )
        .map(|_| ()),
        Err("The signature was made with a different key".into())
    );

    // A release package has a BUILD file and its signing key; a source tree
    // has neither.
    let packages = tempfile::tempdir().expect("packages");
    let root = packages.path().join("versions/1.2.0");
    std::fs::create_dir_all(root.join("scripts")).expect("scripts");
    assert_eq!(updates::detect_for(&root, "linux", "x64"), None);
    std::fs::write(root.join("BUILD"), "version=1.2.0\ncommit=abc\n").expect("BUILD");
    assert_eq!(updates::detect_for(&root, "linux", "x64"), None);
    let key = Signer::new();
    std::fs::write(
        root.join("scripts/minisign.pub"),
        format!(
            "untrusted comment: minisign public key\n{}\n",
            key.public_key()
        ),
    )
    .expect("key");
    let install = updates::detect_for(&root, "linux", "x64").expect("a release install");
    assert_eq!(
        (
            install.platform,
            install.arch.as_str(),
            install.version.as_str()
        ),
        ("linux", "x64", "1.2.0")
    );
    assert_eq!(updates::detect_for(&root, "freebsd", "x64"), None);

    // The installer runs in its own systemd unit, only under the service,
    // and only for an install the release installer made.
    let env = |name: &str| (name == "PATTERM_PORT").then(|| "8787".to_owned());
    let staged = updates::StagedRelease {
        version: "1.3.0".into(),
        sha256: "a".repeat(64),
        package: packages.path().join("patterm-1.3.0-linux-x64.tar.gz"),
        manifest: packages.path().join("manifest.json"),
        signature: packages.path().join("manifest.json.minisig"),
    };
    let plan =
        updates::installer_plan(&install, &staged, true, &env, "patterm-update-1").expect("a plan");
    assert_eq!(plan.command, "systemd-run");
    assert_eq!(
        plan.args,
        [
            "--user".to_owned(),
            "--quiet".into(),
            "--unit=patterm-update-1".into(),
            format!("--setenv=PATTERM_HOME={}", packages.path().display()),
            "--setenv=PATTERM_PORT=8787".into(),
            root.join("scripts/install-release.sh")
                .display()
                .to_string(),
            "--version".into(),
            "1.3.0".into(),
            "--update".into(),
            "--sha256".into(),
            "a".repeat(64),
            "--package".into(),
            staged.package.display().to_string(),
            "--manifest".into(),
            staged.manifest.display().to_string(),
            "--signature".into(),
            staged.signature.display().to_string(),
        ]
    );
    assert_eq!(plan.log, "journalctl --user -u patterm-update-1");
    assert_eq!(updates::installer_plan(&install, &staged, false, &env, "u").map(|_| ()), Err("This server is not running as the patterm service. Update it with install.sh --update.".into()));
    let loose = updates::ReleaseInstall {
        root: packages.path().join("1.2.0"),
        ..install.clone()
    };
    assert_eq!(
        updates::installer_plan(&loose, &staged, true, &env, "u").map(|_| ()),
        Err("This server was not installed by the release installer.".into())
    );
    let mac = updates::ReleaseInstall {
        platform: "macos",
        ..install.clone()
    };
    assert_eq!(
        updates::installer_plan(&mac, &staged, true, &env, "u").map(|_| ()),
        Err("Update this server with its installer.".into())
    );

    // A fake GitHub: release assets by URL, and the release listing.
    let files: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>> = Arc::default();
    let requests: Arc<Mutex<Vec<String>>> = Arc::default();
    let publish = |version: &str, latest: bool, trusted: Option<&str>, tamper: bool| {
        let body = release_manifest(version, &["linux-x64", "macos-arm64"]);
        let signature = key.sign(
            if tamper { b"other" } else { &body },
            trusted.unwrap_or(&format!("patterm {version}")),
        );
        let mut files = files.lock().expect("files");
        let mut bases = vec![format!("https://releases.test/download/v{version}")];
        if latest {
            bases.push("https://releases.test/latest/download".into());
        }
        for base in bases {
            files.insert(format!("{base}/manifest.json"), body.clone());
            files.insert(
                format!("{base}/manifest.json.minisig"),
                signature.clone().into_bytes(),
            );
        }
    };

    let data = tempfile::tempdir().expect("data directory");
    let config = ServerConfig {
        data_dir: data.path().to_path_buf(),
        port: PORT,
        public_origin: ORIGIN.to_owned(),
        owner_login: None,
        renderer_dir: data.path().join("renderer"),
        listen: vec![[127, 0, 0, 1].into()],
        host_binary: data.path().join("patterm-host"),
        mcp_binary: data.path().join("patterm-mcp"),
        history_home: patterm_server::history::HistoryHome::Isolated(data.path().join("home")),
        origin_from_env: false,
        supervised: false,
        app_root: data.path().join("app"),
        browser_idle_retire: None,
        service_data_dir: false,
    };
    let access = ServerAccess::load(data.path()).expect("access");
    let service = Updates::with_urls(
        Some(install),
        false,
        data.path(),
        "https://releases.test/",
        "https://api.test/releases",
    );
    let app = configure(config, access)
        .with_services(move |app| {
            app.instance(service);
        })
        .create();
    app.boot().await.expect("boot");
    let migrations = database::migrations();
    app.scope(async || database::migrate(&migrations).await)
        .await
        .expect("migrate");
    app.scope(async || {
        let http = {
            let (files, requests) = (Arc::clone(&files), Arc::clone(&requests));
            laravel::http::client::fake().with("*", move |request: &laravel::http::client::Request| {
                requests
                    .lock()
                    .expect("requests")
                    .push(request.url().to_owned());
                match files.lock().expect("files").get(request.url()) {
                    Some(body) => laravel::http::client::response().body(body.clone()),
                    None => laravel::http::client::response()
                        .status(404)
                        .body("missing"),
                }
            })
        };
        let send = |method: &str, path: &str, body: Option<serde_json::Value>| {
            let request = match method {
                "GET" => app.get(path),
                "PUT" => app.put(path),
                _ => app.post(path),
            };
            let request = request.header("host", HOST).header("origin", ORIGIN);
            match body {
                Some(body) => request.json(body),
                None => request,
            }
        };
        let state: serde_json::Value = send("GET", "/api/settings/updates", None).await.assert_ok().json();
        assert_eq!((&state["supported"], &state["currentVersion"], &state["status"], &state["settings"]), (&json!(true), &json!("1.2.0"), &json!("idle"), &json!({ "autoCheck": true, "channel": "stable" })));
        assert_eq!(state["restartDetail"], json!("The server restarts to install the update. Agents and commands keep running, and browsers reconnect."));

        // Nothing published yet: GitHub's 404 is an error, by path.
        let state: serde_json::Value = send("POST", "/api/updates/check", None).await.assert_ok().json();
        assert_eq!((&state["status"], &state["error"]), (&json!("error"), &json!("Could not check for updates: /latest/download/manifest.json returned 404")));

        publish("1.3.0", true, None, false);
        let state: serde_json::Value = send("POST", "/api/updates/check", None).await.assert_ok().json();
        assert_eq!(state["status"], json!("available"), "{state}");
        assert_eq!(state["latest"], json!({ "version": "1.3.0", "prerelease": false, "publishedAt": "2026-10-14T00:00:00Z", "notesUrl": "https://releases.test/tag/v1.3.0", "sha256": "a".repeat(64) }));
        assert_eq!((&state["canApply"], &state["applyUnavailable"], &state["error"]), (&json!(false), &json!("This server is not running as the patterm service. Update it with install.sh --update."), &json!(null)));
        let record = patterm_server::settings::read::<updates::UpdateRecord>().await.expect("record");
        assert_eq!(record.notified_versions, ["1.3.0"]);
        // Applying checks again, and refuses what this install can't run.
        send("POST", "/api/updates/apply", Some(json!({ "confirmed": true, "version": "1.3.0", "sha256": "a".repeat(64) })))
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "message": "This server is not running as the patterm service. Update it with install.sh --update." }));
        send("POST", "/api/updates/apply", Some(json!({ "confirmed": true, "version": "1.2.9", "sha256": "a".repeat(64) })))
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "message": "Patterm 1.3.0 is now the latest release. Review it, then update again." }));
        for (refused, field) in [
            (json!({ "confirmed": false, "version": "1.3.0", "sha256": "a".repeat(64) }), "confirmed"),
            (json!({ "confirmed": true, "version": "", "sha256": "a".repeat(64) }), "version"),
            (json!({ "confirmed": true, "sha256": "a".repeat(64) }), "version"),
            (json!({ "confirmed": true, "version": "1.3.0" }), "sha256"),
            (json!({ "confirmed": true, "version": "1.3.0", "sha256": "A".repeat(64) }), "sha256"),
        ] {
            let refused = send("POST", "/api/updates/apply", Some(refused)).await;
            refused.assert_status(422);
            assert!(
                refused.json()["errors"][field]
                    .as_array()
                    .is_some_and(|messages| !messages.is_empty()),
                "the validation error names {field}: {}",
                refused.json()
            );
        }

        // A tampered manifest, or one signed for another version.
        publish("1.3.1", true, None, true);
        let state: serde_json::Value = send("POST", "/api/updates/check", None).await.assert_ok().json();
        assert_eq!((&state["status"], &state["error"], &state["latest"]), (&json!("error"), &json!("Could not check for updates: Signature verification failed"), &json!(null)));
        publish("1.3.1", true, Some("patterm 1.3.0"), false);
        let state: serde_json::Value = send("POST", "/api/updates/check", None).await.assert_ok().json();
        assert_eq!(state["error"], json!("Could not check for updates: The release signature names a different version"));
        // The stable channel skips a prerelease marked latest.
        publish("1.4.0-rc.1", true, None, false);
        let state: serde_json::Value = send("POST", "/api/updates/check", None).await.assert_ok().json();
        assert_eq!(state["status"], json!("up_to_date"));

        // Settings: fields left out keep their value; null and unknown
        // fields are refused. A changed channel makes the last result stale.
        for refused in [json!({ "channel": null }), json!({ "autoCheck": null }), json!({ "extra": 1 }), json!({ "channel": "nightly" })] {
            send("PUT", "/api/settings/updates", Some(refused)).await.assert_status(422);
        }
        let state: serde_json::Value = send("PUT", "/api/settings/updates", Some(json!({ "autoCheck": false }))).await.assert_ok().json();
        assert_eq!((&state["settings"], &state["status"]), (&json!({ "autoCheck": false, "channel": "stable" }), &json!("up_to_date")));
        let state: serde_json::Value = send("PUT", "/api/settings/updates", Some(json!({ "channel": "prerelease" }))).await.assert_ok().json();
        assert_eq!((&state["settings"], &state["status"]), (&json!({ "autoCheck": false, "channel": "prerelease" }), &json!("idle")));
        // Prereleases come from the release listing: drafts and other tags
        // don't count.
        files.lock().expect("files").insert(
            "https://api.test/releases?per_page=30".into(),
            json!([{ "tag_name": "v9.0.0", "draft": true }, { "tag_name": "nightly" }, { "tag_name": "v1.4.0-rc.1" }, { "tag_name": "v1.3.1" }]).to_string().into_bytes(),
        );
        let state: serde_json::Value = send("POST", "/api/updates/check", None).await.assert_ok().json();
        assert_eq!((&state["status"], &state["latest"]["version"], &state["latest"]["prerelease"]), (&json!("available"), &json!("1.4.0-rc.1"), &json!(true)));
        let record = patterm_server::settings::read::<updates::UpdateRecord>().await.expect("record");
        assert_eq!(record.notified_versions, ["1.3.0", "1.4.0-rc.1"]);
        let api = requests.lock().expect("requests").iter().filter(|url| url.starts_with("https://api.test/")).count();
        assert_eq!(api, 1);
        assert!(requests.lock().expect("requests").iter().all(|url| url.starts_with("https://releases.test/") || url.starts_with("https://api.test/")));

        // A source build never reaches the network.
        let before = requests.lock().expect("requests").len();
        let source = Updates::with_urls(None, false, data.path(), "https://releases.test", "https://api.test/releases");
        let state = source.check().await.expect("state");
        assert_eq!((state.supported, state.apply_unavailable.as_deref()), (false, Some("This copy of Patterm was built from source, so it updates with git.")));
        assert_eq!(requests.lock().expect("requests").len(), before);

        // A Rust release with the installer and verifier may update itself,
        // but only for the exact package digest the owner confirmed.
        std::fs::write(root.join("scripts/install-release.sh"), "#!/bin/sh\nexit 1\n").expect("installer");
        std::fs::create_dir_all(root.join("target/release")).expect("target");
        std::fs::write(root.join("target/release/patterm-server"), "").expect("server");
        let service = Updates::with_urls(
            updates::detect_for(&root, "linux", "x64"),
            true,
            data.path(),
            "https://releases.test",
            "https://api.test/releases",
        );
        let state = service.state().await.expect("state");
        assert_eq!(
            (state.supported, state.can_apply, state.apply_unavailable.as_deref()),
            (true, false, None)
        );
        assert_eq!(
            service.apply("1.4.0-rc.1", &"b".repeat(64)).await.map(drop).map_err(|error| error.to_string()),
            Err("The Patterm 1.4.0-rc.1 package has changed. Review it, then update again.".to_owned())
        );
        drop(http);
    })
    .await;
}

#[tokio::test]
async fn directories_list_a_server_folder() {
    let server = server(None).await;
    let app = &server.app;
    let folders = tempfile::tempdir().expect("folders");
    let root = folders.path().to_str().expect("UTF-8").to_owned();
    for name in ["v10", "v2", "Beta", "site/.git", ".hidden"] {
        std::fs::create_dir_all(format!("{root}/{name}")).expect("folder");
    }
    std::fs::write(format!("{root}/file"), "").expect("file");
    let list = |query: &str| {
        app.get(format!("/api/directories?path={root}{query}"))
            .header("host", HOST)
    };

    let listing: serde_json::Value = list("").await.assert_ok().json();
    assert_eq!(listing["path"], root.as_str());
    assert_eq!(
        listing["parent"],
        folders
            .path()
            .parent()
            .and_then(|parent| parent.to_str())
            .expect("parent")
    );
    assert_eq!(listing["truncated"], false);
    assert_eq!(
        listing["entries"],
        json!([
            { "name": "Beta", "path": format!("{root}/Beta"), "git": false },
            { "name": "site", "path": format!("{root}/site"), "git": true },
            { "name": "v2", "path": format!("{root}/v2"), "git": false },
            { "name": "v10", "path": format!("{root}/v10"), "git": false }
        ])
    );
    let hidden: serde_json::Value = list("&showHidden=true&filter=H").await.assert_ok().json();
    assert_eq!(hidden["entries"][0]["name"], ".hidden");
    assert_eq!(hidden["entries"].as_array().map(Vec::len), Some(1));
    list("/missing")
        .await
        .assert_status(422)
        .assert_exact_json(json!({ "message": format!("path does not exist: {root}/missing") }));
    list("&showHidden=maybe").await.assert_status(422);
}

#[tokio::test]
async fn requests_past_the_bounds_are_refused() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let server = server_with(port, None, None).await;
    let router = server.app.clone().into_router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    let head = |method: &str, path: &str, length: usize| {
        format!(
            "{method} {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\norigin: http://127.0.0.1:{port}\r\ncontent-type: application/json\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n"
        )
    };
    let status = |request: String| async move {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        stream.write_all(request.as_bytes()).await.expect("write");
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).await.expect("read");
        String::from_utf8_lossy(&reply)
            .split(' ')
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .expect("status")
    };

    // Each holds an API place while the server waits for the rest of its body.
    let mut held = Vec::new();
    for _ in 0..32 {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        stream
            .write_all(format!("{}{{", head("POST", "/api/projects", 100)).as_bytes())
            .await
            .expect("write");
        held.push(stream);
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(status(head("GET", "/api/projects", 0)).await, 503);
    // Other requests have places of their own.
    assert_eq!(status(head("GET", "/health", 0)).await, 200);

    // A client that leaves gives its place back.
    held.pop();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(status(head("GET", "/api/projects", 0)).await, 200);
}

// MCP: the TypeScript server's replies, captured by
// scripts/rust-rewrite/capture-mcp-goldens.mjs into tests/goldens/mcp, for
// the tools this server registers.

const MCP_GOLDENS: &str = include_str!("goldens/mcp/goldens.json");

/// The capture script's fixture, in this server's schema.
fn mcp_fixture(root: &str) -> String {
    format!(
        "insert into projects (id, name, path, created_at, updated_at, kind) values
           ('project_alpha', 'Alpha', '{root}/alpha', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
           ('project_beta', 'Beta', '{root}/beta', '2026-12-01T00:00:01.000Z', '2026-12-01T00:00:01.000Z', 'workspace');
         insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, created_at, updated_at) values
           ('process_10', 'project_alpha', null, 'agent', 'Orchestrator', 'running', '{root}/alpha', '2026-12-01T01:00:00.000Z', '2026-12-01T01:00:00.000Z'),
           ('process_11', 'project_alpha', 'process_10', 'agent', 'Child', 'running', '{root}/alpha', '2026-12-01T01:00:01.000Z', '2026-12-01T01:00:01.000Z'),
           ('process_12', 'project_alpha', null, 'command', 'shell', 'running', '{root}/alpha', '2026-12-01T01:00:02.000Z', '2026-12-01T01:00:02.000Z'),
           ('process_13', 'project_beta', null, 'agent', 'Beta agent', 'running', '{root}/beta', '2026-12-01T01:00:03.000Z', '2026-12-01T01:00:03.000Z');
         insert into sessions (id, project_id, process_id, harness, session_role, started_at, cwd, mcp_identity, display_name) values
           ('session_orch', 'project_alpha', 'process_10', 'codex', 'orchestrator', '2026-12-01T01:00:00.000Z', '{root}/alpha', 'identity-orch', 'Orchestrator'),
           ('session_child', 'project_alpha', 'process_11', 'claude', 'child', '2026-12-01T01:00:01.000Z', '{root}/alpha', 'identity-child', 'Child'),
           ('session_beta', 'project_beta', 'process_13', 'opencode', 'orchestrator', '2026-12-01T01:00:03.000Z', '{root}/beta', 'identity-beta', 'Beta agent');"
    )
}

/// Auto-summary history: unambiguously identifies the native conversation,
/// seeds and invalidates the rolling cursor, builds a bounded runner context,
/// and recovers a stale thread by rebuild. Synthetic history and app rows only.
#[tokio::test]
async fn auto_summary_history_round_trip() {
    use patterm_harness::auto_summary::SummaryContext;
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, Coverage, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    app.scope(async || {
        run_sql(
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('summary_project', 'Summary', '/tmp/summary', 'now', 'now', 'workspace')",
        )
        .await
    })
    .await
    .expect("project");

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = patterm_history::History::open(&database, patterm_history::Options::default())
        .await
        .expect("history");
    let rows = [
        ("user", "Synthetic user text"),
        ("assistant", "Synthetic assistant text"),
    ];
    seed_summary_history(
        &history,
        "summary-conversation",
        "summary-session",
        Some("native-summary"),
        &rows,
    )
    .await;
    publish_summary_prose(
        &database,
        "summary-conversation",
        &[("User", rows[0].1), ("Assistant", rows[1].1)],
    )
    .await;
    let large = format!("{}abc", "🙂".repeat(10_000));
    seed_summary_history(
        &history,
        "large-conversation",
        "large-session",
        Some("native-large"),
        &[("user", large.as_str())],
    )
    .await;
    publish_summary_prose(&database, "large-conversation", &[("User", &large)]).await;
    let append_rows = [("user", "First append message")];
    seed_summary_history(
        &history,
        "revalidate-conversation",
        "revalidate-session",
        Some("native-revalidate"),
        &append_rows,
    )
    .await;
    publish_summary_prose(
        &database,
        "revalidate-conversation",
        &[("User", append_rows[0].1)],
    )
    .await;

    app.scope(async || {
        let summary = AutoSummaryHistory::new(&history);
        let identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "summary-session",
            resume_id: Some("native-summary"),
        };
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let thread = snapshot
            .load(&identity)
            .await
            .expect("load")
            .expect("one conversation");
        let source = thread.source().clone();
        let state = thread.state().clone();
        assert_eq!(source.conversation_id, "summary-conversation");
        assert_eq!(source.native_id, "native-summary");
        assert_eq!(source.message_count, 2);
        assert_eq!(
            (state.position, state.byte_offset, state.revision),
            (0, 0, 0)
        );
        assert_eq!(state.origin, "beginning");
        assert!(!state.stale && !state.paused);
        assert_eq!(Coverage::of(&source, &state), Coverage::CatchingUp);

        let batch = summary
            .prepare(&identity, SummaryContext::default(), &no_mask())
            .await
            .expect("batch")
            .expect("new prose");
        assert_eq!(
            batch.text(),
            "User: Synthetic user text\n\nAssistant: Synthetic assistant text"
        );
        assert_eq!(batch.cursor().position, 2);
        assert_eq!(
            batch.context().owner_goal.as_deref(),
            Some("Synthetic user text")
        );
        assert_eq!(
            batch
                .context()
                .memory
                .as_ref()
                .map(|memory| memory.goal.as_str()),
            Some("")
        );
        assert_eq!(batch.coverage(), Coverage::Complete);
        // Seed the consumed cursor for the reader's stale and rebuild cases.
        // The admission contracts exercise the guarded writer itself.
        drop(snapshot);
        laravel::db::connection(database::APP)
            .expect("APP")
            .query(
                "update auto_summary_memory set position = ?, byte_offset = ?, prefix_hash = ?,
                  message_hash = ?, revision = 1, updated_at = '2024-01-01T00:00:01Z'
                 where project_id = 'summary_project' and provider = 'claude'
                   and native_id = 'native-summary'",
            )
            .bind(batch.cursor().position)
            .bind(batch.cursor().byte_offset)
            .bind(&batch.cursor().prefix_hash)
            .bind(&batch.cursor().message_hash)
            .statement()
            .await
            .expect("consumed cursor");

        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let saved_thread = snapshot
            .load(&identity)
            .await
            .expect("load")
            .expect("current snapshot");
        let saved = saved_thread.state().clone();
        assert_eq!((saved.position, saved.revision), (2, 1));
        assert!(saved.updated_at.is_some());
        assert_eq!(Coverage::of(&source, &saved), Coverage::Complete);

        // A changed hash under the consumed prefix invalidates the cursor.
        change_summary_prefix(&database, "summary-conversation", 1, "changed").await;
        drop(snapshot);
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        assert!(snapshot.load(&identity).await.expect("load").is_none());
        drop(snapshot);
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let stale_thread = snapshot
            .load(&identity)
            .await
            .expect("load")
            .expect("stale snapshot");
        let stale = stale_thread.state().clone();
        assert!(stale.stale);
        assert_eq!((stale.position, stale.revision), (2, 2));
        assert_eq!(Coverage::of(&source, &stale), Coverage::Stale);
        assert!(
            summary
                .prepare(&identity, SummaryContext::default(), &no_mask())
                .await
                .expect("batch")
                .is_none()
        );

        summary.rebuild(&identity).await.expect("rebuild");
        drop(snapshot);
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let rebuilt_thread = snapshot
            .load(&identity)
            .await
            .expect("load")
            .expect("current snapshot");
        let rebuilt = rebuilt_thread.state().clone();
        assert!(!rebuilt.stale);
        assert_eq!(
            (rebuilt.position, rebuilt.byte_offset, rebuilt.revision),
            (0, 0, 3)
        );
        assert_eq!(rebuilt.origin, "beginning");
        assert_eq!(Coverage::of(&source, &rebuilt), Coverage::CatchingUp);

        summary.cancel(&identity).await.expect("pause");
        drop(snapshot);
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let paused_thread = snapshot
            .load(&identity)
            .await
            .expect("load")
            .expect("current snapshot");
        let paused = paused_thread.state().clone();
        assert!(paused.paused);
        assert_eq!(Coverage::of(&source, &paused), Coverage::Paused);
        summary.resume(&identity).await.expect("resume");
        drop(snapshot);
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        assert!(
            !snapshot
                .load(&identity)
                .await
                .expect("load")
                .expect("current snapshot")
                .state()
                .paused
        );

        // A large pre-existing thread starts from a bounded recent tail and
        // keeps its partial origin visible through later coverage.
        let large_identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "large-session",
            resume_id: Some("native-large"),
        };
        drop(snapshot);
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let large_thread = snapshot
            .load(&large_identity)
            .await
            .expect("load")
            .expect("large conversation");
        let large_source = large_thread.source().clone();
        let large_state = large_thread.state().clone();
        assert_eq!(large_state.origin, "partial");
        assert!(large_state.byte_offset > 0);
        assert_eq!(
            Coverage::of(&large_source, &large_state),
            Coverage::CatchingUp
        );
        let page = summary
            .prepare(&large_identity, SummaryContext::default(), &no_mask())
            .await
            .expect("batch")
            .expect("tail prose");
        assert_eq!(page.cursor().position, large_source.message_count);
        assert_eq!(page.coverage(), Coverage::Partial);
        assert!(page.text().starts_with("User (continued): "));

        // A provider result revalidates against a fresh snapshot. An import
        // that only appended keeps the paid prefix valid.
        let revalidate_identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "revalidate-session",
            resume_id: Some("native-revalidate"),
        };
        let revalidate_batch = summary
            .prepare(&revalidate_identity, SummaryContext::default(), &no_mask())
            .await
            .expect("batch")
            .expect("first prose");
        assert_eq!(revalidate_batch.coverage(), Coverage::Complete);
        append_summary_prose(
            &history,
            &database,
            "revalidate-conversation",
            1,
            "User",
            "Second append message",
        )
        .await;
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let (current, coverage) = snapshot
            .revalidate(&revalidate_identity, &revalidate_batch)
            .await
            .expect("revalidate")
            .expect("append keeps the prefix");
        assert_eq!(current.message_count, 2);
        assert_eq!(coverage, Coverage::CatchingUp);
        drop(snapshot);
        change_summary_prefix(&database, "revalidate-conversation", 0, "changed").await;
        assert!(
            summary
                .snapshot()
                .await
                .expect("snapshot")
                .revalidate(&revalidate_identity, &revalidate_batch)
                .await
                .expect("revalidate")
                .is_none()
        );
    })
    .await;
}

fn summary_hash(text: &str) -> String {
    use sha2::{Digest as _, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

async fn seed_summary_history(
    history: &patterm_history::History,
    id: &str,
    session: &str,
    native: Option<&str>,
    messages: &[(&str, &str)],
) {
    history
        .writer()
        .upsert_conversation(&patterm_history::NewConversation {
            id: id.to_owned(),
            provider: "claude".into(),
            provider_conversation_id: native.map(str::to_owned),
            project_id: Some("summary_project".into()),
            session_id: Some(session.into()),
            process_id: None,
            worktree_id: None,
            source_file_id: None,
            title: None,
            cwd: None,
            provider_version: None,
            started_at: None,
            updated_at: None,
            ended_at: None,
            status: "active".into(),
            link_confidence: None,
            link_reason: None,
            metadata: "{}".into(),
            created_at: "2024-01-01T00:00:00Z".into(),
            imported_at: "2024-01-01T00:00:00Z".into(),
        })
        .await
        .expect("conversation");
    let rows: Vec<patterm_history::NewMessage> = messages
        .iter()
        .enumerate()
        .map(|(seq, (role, text))| patterm_history::NewMessage {
            id: format!("{id}-{seq}"),
            seq: seq as i64,
            role: (*role).into(),
            kind: "message".into(),
            text: (*text).into(),
            metadata: "{}".into(),
            created_at: "2024-01-01T00:00:00Z".into(),
            ..patterm_history::NewMessage::default()
        })
        .collect();
    history
        .writer()
        .replace_messages(id, &rows)
        .await
        .expect("messages");
}

async fn publish_summary_prose(
    database: &std::path::Path,
    conversation_id: &str,
    rows: &[(&str, &str)],
) {
    use laravel::db::sqlx::Connection as _;
    use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    let mut connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(database))
            .await
            .expect("history connection");
    let mut prefix = String::new();
    let mut bytes = 0;
    for (position, (label, text)) in rows.iter().enumerate() {
        let message_hash = summary_hash(&format!("{label}\n{text}"));
        prefix = summary_hash(&format!("{prefix}\n{message_hash}"));
        bytes += text.len() as i64;
        laravel::db::sqlx::query("insert into summary_prose values (?, ?, ?, ?, ?, ?, ?)")
            .bind(conversation_id)
            .bind(position as i64)
            .bind(format!("{conversation_id}-{position}"))
            .bind(*label)
            .bind(text.len() as i64)
            .bind(&message_hash)
            .bind(&prefix)
            .execute(&mut connection)
            .await
            .expect("prose row");
    }
    laravel::db::sqlx::query("insert into summary_prose_sources values (?, 1, ?, ?, ?)")
        .bind(conversation_id)
        .bind(rows.len() as i64)
        .bind(bytes)
        .bind(&prefix)
        .execute(&mut connection)
        .await
        .expect("prose source");
}

async fn append_summary_prose(
    history: &patterm_history::History,
    database: &std::path::Path,
    conversation_id: &str,
    position: i64,
    label: &str,
    text: &str,
) {
    history
        .writer()
        .append_messages(
            conversation_id,
            &[patterm_history::NewMessage {
                id: format!("{conversation_id}-{position}"),
                seq: position,
                role: if label == "User" { "user" } else { "assistant" }.into(),
                kind: "message".into(),
                text: text.into(),
                metadata: "{}".into(),
                created_at: "2024-01-01T00:00:00Z".into(),
                ..patterm_history::NewMessage::default()
            }],
        )
        .await
        .expect("appended message");

    use laravel::db::sqlx::Connection as _;
    use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    let mut connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(database))
            .await
            .expect("history connection");
    let previous: String = laravel::db::sqlx::query_scalar(
        "select content_hash from summary_prose_sources where conversation_id = ?",
    )
    .bind(conversation_id)
    .fetch_one(&mut connection)
    .await
    .expect("source prefix");
    let message_hash = summary_hash(&format!("{label}\n{text}"));
    let prefix = summary_hash(&format!("{previous}\n{message_hash}"));
    laravel::db::sqlx::query("insert into summary_prose values (?, ?, ?, ?, ?, ?, ?)")
        .bind(conversation_id)
        .bind(position)
        .bind(format!("{conversation_id}-{position}"))
        .bind(label)
        .bind(text.len() as i64)
        .bind(&message_hash)
        .bind(&prefix)
        .execute(&mut connection)
        .await
        .expect("appended prose");
    laravel::db::sqlx::query(
        "update summary_prose_sources set revision = revision + 1,
          message_count = message_count + 1, total_bytes = total_bytes + ?, content_hash = ?
         where conversation_id = ?",
    )
    .bind(text.len() as i64)
    .bind(&prefix)
    .bind(conversation_id)
    .execute(&mut connection)
    .await
    .expect("appended source");
}

async fn change_summary_prefix(
    database: &std::path::Path,
    conversation_id: &str,
    position: i64,
    prefix: &str,
) {
    use laravel::db::sqlx::Connection as _;
    use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    let mut connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(database))
            .await
            .expect("history connection");
    laravel::db::sqlx::query(
        "update summary_prose set prefix_hash = ? where conversation_id = ? and position = ?",
    )
    .bind(prefix)
    .bind(conversation_id)
    .bind(position)
    .execute(&mut connection)
    .await
    .expect("changed prefix");
}

/// A rebuild of an empty projection must not leave a zero cap that blocks the
/// text imported afterwards, and a carried zero must read as no cap.
#[tokio::test]
async fn auto_summary_history_zero_rebuild_target_stays_buildable() {
    use patterm_harness::auto_summary::SummaryContext;
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    app.scope(async || {
        run_sql(
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('summary_project', 'Summary', '/tmp/summary-zero', 'now', 'now', 'workspace')",
        )
        .await
    })
    .await
    .expect("project");

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = patterm_history::History::open(&database, patterm_history::Options::default())
        .await
        .expect("history");
    seed_summary_history(
        &history,
        "empty-conversation",
        "empty-session",
        Some("native-empty"),
        &[],
    )
    .await;
    publish_summary_prose(&database, "empty-conversation", &[]).await;

    app.scope(async || {
        let summary = AutoSummaryHistory::new(&history);
        let identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "empty-session",
            resume_id: Some("native-empty"),
        };
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let thread = snapshot
            .load(&identity)
            .await
            .expect("load")
            .expect("empty conversation");
        assert_eq!(thread.source().message_count, 0);
        drop(snapshot);
        summary.rebuild(&identity).await.expect("rebuild");

        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let rebuilt = snapshot
            .load(&identity)
            .await
            .expect("load")
            .expect("rebuilt conversation");
        assert_eq!(rebuilt.state().rebuild_end, None);

        append_summary_prose(
            &history,
            &database,
            "empty-conversation",
            0,
            "User",
            "First text after an empty rebuild",
        )
        .await;
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let thread = snapshot
            .load(&identity)
            .await
            .expect("load")
            .expect("appended conversation");
        assert_eq!(thread.source().message_count, 1);
        let batch = summary
            .prepare(&identity, SummaryContext::default(), &no_mask())
            .await
            .expect("batch")
            .expect("appended prose is buildable");
        assert_eq!(batch.cursor().position, 1);
        assert_eq!(
            batch.coverage(),
            patterm_server::auto_summaries::history::Coverage::Complete
        );

        run_sql(
            "update auto_summary_memory set rebuild_end = 0
             where project_id = 'summary_project' and provider = 'claude'
               and native_id = 'native-empty'",
        )
        .await
        .expect("carried zero");
        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let thread = snapshot
            .load(&identity)
            .await
            .expect("load")
            .expect("carried zero conversation");
        assert_eq!(thread.state().rebuild_end, Some(0));
        assert!(
            summary
                .prepare(&identity, SummaryContext::default(), &no_mask())
                .await
                .expect("batch")
                .is_some()
        );
    })
    .await;
}

/// Prepare always resolves and reads on one fresh WAL snapshot. A snapshot
/// held across a cross-project relink cannot feed its old thread to a later
/// build, and the old project no longer resolves prose before submission.
#[tokio::test]
async fn auto_summary_prepare_ignores_a_relinked_project_snapshot() {
    use patterm_harness::auto_summary::SummaryContext;
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    app.scope(async || {
        run_sql(
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('summary_project', 'Old', '/tmp/summary-old', 'now', 'now', 'workspace'),
               ('summary_project_b', 'New', '/tmp/summary-new', 'now', 'now', 'workspace')",
        )
        .await
    })
    .await
    .expect("projects");

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = patterm_history::History::open(&database, patterm_history::Options::default())
        .await
        .expect("history");
    seed_summary_history(
        &history,
        "relink-conversation",
        "relink-session",
        Some("native-relink"),
        &[("user", "Old project prose")],
    )
    .await;
    publish_summary_prose(
        &database,
        "relink-conversation",
        &[("User", "Old project prose")],
    )
    .await;

    app.scope(async || {
        let summary = AutoSummaryHistory::new(&history);
        let old = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "relink-session",
            resume_id: Some("native-relink"),
        };
        let new = SummaryIdentity {
            project_id: "summary_project_b",
            ..old
        };

        let old_batch = summary
            .prepare(&old, SummaryContext::default(), &no_mask())
            .await
            .expect("prepare")
            .expect("old prose");
        assert_eq!(old_batch.text(), "User: Old project prose");

        // Two WAL snapshots overlap: A keeps the old project's prose, while a
        // second writer relinks the conversation and replaces its message.
        let mut a = summary.snapshot().await.expect("snapshot");
        assert!(a.load(&old).await.expect("load").is_some());
        let mut history_a = history
            .reader()
            .summary_snapshot()
            .await
            .expect("history snapshot");
        assert!(history_a.source(&old).await.expect("source").is_some());

        replace_and_relink_summary(
            &history,
            &database,
            "relink-conversation",
            "summary_project_b",
            "User",
            "New project prose",
        )
        .await;

        // A still sees the old snapshot. The fresh combined prepare sees the
        // relinked conversation and its distinct prose, never A's old thread.
        assert!(history_a.source(&old).await.expect("source").is_some());
        assert_eq!(
            history_a
                .first_user_text("relink-conversation", &no_mask())
                .await
                .expect("first user")
                .as_deref(),
            Some("Old project prose")
        );
        assert!(a.load(&old).await.expect("load").is_some());
        assert!(
            summary
                .prepare(&old, SummaryContext::default(), &no_mask())
                .await
                .expect("prepare")
                .is_none()
        );
        let batch = summary
            .prepare(&new, SummaryContext::default(), &no_mask())
            .await
            .expect("prepare")
            .expect("relinked prose");
        assert_eq!(batch.text(), "User: New project prose");
        assert_eq!(
            batch.context().owner_goal.as_deref(),
            Some("New project prose")
        );
        assert_eq!(
            batch.coverage(),
            patterm_server::auto_summaries::history::Coverage::Complete
        );
        drop(a);

        // A batch prepared for the old identity cannot be revalidated as the
        // new one, even though the conversation row itself is the same.
        let mut fresh = summary.snapshot().await.expect("snapshot");
        assert!(
            fresh
                .revalidate(&new, &old_batch)
                .await
                .expect("revalidate")
                .is_none()
        );
    })
    .await;
}

/// Final redaction runs after shaping. A known value split by BEL joins when
/// controls are removed, so prose, owner goal, caller fields and carried
/// memory must be masked again at the boundary.
#[tokio::test]
async fn auto_summary_prepare_redacts_after_shaping() {
    use patterm_harness::auto_summary::{SummaryContext, SummaryMemory, SummaryResult};
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    app.scope(async || {
        run_sql(
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('summary_project', 'Summary', '/tmp/summary-redact', 'now', 'now', 'workspace')",
        )
        .await
    })
    .await
    .expect("project");

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = patterm_history::History::open(&database, patterm_history::Options::default())
        .await
        .expect("history");
    seed_summary_history(
        &history,
        "redaction-conversation",
        "redaction-session",
        Some("native-redaction"),
        &[("user", "Goal synthetic-\u{7}secret tail")],
    )
    .await;
    // The stored projection is already shaped once: the BEL is gone and the
    // known value is joined, but it predates the final known-value boundary.
    publish_summary_prose(
        &database,
        "redaction-conversation",
        &[("User", "Goal synthetic-secret tail")],
    )
    .await;

    let recap = serde_json::json!({
        "goal": "synthetic-\u{7}secret goal",
        "decisions": "synthetic-\u{7}secret decisions",
        "completed": "synthetic-\u{7}secret completed",
        "unresolved": "synthetic-\u{7}secret unresolved",
    })
    .to_string();
    app.scope(async || {
        run_sql(&format!(
            "insert into auto_summary_memory
               (project_id, provider, native_id, position, byte_offset, prefix_hash,
                message_hash, recap, origin, stale, paused, revision)
             values ('summary_project', 'claude', 'native-redaction', 0, 0, '', '', '{recap}',
                'beginning', 0, 0, 0)"
        ))
        .await
    })
    .await
    .expect("carried memory");

    app.scope(async || {
        let summary = AutoSummaryHistory::new(&history);
        let identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "redaction-session",
            resume_id: Some("native-redaction"),
        };
        let prefix = format!("{}-", "sk");
        let raw_pattern = format!("{prefix}\u{7}FixtureVaultSegmentSyntheticRemainderXYZ");
        let secret_mask = SummaryMask::new(&["synthetic-secret".into()]);
        let pattern_mask = SummaryMask::new(&["FixtureVaultSegment".into()]);
        let context = SummaryContext {
            thread_name: Some(Some("Thread synthetic-\u{7}secret name".into())),
            previous_summary: Some(Some("Recap synthetic-\u{7}secret".into())),
            previous_title: Some(Some("Title synthetic-\u{7}secret".into())),
            native_title: Some(Some("Native synthetic-\u{7}secret".into())),
            references: Some(vec!["ref synthetic-\u{7}secret".into()]),
            todos: Some(vec!["todo synthetic-\u{7}secret".into()]),
            ..SummaryContext::default()
        };
        let batch = summary
            .prepare(&identity, context, &secret_mask)
            .await
            .expect("prepare")
            .expect("prepared prose");
        let context = batch.context();
        for text in [
            batch.text(),
            context.owner_goal.as_deref().unwrap_or_default(),
            context
                .thread_name
                .as_ref()
                .and_then(|value| value.as_deref())
                .unwrap_or_default(),
            context
                .previous_summary
                .as_ref()
                .and_then(|value| value.as_deref())
                .unwrap_or_default(),
            context
                .previous_title
                .as_ref()
                .and_then(|value| value.as_deref())
                .unwrap_or_default(),
            context
                .native_title
                .as_ref()
                .and_then(|value| value.as_deref())
                .unwrap_or_default(),
            context
                .references
                .as_ref()
                .and_then(|values| values.first())
                .map(String::as_str)
                .unwrap_or_default(),
            context
                .todos
                .as_ref()
                .and_then(|values| values.first())
                .map(String::as_str)
                .unwrap_or_default(),
        ] {
            assert!(!text.contains("synthetic-secret"), "{text}");
            assert!(text.contains("[REDACTED]"), "{text}");
        }
        let memory = context.memory.as_ref().expect("memory");
        for text in [
            &memory.goal,
            &memory.decisions,
            &memory.completed,
            &memory.unresolved,
        ] {
            assert!(!text.contains("synthetic-secret"), "{text}");
            assert!(text.contains("[REDACTED]"), "{text}");
        }

        let mut result = SummaryResult {
            summary: "synthetic-\u{7}secret summary".into(),
            title: Some("synthetic-\u{7}secret title".into()),
            status: Some("synthetic-\u{7}secret status".into()),
            memory: Some(SummaryMemory {
                goal: "synthetic-\u{7}secret goal".into(),
                decisions: "synthetic-\u{7}secret decisions".into(),
                completed: "synthetic-\u{7}secret completed".into(),
                unresolved: "synthetic-\u{7}secret unresolved".into(),
            }),
        };
        summary
            .shape_result(&mut result, &secret_mask)
            .expect("shape result");
        for text in [
            result.summary.as_str(),
            result.title.as_deref().unwrap_or_default(),
            result.status.as_deref().unwrap_or_default(),
            result
                .memory
                .as_ref()
                .map(|memory| memory.goal.as_str())
                .unwrap_or_default(),
        ] {
            assert!(!text.contains("synthetic-secret"), "{text}");
            assert!(text.contains("[REDACTED]"), "{text}");
        }

        let mut patterned = SummaryResult {
            summary: raw_pattern.clone(),
            title: Some(raw_pattern.clone()),
            status: Some(raw_pattern.clone()),
            memory: Some(SummaryMemory {
                goal: raw_pattern.clone(),
                decisions: raw_pattern.clone(),
                completed: raw_pattern.clone(),
                unresolved: raw_pattern.clone(),
            }),
        };
        summary
            .shape_result(&mut patterned, &pattern_mask)
            .expect("shape pattern result");
        for text in [
            patterned.summary.as_str(),
            patterned.title.as_deref().unwrap_or_default(),
            patterned.status.as_deref().unwrap_or_default(),
            patterned
                .memory
                .as_ref()
                .map(|memory| memory.goal.as_str())
                .unwrap_or_default(),
        ] {
            assert!(!text.contains("FixtureVaultSegment"), "{text}");
            assert!(!text.contains("SyntheticRemainderXYZ"), "{text}");
        }

        let mut blank = SummaryResult {
            summary: "ok".into(),
            title: Some("\u{1b}[31m".into()),
            status: Some("\u{7}".into()),
            memory: None,
        };
        summary
            .shape_result(&mut blank, &secret_mask)
            .expect("shape blank optional fields");
        assert!(blank.title.is_none());
        assert!(blank.status.is_none());

        let mut empty = SummaryResult {
            summary: "\u{7}".into(),
            title: None,
            status: None,
            memory: None,
        };
        let error = summary
            .shape_result(&mut empty, &secret_mask)
            .expect_err("empty summary");
        assert_eq!(error.to_string(), "Summary result was empty.");

        // Malformed carried memory reports a fixed error.
        run_sql(
            "update auto_summary_memory set recap = '\"synthetic-secret\"'
             where project_id = 'summary_project' and provider = 'claude'
               and native_id = 'native-redaction'",
        )
        .await
        .expect("malformed recap");
        let error = match summary
            .prepare(&identity, SummaryContext::default(), &secret_mask)
            .await
        {
            Err(error) => error,
            Ok(_) => panic!("malformed memory prepared"),
        };
        assert_eq!(error.to_string(), "Stored summary memory is invalid.");
        assert!(!error.to_string().contains("synthetic-secret"));
        run_sql(
            "update auto_summary_memory set recap = '{}'
             where project_id = 'summary_project' and provider = 'claude'
               and native_id = 'native-redaction'",
        )
        .await
        .expect("reset recap");
    })
    .await;
}

/// A final label mask can grow a page that was exactly at the escaped limit.
/// The boundary must fail closed without advancing the stored cursor.
#[tokio::test]
async fn auto_summary_prepare_rejects_post_mask_label_overflow() {
    use patterm_harness::auto_summary::SummaryContext;
    use patterm_history::{SummaryCursor, SummarySource};
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    app.scope(async || {
        run_sql(
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('summary_project', 'Summary', '/tmp/summary-overflow', 'now', 'now', 'workspace')",
        )
        .await
    })
    .await
    .expect("project");

    let text = "x".repeat(9_000);
    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = patterm_history::History::open(&database, patterm_history::Options::default())
        .await
        .expect("history");
    seed_summary_history(
        &history,
        "overflow-conversation",
        "overflow-session",
        Some("native-overflow"),
        &[("user", &text)],
    )
    .await;
    publish_summary_prose(&database, "overflow-conversation", &[("User", &text)]).await;

    let source = SummarySource {
        conversation_id: "overflow-conversation".into(),
        provider: "claude".into(),
        native_id: "native-overflow".into(),
        revision: 1,
        message_count: 1,
        total_bytes: text.len() as i64,
    };
    let mut snapshot = history.reader().summary_snapshot().await.expect("snapshot");
    let page = snapshot
        .page(
            &source,
            &SummaryCursor {
                position: 0,
                byte_offset: 0,
                prefix_hash: String::new(),
                message_hash: String::new(),
            },
            1,
            8192,
            &SummaryMask::new(&[]),
        )
        .await
        .expect("page")
        .expect("page text");
    assert_eq!(
        serde_json::to_string(&page.text).expect("json").len() - 2,
        8192
    );

    app.scope(async || {
        let summary = AutoSummaryHistory::new(&history);
        let identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "overflow-session",
            resume_id: Some("native-overflow"),
        };
        let error = match summary
            .prepare(
                &identity,
                SummaryContext::default(),
                &SummaryMask::new(&["User".into()]),
            )
            .await
        {
            Err(error) => error,
            Ok(_) => panic!("post-mask overflow prepared"),
        };
        assert_eq!(
            error.to_string(),
            "Summary text exceeded the limit after redaction."
        );

        let mut snapshot = summary.snapshot().await.expect("snapshot");
        let thread = snapshot
            .load(&identity)
            .await
            .expect("load")
            .expect("thread");
        assert_eq!(thread.state().position, 0);
        assert_eq!(thread.state().byte_offset, 0);
        assert_eq!(thread.state().revision, 0);
    })
    .await;
}

/// Native ingest must scan the original text before a cached literal can
/// split a credential pattern. Import synthetic Claude transcripts, publish
/// through the normal importer, then prepare and read the owner goal.
#[tokio::test]
async fn auto_summary_native_import_redaction_order() {
    use patterm_harness::auto_summary::SummaryContext;
    use patterm_history::{
        History, ImportInputs, ImportRequest, LinkContext, LinkProject, LinkSession, Provider,
        Source,
    };
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    app.scope(async || {
        run_sql(
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('summary_project', 'Summary', '/tmp/summary-native', 'now', 'now', 'workspace')",
        )
        .await
    })
    .await
    .expect("project");

    let prefix = format!("{}-", "sk");
    let cached = "FixtureVaultSegment";
    let suffix = "SyntheticRemainderXYZ";
    let plain = "A plain goal with no credentials.";
    let historical_escape = format!("{prefix}\u{1b}[REDACTED]{suffix}");
    let adjacent = "\u{1b}[31m Authorization: Bearer QaRSuffix\u{1b}[0m".to_owned();
    let plain_control = format!("\u{1b}[31m {plain}\u{1b}[0m");
    let cases = [
        ("contiguous", format!("{prefix}{cached}{suffix}")),
        ("split", format!("{prefix}\u{7}{cached}{suffix}")),
        (
            "normal",
            format!("prefix {prefix}ABCDEFGHIJKLMNOPQRSTUVWXYZ123456 suffix"),
        ),
        ("historical", format!("{prefix}[REDACTED]{suffix}")),
        ("historical_escape", historical_escape.clone()),
        ("bearer", format!("Authorization: Bearer Qin{cached}Tail")),
        ("named", format!("apiKey = \"Qin{cached}Tail\"")),
        (
            "colour",
            format!("Authorization: Bearer QaR\u{1b}[31m{suffix}\u{1b}[0m"),
        ),
        ("adjacent", adjacent.clone()),
        (
            "mixed",
            format!(
                "plain {prefix}ABCDEFGHIJKLMNOPQRSTUVWXYZ123456 and {prefix}\u{7}{cached}{suffix}"
            ),
        ),
        (
            "osc_title",
            format!(
                "\u{1b}]0;Authorization: Bearer QaR{suffix}\u{7} Authorization: Bearer QaR\u{1b}[31m{suffix}\u{1b}[0m"
            ),
        ),
        (
            "osc_link",
            format!(
                "\u{1b}]8;;https://example.invalid/Authorization: Bearer QaR{suffix}\u{7} Authorization: Bearer QaR\u{1b}[31m{suffix}\u{1b}[0m"
            ),
        ),
        ("plain", plain.to_owned()),
        ("plain_control", plain_control.clone()),
    ];

    let root = tempfile::tempdir().expect("source root");
    let projects = root.path().join("claude/projects/-work");
    std::fs::create_dir_all(&projects).expect("project directory");
    for (name, text) in &cases {
        let row = json!({
            "type": "user",
            "uuid": format!("{name}-u1"),
            "timestamp": "2099-01-01T00:00:00.000Z",
            "sessionId": name,
            "message": {"role": "user", "content": [{"type": "text", "text": text}]},
        });
        std::fs::write(projects.join(format!("{name}.jsonl")), format!("{row}\n"))
            .expect("source transcript");
    }

    let history_db = root.path().join("history.db");
    let history = History::open(&history_db, patterm_history::Options::default())
        .await
        .expect("history");
    let inputs = ImportInputs {
        sources: vec![Source::for_path(
            Provider::Claude,
            root.path().join("claude").to_str().expect("root"),
            Some("source_native".into()),
        )],
        link: LinkContext {
            sessions: cases
                .iter()
                .map(|(name, _)| LinkSession {
                    id: format!("{name}-session"),
                    project_id: "summary_project".into(),
                    process_id: None,
                    worktree_id: None,
                    harness: Some("claude".into()),
                    resume_id: Some((*name).into()),
                    cwd: None,
                    started_at: "2099-01-01T00:00:00.000Z".into(),
                    exited_at: None,
                })
                .collect(),
            worktrees: Vec::new(),
            projects: vec![LinkProject {
                id: "summary_project".into(),
                path: root.path().to_string_lossy().into_owned(),
            }],
        },
        secrets: vec![cached.into()],
    };
    let outcome = history
        .ingest(&ImportRequest::default(), &inputs, &mut |_| {})
        .await
        .expect("native import");
    assert_eq!(outcome.totals.conversations_imported, 14);
    let again = history
        .ingest(&ImportRequest::default(), &inputs, &mut |_| {})
        .await
        .expect("repeat import");
    assert_eq!(again.totals.conversations_imported, 0);
    assert_eq!(again.totals.messages_imported, 0);

    // The normal row keeps ordinary surrounding prose and only its credential
    // token is replaced. Overlap rows are withheld whole.
    {
        use laravel::db::sqlx::Connection as _;
        use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
        let mut connection =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&history_db))
                .await
                .expect("history connection");
        let query = "select text from conversation_messages m join conversations c on c.id = m.conversation_id
                     where c.provider_conversation_id = ? limit 1";
        for name in [
            "normal",
            "contiguous",
            "split",
            "bearer",
            "named",
            "mixed",
            "historical",
            "historical_escape",
            "colour",
            "adjacent",
            "osc_title",
            "osc_link",
            "plain",
            "plain_control",
        ] {
            let text: String = laravel::db::sqlx::query_scalar(query)
                .bind(name)
                .fetch_one(&mut connection)
                .await
                .expect("stored text");
            match name {
                "normal" => {
                    assert!(text.starts_with("prefix "), "{text}");
                    assert!(text.ends_with(" suffix"), "{text}");
                    assert!(!text.contains("ABCDEFGHI"), "{text}");
                }
                "historical" => assert_eq!(text, format!("{prefix}[REDACTED]{suffix}")),
                "historical_escape" => assert_eq!(text, historical_escape),
                "colour" => assert_eq!(text, "[REDACTED]"),
                "adjacent" => {
                    assert_eq!(text, "\u{1b}[31m Authorization: Bearer [REDACTED]\u{1b}[0m");
                }
                "plain" => assert_eq!(text, plain),
                "plain_control" => assert_eq!(text, plain_control),
                _ => assert_eq!(text, "[REDACTED]"),
            }
        }
    }

    app.scope(async || {
        let summary = AutoSummaryHistory::new(&history);
        let mask = SummaryMask::new(&[]);
        for (name, _) in &cases {
            let session_id = format!("{name}-session");
            let identity = SummaryIdentity {
                project_id: "summary_project",
                provider: "claude",
                session_id: &session_id,
                resume_id: Some(name),
            };
            let batch = summary
                .prepare(&identity, SummaryContext::default(), &mask)
                .await
                .expect("prepare")
                .expect("prepared batch");
            let mut snapshot = summary.snapshot().await.expect("snapshot");
            let thread = snapshot
                .load(&identity)
                .await
                .expect("load")
                .expect("thread");
            let conversation = thread.source().conversation_id.clone();
            drop(snapshot);
            let mut history_snapshot = history
                .reader()
                .summary_snapshot()
                .await
                .expect("history snapshot");
            let goal = history_snapshot
                .first_user_text(&conversation, &mask)
                .await
                .expect("owner goal");
            if *name == "plain" || *name == "plain_control" {
                assert!(batch.text().contains(plain), "{}", batch.text());
                assert_eq!(goal.as_deref(), Some(plain));
                continue;
            }
            assert!(!batch.text().contains(cached), "{}", batch.text());
            assert!(!batch.text().contains(suffix), "{}", batch.text());
            assert!(!batch.text().contains("Qin"), "{}", batch.text());
            assert!(!batch.text().contains("Tail"), "{}", batch.text());
            assert!(goal.is_none(), "{name}: {goal:?}");
        }
    })
    .await;
}

async fn seed_summary_agent(
    process: &str,
    session: &str,
    resume: Option<&str>,
    status: &str,
    activity: &str,
    started_at: &str,
) {
    let resume = resume.map_or_else(|| "null".to_owned(), |value| format!("'{value}'"));
    run_sql(&format!(
        "insert into processes (id, project_id, parent_process_id, kind, name, status, activity, created_at, updated_at)
         values ('{process}', 'summary_project', null, 'agent', 'Agent', '{status}', '{activity}',
           '2024-01-01T00:00:00Z', '2024-01-01T00:00:00Z');
         insert into sessions (id, project_id, process_id, harness, session_role, resume_id, started_at)
         values ('{session}', 'summary_project', '{process}', 'claude', 'agent', {resume}, '{started_at}');
         insert into auto_summary_enrollments (process_id) values ('{process}')"
    ))
    .await
    .expect("summary agent");
}

async fn store_summary_settings(value: &str, updated: &str) {
    laravel::db::connection(database::APP)
        .expect("APP")
        .query(
            "insert into settings (key, value, updated_at) values ('auto_summaries.v1', ?, ?)
             on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(value)
        .bind(updated)
        .statement()
        .await
        .expect("summary settings");
}

async fn summary_memory(app: &Application, native: &str) -> (i64, String, i64) {
    app.scope(async || {
        laravel::db::connection(database::APP)?
            .query(
                "select position, recap, revision from auto_summary_memory
                 where project_id = 'summary_project' and provider = 'claude' and native_id = ?",
            )
            .bind(native)
            .select_one_as::<(i64, String, i64)>()
            .await?
            .ok_or_else(|| laravel::Error::msg("summary memory"))
    })
    .await
    .expect("summary memory")
}

#[allow(clippy::type_complexity)]
async fn summary_visible(
    app: &Application,
    process: &str,
    session: &str,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    app.scope(async || {
        let process = laravel::db::connection(database::APP)?
            .query(
                "select auto_summary, auto_status, auto_summary_provider,
                  auto_summary_coverage from processes where id = ?",
            )
            .bind(process)
            .select_one_as::<(
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
            )>()
            .await?
            .ok_or_else(|| laravel::Error::msg("summary process"))?;
        let title: Option<String> = laravel::db::connection(database::APP)?
            .query("select auto_title from sessions where id = ?")
            .bind(session)
            .scalar()
            .await?;
        Ok::<_, laravel::Error>((process.0, process.1, process.2, process.3, title))
    })
    .await
    .expect("summary visible")
}

async fn history_execute(database: &std::path::Path, sql: &str) {
    use laravel::db::sqlx::Connection as _;
    use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    let mut connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(database))
            .await
            .expect("history connection");
    laravel::db::sqlx::query(laravel::db::sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut connection)
        .await
        .expect("history SQL");
}

async fn refuse_summary_admission(
    queue: &patterm_server::history::ImportQueue,
    admission: patterm_server::auto_summaries::history::SummaryAdmission,
) {
    let outcome = queue
        .run_now(patterm_server::history::Action::AdmitSummary(admission))
        .await
        .expect("admission ran");
    assert_eq!(outcome["admitted"], serde_json::json!(false), "{outcome}");
}

/// Admission writes the cursor, recap and visible fields only from a fresh
/// history and APP check. An append keeps the paid prefix and advances the
/// internal recap without replacing the visible summary until coverage catches
/// up.
#[tokio::test]
async fn auto_summary_admission_advances_after_append_and_catches_up() {
    use patterm_harness::auto_summary::{SummaryContext, SummaryMemory, SummaryResult};
    use patterm_protocol::auto_summaries::AutoSummarySettings;
    use patterm_server::auto_summaries::history::{
        AutoSummaryHistory, SummaryAdmission, SummaryIdentity, SummaryTarget,
    };
    use patterm_server::history::{Action, ImportQueue};

    let server = server(None).await;
    let app = &server.app;
    app.scope(async || {
        run_sql(
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('summary_project', 'Summary', '/tmp/summary-admission', 'now', 'now', 'workspace')",
        )
        .await
    })
    .await
    .expect("project");
    app.scope(async || {
        seed_summary_agent(
            "summary_agent",
            "summary_session",
            Some("native-admission"),
            "running",
            "idle",
            "2024-01-01T00:00:00Z",
        )
        .await;
        Ok::<_, laravel::Error>(())
    })
    .await
    .expect("thread");

    let settings = AutoSummarySettings {
        enabled: true,
        titles: true,
        ..AutoSummarySettings::default()
    };
    let settings_json = serde_json::to_string(&settings).expect("settings JSON");
    app.scope(async || {
        store_summary_settings(&settings_json, "2024-01-01T00:00:00Z").await;
        Ok::<_, laravel::Error>(())
    })
    .await
    .expect("settings");
    let (settings, updated) = app
        .scope(async || patterm_server::auto_summaries::settings_with_stamp().await)
        .await
        .expect("settings pair");

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = Arc::new(
        patterm_history::History::open(&database, patterm_history::Options::default())
            .await
            .expect("history"),
    );
    seed_summary_history(
        &history,
        "admission-conversation",
        "summary_session",
        Some("native-admission"),
        &[("user", "Goal: ship the thing")],
    )
    .await;
    publish_summary_prose(
        &database,
        "admission-conversation",
        &[("User", "Goal: ship the thing")],
    )
    .await;

    let (queue, worker) = app
        .scope(async || {
            let (queue, worker) = ImportQueue::start(
                history.clone(),
                Arc::new(|_: &patterm_server::history::Action, _: &serde_json::Value| {}),
            );
            Ok::<_, laravel::Error>((queue, worker))
        })
        .await
        .expect("queue");

    let identity = SummaryIdentity {
        project_id: "summary_project",
        provider: "claude",
        session_id: "summary_session",
        resume_id: Some("native-admission"),
    };
    let target = SummaryTarget {
        process_id: "summary_agent",
        session_id: "summary_session",
        harness: "claude",
        resume_id: Some("native-admission"),
    };
    let result = |summary: &str, status: &str, title: &str, goal: &str| SummaryResult {
        title: Some(title.to_owned()),
        status: Some(status.to_owned()),
        summary: summary.to_owned(),
        memory: Some(SummaryMemory {
            goal: goal.to_owned(),
            decisions: "Use the history queue".to_owned(),
            completed: String::new(),
            unresolved: String::new(),
        }),
    };

    let batch = app
        .scope(async || {
            AutoSummaryHistory::new(&history)
                .prepare(&identity, SummaryContext::default(), &SummaryMask::new(&[]))
                .await
        })
        .await
        .expect("prepare")
        .expect("batch");
    let admission = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        updated.clone(),
        result(
            "The owner wants the thing shipped.",
            "Building the thing",
            "Ship the thing",
            "Ship the thing",
        ),
    )
    .expect("admission");
    let debug = format!("{admission:?}");
    assert!(!debug.contains("owner wants"), "{debug}");
    assert!(!debug.contains("Ship the thing"), "{debug}");
    assert!(!debug.contains("native-admission"), "{debug}");

    let outcome = app
        .scope(async || queue.run_now(Action::AdmitSummary(admission)).await)
        .await
        .expect("admit");
    assert_eq!(outcome["admitted"], json!(true), "{outcome}");
    assert_eq!(outcome["visibleChanged"], json!(true), "{outcome}");

    let (position, recap, revision) = summary_memory(app, "native-admission").await;
    assert_eq!((position, revision), (1, 1));
    assert!(recap.contains("Ship the thing"), "{recap}");
    let visible = summary_visible(app, "summary_agent", "summary_session").await;
    assert_eq!(
        visible.0.as_deref(),
        Some("The owner wants the thing shipped.")
    );
    assert_eq!(visible.1.as_deref(), Some("Building the thing"));
    assert_eq!(visible.2.as_deref(), Some("claude"));
    assert_eq!(visible.3.as_deref(), Some("complete"));
    assert_eq!(visible.4.as_deref(), Some("Ship the thing"));

    let recent = queue
        .snapshot()
        .recent
        .into_iter()
        .next()
        .expect("recent job");
    assert_eq!(recent.action, "admit_summary");
    assert_eq!(recent.project_id.as_deref(), Some("summary_project"));
    assert_eq!(recent.error, None);
    let stored = serde_json::to_string(&recent.result).expect("job result");
    assert!(!stored.contains("owner wants"), "{stored}");
    assert!(!stored.contains("Building"), "{stored}");

    // An append after preparation keeps the consumed prefix valid. A further
    // append before admission makes the fresh coverage catching-up.
    append_summary_prose(
        &history,
        &database,
        "admission-conversation",
        1,
        "User",
        "Second message",
    )
    .await;
    let batch = app
        .scope(async || {
            AutoSummaryHistory::new(&history)
                .prepare(&identity, SummaryContext::default(), &SummaryMask::new(&[]))
                .await
        })
        .await
        .expect("prepare")
        .expect("batch");
    append_summary_prose(
        &history,
        &database,
        "admission-conversation",
        2,
        "User",
        "Third message",
    )
    .await;
    let admission = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        updated.clone(),
        result(
            "A catch-up recap.",
            "Catching up",
            "Catch up title",
            "Catch up goal",
        ),
    )
    .expect("admission");
    let outcome = app
        .scope(async || queue.run_now(Action::AdmitSummary(admission)).await)
        .await
        .expect("admit");
    assert_eq!(outcome["admitted"], json!(true), "{outcome}");
    assert_eq!(outcome["visibleChanged"], json!(false), "{outcome}");
    let (position, recap, revision) = summary_memory(app, "native-admission").await;
    assert_eq!((position, revision), (2, 2));
    assert!(recap.contains("Catch up goal"), "{recap}");
    let visible = summary_visible(app, "summary_agent", "summary_session").await;
    assert_eq!(
        visible.0.as_deref(),
        Some("The owner wants the thing shipped.")
    );
    assert_eq!(visible.1.as_deref(), Some("Building the thing"));
    assert_eq!(visible.3.as_deref(), Some("complete"));
    assert_eq!(visible.4.as_deref(), Some("Ship the thing"));

    // The next batch covers the appended message, so the visible fields move.
    let batch = app
        .scope(async || {
            AutoSummaryHistory::new(&history)
                .prepare(&identity, SummaryContext::default(), &SummaryMask::new(&[]))
                .await
        })
        .await
        .expect("prepare")
        .expect("batch");
    let admission = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        updated.clone(),
        result("A fresh recap.", "Working", "Fresh title", "Fresh goal"),
    )
    .expect("admission");
    let outcome = app
        .scope(async || queue.run_now(Action::AdmitSummary(admission)).await)
        .await
        .expect("admit");
    assert_eq!(outcome["admitted"], json!(true), "{outcome}");
    assert_eq!(outcome["visibleChanged"], json!(true), "{outcome}");
    let (position, _, revision) = summary_memory(app, "native-admission").await;
    assert_eq!((position, revision), (3, 3));
    let visible = summary_visible(app, "summary_agent", "summary_session").await;
    assert_eq!(visible.0.as_deref(), Some("A fresh recap."));
    assert_eq!(visible.1.as_deref(), Some("Working"));
    assert_eq!(visible.3.as_deref(), Some("complete"));
    assert_eq!(visible.4.as_deref(), Some("Fresh title"));

    // Visible title/status fold the original before the bounded shape, so a
    // credential joined by folding is caught before substitution and the cap
    // stays final.
    append_summary_prose(
        &history,
        &database,
        "admission-conversation",
        3,
        "User",
        "Fourth message",
    )
    .await;
    let batch = app
        .scope(async || {
            AutoSummaryHistory::new(&history)
                .prepare(&identity, SummaryContext::default(), &SummaryMask::new(&[]))
                .await
        })
        .await
        .expect("prepare")
        .expect("batch");
    let admission = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        updated.clone(),
        result(
            "Visible summary stays.",
            "Working\nAPI_KEY=abcdefgh",
            "Title\nwith\nlines",
            "Fold goal",
        ),
    )
    .expect("admission");
    let outcome = app
        .scope(async || queue.run_now(Action::AdmitSummary(admission)).await)
        .await
        .expect("admit");
    assert_eq!(outcome["admitted"], json!(true), "{outcome}");
    let visible = summary_visible(app, "summary_agent", "summary_session").await;
    assert_eq!(visible.0.as_deref(), Some("Visible summary stays."));
    assert_eq!(visible.4.as_deref(), Some("Title with lines"));
    let status = visible.1.as_deref().unwrap_or_default();
    assert!(!status.contains("abcdefgh"), "{status}");
    assert!(!status.contains('\n'), "{status}");
    assert!(status.chars().all(|c| c == '#'), "{status}");

    // A short ready vault value can otherwise mask the raw prefix and hide a
    // longer value joined by CR or ANSI. Both the visible summary and the
    // typed recap must withhold the whole field.
    app.scope(async || {
        let secrets = laravel::resolve::<patterm_server::secrets::Secrets>().await?;
        let vault = secrets.vault();
        for (id, value) in [
            ("overlap_short", "ReviewFixtureHead"),
            ("overlap_long", "ReviewFixtureHeadSyntheticRemainder"),
        ] {
            let sealed = vault
                .seal(id, &serde_json::json!({"value": value}).to_string())
                .expect("seal fixture");
            laravel::db::connection(database::APP)?
                .query(
                    "insert into session_secrets (id, project_id, session_id, name, kind, purpose,
                      status, allowed_hosts, uses, injection, ciphertext, expires_at, created_at,
                      updated_at)
                     values (?, 'summary_project', 'summary_session', ?, 'api_key', '', 'ready',
                       '[]', '[\"env\"]', null, ?, null, '2024-01-01T00:00:00Z',
                       '2024-01-01T00:00:00Z')",
                )
                .bind(id)
                .bind(id)
                .bind(sealed)
                .statement()
                .await?;
        }
        Ok::<_, laravel::Error>(())
    })
    .await
    .expect("ready vault values");

    append_summary_prose(
        &history,
        &database,
        "admission-conversation",
        4,
        "User",
        "Fifth message",
    )
    .await;
    let batch = app
        .scope(async || {
            AutoSummaryHistory::new(&history)
                .prepare(&identity, SummaryContext::default(), &SummaryMask::new(&[]))
                .await
        })
        .await
        .expect("prepare")
        .expect("batch");
    let admission = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        updated.clone(),
        result(
            "ReviewFixtureHead\rSyntheticRemainder",
            "Plain status",
            "Plain title",
            "ReviewFixtureHead\u{1b}[31mSyntheticRemainder",
        ),
    )
    .expect("admission");
    let outcome = app
        .scope(async || queue.run_now(Action::AdmitSummary(admission)).await)
        .await
        .expect("admit");
    assert_eq!(outcome["admitted"], json!(true), "{outcome}");
    let visible = summary_visible(app, "summary_agent", "summary_session").await;
    let visible_summary = visible.0.as_deref().unwrap_or_default();
    assert!(
        !visible_summary.contains("ReviewFixtureHead"),
        "{visible_summary}"
    );
    assert!(
        !visible_summary.contains("SyntheticRemainder"),
        "{visible_summary}"
    );
    assert!(
        visible_summary.chars().all(|c| c == '#'),
        "{visible_summary}"
    );
    let (_, recap, _) = summary_memory(app, "native-admission").await;
    assert!(!recap.contains("ReviewFixtureHead"), "{recap}");
    assert!(!recap.contains("SyntheticRemainder"), "{recap}");

    // Crossing exact known spans: longest-first substitution would consume
    // the second value's prefix, so the whole field is withheld.
    app.scope(async || {
        let secrets = laravel::resolve::<patterm_server::secrets::Secrets>().await?;
        let vault = secrets.vault();
        for (id, value) in [
            ("crossing_prefix", "SyntheticApprovalPrefix"),
            ("crossing_tail", "PrefixPrivateTail"),
        ] {
            let sealed = vault
                .seal(id, &serde_json::json!({"value": value}).to_string())
                .expect("seal fixture");
            laravel::db::connection(database::APP)?
                .query(
                    "insert into session_secrets (id, project_id, session_id, name, kind, purpose,
                      status, allowed_hosts, uses, injection, ciphertext, expires_at, created_at,
                      updated_at)
                     values (?, 'summary_project', 'summary_session', ?, 'api_key', '', 'ready',
                       '[]', '[\"env\"]', null, ?, null, '2024-01-01T00:00:00Z',
                       '2024-01-01T00:00:00Z')",
                )
                .bind(id)
                .bind(id)
                .bind(sealed)
                .statement()
                .await?;
        }
        Ok::<_, laravel::Error>(())
    })
    .await
    .expect("crossing vault values");

    append_summary_prose(
        &history,
        &database,
        "admission-conversation",
        5,
        "User",
        "Sixth message",
    )
    .await;
    let batch = app
        .scope(async || {
            AutoSummaryHistory::new(&history)
                .prepare(&identity, SummaryContext::default(), &SummaryMask::new(&[]))
                .await
        })
        .await
        .expect("prepare")
        .expect("batch");
    let admission = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        updated.clone(),
        result(
            "SyntheticApprovalPrefixPrivateTail",
            "Plain status",
            "Plain title",
            "SyntheticApprovalPrefix\rPrivateTail",
        ),
    )
    .expect("admission");
    let outcome = app
        .scope(async || queue.run_now(Action::AdmitSummary(admission)).await)
        .await
        .expect("admit");
    assert_eq!(outcome["admitted"], json!(true), "{outcome}");
    let visible = summary_visible(app, "summary_agent", "summary_session").await;
    let visible_summary = visible.0.as_deref().unwrap_or_default();
    assert!(
        !visible_summary.contains("SyntheticApprovalPrefix"),
        "{visible_summary}"
    );
    assert!(
        !visible_summary.contains("PrivateTail"),
        "{visible_summary}"
    );
    assert!(
        visible_summary.chars().all(|c| c == '#'),
        "{visible_summary}"
    );
    let (_, recap, _) = summary_memory(app, "native-admission").await;
    assert!(!recap.contains("SyntheticApprovalPrefix"), "{recap}");
    assert!(!recap.contains("PrivateTail"), "{recap}");

    queue.stop();
    worker.await.expect("queue worker");
}

/// Admission refuses work whose thread, settings, consumed prefix or observed
/// revision moved while the result waited. It keeps the raw result out of
/// queue diagnostics and reports a fixed, text-free error for a bad result.
#[tokio::test]
async fn auto_summary_admission_refuses_stale_and_invalid_results() {
    use patterm_harness::auto_summary::{SummaryContext, SummaryMemory, SummaryResult};
    use patterm_protocol::auto_summaries::{
        AutoSummarySettings, AutoSummarySettingsPatch, SummaryModelsPatch, SummaryProvider,
        SummaryReasoningPatch,
    };
    use patterm_server::auto_summaries::history::{
        AutoSummaryHistory, SummaryAdmission, SummaryIdentity, SummaryTarget,
    };
    use patterm_server::history::{Action, ImportQueue};

    let server = server(None).await;
    let app = &server.app;
    app.scope(async || {
        run_sql(
            "insert into harness_installations (id, harness, executable_path, version, status, discovered_at, last_checked_at)
             values ('harness_codex', 'codex', '/usr/bin/codex', '1', 'available',
               '2024-01-01T00:00:00Z', '2024-01-01T00:00:00Z');
             insert into projects (id, name, path, created_at, updated_at, kind) values
               ('summary_project', 'Summary', '/tmp/summary-refuse', 'now', 'now', 'workspace')",
        )
        .await
    })
    .await
    .expect("project");
    app.scope(async || {
        seed_summary_agent(
            "summary_agent",
            "summary_session",
            Some("native-refuse"),
            "running",
            "idle",
            "2024-01-01T00:00:00Z",
        )
        .await;
        Ok::<_, laravel::Error>(())
    })
    .await
    .expect("thread");

    let settings = AutoSummarySettings {
        enabled: true,
        provider: SummaryProvider::Codex,
        titles: true,
        ..AutoSummarySettings::default()
    };
    let settings_json = serde_json::to_string(&settings).expect("settings JSON");
    app.scope(async || {
        store_summary_settings(&settings_json, "2024-01-01T00:00:00Z").await;
        Ok::<_, laravel::Error>(())
    })
    .await
    .expect("settings");
    let (settings, updated) = app
        .scope(async || patterm_server::auto_summaries::settings_with_stamp().await)
        .await
        .expect("settings pair");
    let stamp = std::cell::RefCell::new(updated);

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = Arc::new(
        patterm_history::History::open(&database, patterm_history::Options::default())
            .await
            .expect("history"),
    );
    seed_summary_history(
        &history,
        "refuse-conversation",
        "summary_session",
        Some("native-refuse"),
        &[("user", "Goal: keep the refund")],
    )
    .await;
    publish_summary_prose(
        &database,
        "refuse-conversation",
        &[("User", "Goal: keep the refund")],
    )
    .await;

    let (queue, worker) = app
        .scope(async || {
            let (queue, worker) = ImportQueue::start(
                history.clone(),
                Arc::new(|_: &patterm_server::history::Action, _: &serde_json::Value| {}),
            );
            Ok::<_, laravel::Error>((queue, worker))
        })
        .await
        .expect("queue");

    let identity = SummaryIdentity {
        project_id: "summary_project",
        provider: "claude",
        session_id: "summary_session",
        resume_id: Some("native-refuse"),
    };
    let target = SummaryTarget {
        process_id: "summary_agent",
        session_id: "summary_session",
        harness: "claude",
        resume_id: Some("native-refuse"),
    };
    let result = || SummaryResult {
        title: Some("Refund status".to_owned()),
        status: Some("Keeping the refund".to_owned()),
        summary: "The owner wants the refund kept.".to_owned(),
        memory: Some(SummaryMemory {
            goal: "Keep the refund".to_owned(),
            decisions: String::new(),
            completed: String::new(),
            unresolved: String::new(),
        }),
    };

    let batch = app
        .scope(async || {
            AutoSummaryHistory::new(&history)
                .prepare(&identity, SummaryContext::default(), &SummaryMask::new(&[]))
                .await
        })
        .await
        .expect("prepare")
        .expect("batch");
    // A target that moved off the prepared session/resume/harness is refused
    // even when the native source still resolves.
    assert!(
        SummaryAdmission::from_batch(
            &batch,
            SummaryTarget {
                session_id: "other_session",
                ..target
            },
            settings.clone(),
            stamp.borrow().clone(),
            result(),
        )
        .is_none()
    );
    assert!(
        SummaryAdmission::from_batch(
            &batch,
            SummaryTarget {
                resume_id: Some("other-native"),
                ..target
            },
            settings.clone(),
            stamp.borrow().clone(),
            result(),
        )
        .is_none()
    );
    assert!(
        SummaryAdmission::from_batch(
            &batch,
            SummaryTarget {
                harness: "codex",
                ..target
            },
            settings.clone(),
            stamp.borrow().clone(),
            result(),
        )
        .is_none()
    );

    let admission = || {
        SummaryAdmission::from_batch(
            &batch,
            target,
            settings.clone(),
            stamp.borrow().clone(),
            result(),
        )
        .expect("admission")
    };
    let patch = || AutoSummarySettingsPatch {
        enabled: Some(settings.enabled),
        provider: Some(settings.provider),
        models: Some(SummaryModelsPatch {
            claude: Some(settings.models.claude.clone()),
            codex: Some(settings.models.codex.clone()),
            opencode: Some(settings.models.opencode.clone()),
        }),
        reasoning: Some(SummaryReasoningPatch {
            claude: Some(settings.reasoning.claude.clone()),
            codex: Some(settings.reasoning.codex.clone()),
        }),
        interval_seconds: Some(settings.interval_seconds),
        titles: Some(settings.titles),
    };

    let original = admission();
    let queued = original.clone();
    original.cancel();
    refuse_summary_admission(&queue, queued).await;
    assert_eq!(summary_memory(app, "native-refuse").await.2, 0);

    // A real identical save still invalidates, and so does a second fast save.
    for _ in 0..2 {
        let before = stamp.borrow().clone();
        let saved = app
            .scope(async || patterm_server::auto_summaries::update(patch()).await)
            .await
            .expect("identical settings save");
        assert_eq!(saved, settings);
        let (_, after) = app
            .scope(async || patterm_server::auto_summaries::settings_with_stamp().await)
            .await
            .expect("save stamp");
        assert_ne!(before, after);
        refuse_summary_admission(&queue, admission()).await;
        assert_eq!(summary_memory(app, "native-refuse").await.2, 0);
        *stamp.borrow_mut() = after;
    }

    app.scope(async || {
        let changed = AutoSummarySettings {
            titles: false,
            interval_seconds: 60,
            ..settings.clone()
        };
        store_summary_settings(
            &serde_json::to_string(&changed).expect("changed settings"),
            "2024-01-02T00:00:00Z",
        )
        .await;
        Ok::<_, laravel::Error>(())
    })
    .await
    .expect("changed settings");
    refuse_summary_admission(&queue, admission()).await;
    assert_eq!(summary_memory(app, "native-refuse").await.2, 0);
    app.scope(async || {
        store_summary_settings(&settings_json, "2024-01-01T00:00:00Z").await;
        Ok::<_, laravel::Error>(())
    })
    .await
    .expect("restored settings");

    app.scope(async || {
        run_sql("update processes set status = 'closed' where id = 'summary_agent'").await
    })
    .await
    .expect("closed");
    refuse_summary_admission(&queue, admission()).await;
    app.scope(async || {
        run_sql("update processes set status = 'running' where id = 'summary_agent'").await
    })
    .await
    .expect("reopened");

    app.scope(async || {
        run_sql(
            "insert into sessions (id, project_id, process_id, harness, session_role, resume_id, started_at)
             values ('newer_session', 'summary_project', null, 'claude', 'agent', 'native-refuse',
               '2024-01-02T00:00:00Z')",
        )
        .await
    })
    .await
    .expect("newer session");
    refuse_summary_admission(&queue, admission()).await;
    app.scope(async || run_sql("delete from sessions where id = 'newer_session'").await)
        .await
        .expect("newer session removed");

    app.scope(async || {
        run_sql("update auto_summary_memory set stale = 1 where native_id = 'native-refuse'").await
    })
    .await
    .expect("stale");
    refuse_summary_admission(&queue, admission()).await;
    app.scope(async || {
        run_sql(
            "update auto_summary_memory set stale = 0, paused = 1 where native_id = 'native-refuse'",
        )
        .await
    })
    .await
    .expect("paused");
    refuse_summary_admission(&queue, admission()).await;
    app.scope(async || {
        run_sql("update auto_summary_memory set paused = 0 where native_id = 'native-refuse'").await
    })
    .await
    .expect("fresh again");

    app.scope(async || {
        run_sql(
            "update auto_summary_memory set revision = revision + 1
             where native_id = 'native-refuse'",
        )
        .await
    })
    .await
    .expect("revision moved");
    refuse_summary_admission(&queue, admission()).await;
    app.scope(async || {
        run_sql(
            "update auto_summary_memory set revision = revision - 1
             where native_id = 'native-refuse'",
        )
        .await
    })
    .await
    .expect("revision restored");

    change_summary_prefix(&database, "refuse-conversation", 0, "changed").await;
    refuse_summary_admission(&queue, admission()).await;
    let first_hash = summary_hash("User\nGoal: keep the refund");
    change_summary_prefix(
        &database,
        "refuse-conversation",
        0,
        &summary_hash(&format!("\n{first_hash}")),
    )
    .await;

    history_execute(
        &database,
        "update conversations set project_id = 'other_project'
         where id = 'refuse-conversation'",
    )
    .await;
    refuse_summary_admission(&queue, admission()).await;
    history_execute(
        &database,
        "update conversations set project_id = 'summary_project'
         where id = 'refuse-conversation'",
    )
    .await;

    // A bad result fails with a fixed message; neither the result nor its
    // context reaches the queue snapshot.
    let empty = SummaryAdmission::from_batch(
        &batch,
        target,
        settings.clone(),
        stamp.borrow().clone(),
        SummaryResult {
            title: Some("Secret title".to_owned()),
            status: Some("Secret status".to_owned()),
            summary: String::new(),
            memory: Some(SummaryMemory {
                goal: "Secret goal".to_owned(),
                decisions: String::new(),
                completed: String::new(),
                unresolved: String::new(),
            }),
        },
    )
    .expect("admission");
    let debug = format!("{empty:?}");
    assert!(!debug.contains("Secret"), "{debug}");
    let error = app
        .scope(async || queue.run_now(Action::AdmitSummary(empty)).await)
        .await
        .expect_err("empty summary");
    assert_eq!(error, "Summary admission failed.");
    let recent = queue
        .snapshot()
        .recent
        .into_iter()
        .next()
        .expect("recent job");
    assert_eq!(recent.error.as_deref(), Some("Summary admission failed."));
    let log = serde_json::to_string(&recent).expect("recent job JSON");
    assert!(!log.contains("Secret"), "{log}");
    assert!(!log.contains("refund"), "{log}");

    history
        .writer()
        .delete_conversation("refuse-conversation")
        .await
        .expect("deleted history");
    refuse_summary_admission(&queue, admission()).await;

    queue.stop();
    worker.await.expect("queue worker");
}

/// A history snapshot older than an append must not invalidate the newer
/// cursor it reads from app.db. The one-reader pool proves the fresh check
/// releases the superseded snapshot before acquiring another.
#[tokio::test]
async fn auto_summary_history_superseded_snapshot_keeps_appended_cursor() {
    use patterm_history::Options;
    use patterm_server::auto_summaries::history::{AutoSummaryHistory, Coverage, SummaryIdentity};

    let server = server(None).await;
    let app = &server.app;
    app.scope(async || {
        run_sql(
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('summary_project', 'Race', '/tmp/race', 'now', 'now', 'workspace')",
        )
        .await
    })
    .await
    .expect("project");

    let history_dir = tempfile::tempdir().expect("history directory");
    let database = history_dir.path().join("history.db");
    let history = patterm_history::History::open(
        &database,
        Options {
            readers: 1,
            ..Options::default()
        },
    )
    .await
    .expect("history");
    let first = "First race message";
    let second = "Second race message";
    seed_summary_history(
        &history,
        "race-conversation",
        "race-session",
        Some("native-race"),
        &[("user", first)],
    )
    .await;
    publish_summary_prose(&database, "race-conversation", &[("User", first)]).await;

    let first_hash = summary_hash(&format!("User\n{first}"));
    let first_prefix = summary_hash(&format!("\n{first_hash}"));
    app.scope(async || {
        run_sql(&format!(
            "insert into auto_summary_memory
               (project_id, provider, native_id, position, byte_offset, prefix_hash,
                message_hash, recap, origin, stale, paused, revision)
             values ('summary_project', 'claude', 'native-race', 1, 0, '{first_prefix}',
                '', '{{}}', 'beginning', 0, 0, 1)"
        ))
        .await
    })
    .await
    .expect("state");

    app.scope(async || {
        let summary = AutoSummaryHistory::new(&history);
        let identity = SummaryIdentity {
            project_id: "summary_project",
            provider: "claude",
            session_id: "race-session",
            resume_id: Some("native-race"),
        };
        // A resolves the thread at one row and keeps the pool's only reader.
        let mut a = summary.snapshot().await.expect("snapshot");
        let a_thread = a
            .load(&identity)
            .await
            .expect("load")
            .expect("race conversation");
        assert_eq!(a_thread.source().message_count, 1);

        // B appends and saves the newer cursor without another history reader.
        append_summary_prose(&history, &database, "race-conversation", 1, "User", second).await;
        let second_hash = summary_hash(&format!("User\n{second}"));
        let second_prefix = summary_hash(&format!("{first_prefix}\n{second_hash}"));
        run_sql(&format!(
            "update auto_summary_memory set position = 2, byte_offset = 0,
               prefix_hash = '{second_prefix}', message_hash = '', revision = 2,
               updated_at = '2024-01-01T00:00:02Z'
             where project_id = 'summary_project' and provider = 'claude'
               and native_id = 'native-race' and revision = 1 and stale = 0 and paused = 0"
        ))
        .await
        .expect("B cursor");

        // A sees app position 2 against its one-row snapshot. It must abandon the
        // superseded read and leave B's valid cursor untouched.
        assert!(a.load(&identity).await.expect("load").is_none());
        drop(a);

        let mut check = summary.snapshot().await.expect("snapshot");
        let current_thread = check
            .load(&identity)
            .await
            .expect("load")
            .expect("race conversation");
        let current = current_thread.source();
        assert_eq!(current.message_count, 2);
        let state = current_thread.state();
        assert_eq!(
            (state.position, state.byte_offset, state.revision),
            (2, 0, 2)
        );
        assert!(!state.stale && !state.paused);
        assert_eq!(Coverage::of(current, state), Coverage::Complete);
    })
    .await;
}

async fn replace_and_relink_summary(
    history: &patterm_history::History,
    database: &std::path::Path,
    conversation_id: &str,
    project_id: &str,
    label: &str,
    text: &str,
) {
    history
        .writer()
        .replace_messages(
            conversation_id,
            &[patterm_history::NewMessage {
                id: format!("{conversation_id}-0"),
                seq: 0,
                role: "user".into(),
                kind: "message".into(),
                text: text.into(),
                metadata: "{}".into(),
                created_at: "2024-01-01T00:00:00Z".into(),
                ..patterm_history::NewMessage::default()
            }],
        )
        .await
        .expect("replaced message");

    use laravel::db::sqlx::Connection as _;
    use laravel::db::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    let mut connection =
        SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(database))
            .await
            .expect("history connection");
    let message_hash = summary_hash(&format!("{label}\n{text}"));
    let prefix = summary_hash(&format!("\n{message_hash}"));
    laravel::db::sqlx::query("insert into summary_prose values (?, 0, ?, ?, ?, ?, ?)")
        .bind(conversation_id)
        .bind(format!("{conversation_id}-0"))
        .bind(label)
        .bind(text.len() as i64)
        .bind(&message_hash)
        .bind(&prefix)
        .execute(&mut connection)
        .await
        .expect("replaced prose");
    laravel::db::sqlx::query(
        "update summary_prose_sources set revision = revision + 1, message_count = 1,
          total_bytes = ?, content_hash = ? where conversation_id = ?",
    )
    .bind(text.len() as i64)
    .bind(&prefix)
    .bind(conversation_id)
    .execute(&mut connection)
    .await
    .expect("replaced source");
    laravel::db::sqlx::query("update conversations set project_id = ? where id = ?")
        .bind(project_id)
        .bind(conversation_id)
        .execute(&mut connection)
        .await
        .expect("relinked conversation");
}

/// Copies the synthetic transcripts into `home`, filling in `<root>`.
fn copy_home(from: &std::path::Path, to: &std::path::Path, root: &str) {
    for entry in std::fs::read_dir(from).expect("fixture home") {
        let entry = entry.expect("entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            std::fs::create_dir_all(&target).expect("directory");
            copy_home(&entry.path(), &target, root);
        } else {
            let text = std::fs::read_to_string(entry.path()).expect("transcript");
            std::fs::write(target, text.replace("<root>", root)).expect("copy");
        }
    }
}

/// Each imported conversation, message and file by the names the goldens
/// use, as the capture script names them.
async fn imported_ids(history: &std::path::Path) -> Vec<(String, String)> {
    use laravel::db::sqlx::{self, Connection as _};
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(history)
        .read_only(true);
    let mut db = sqlx::SqliteConnection::connect_with(&options)
        .await
        .expect("history.db");
    let mut names = Vec::new();
    let conversations: Vec<(String, String)> =
        sqlx::query_as("select id, provider_conversation_id from conversations")
            .fetch_all(&mut db)
            .await
            .expect("conversations");
    for (id, native) in conversations {
        names.push((id, format!("<conversation:{native}>")));
    }
    let messages: Vec<(String, String, i64)> = sqlx::query_as(
        "select m.id, c.provider_conversation_id, m.seq
         from conversation_messages m join conversations c on c.id = m.conversation_id",
    )
    .fetch_all(&mut db)
    .await
    .expect("messages");
    for (id, native, seq) in messages {
        names.push((id, format!("<message:{native}:{seq}>")));
    }
    let files: Vec<(String, String)> =
        sqlx::query_as("select id, path from conversation_import_files")
            .fetch_all(&mut db)
            .await
            .expect("files");
    for (id, path) in files {
        let name = std::path::Path::new(&path)
            .file_name()
            .and_then(|name| name.to_str())
            .expect("file name")
            .to_owned();
        names.push((id, format!("<file:{name}>")));
    }
    names
}

/// Names imported records by their CLIs' IDs. Replies that show imported
/// conversations also have their import times, which differ every run, read
/// `<now>`; the transcripts' own times are in 2099.
fn name_ids(text: &str, ids: &[(String, String)], imported: bool) -> String {
    let named = ids
        .iter()
        .fold(text.to_owned(), |text, (id, name)| text.replace(id, name));
    if !imported {
        return named;
    }
    regex::Regex::new(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z")
        .expect("pattern")
        .replace_all(&named, |found: &regex::Captures<'_>| {
            if found[0].starts_with("2099") {
                found[0].to_owned()
            } else {
                "<now>".to_owned()
            }
        })
        .into_owned()
}

fn no_mask() -> SummaryMask {
    SummaryMask::new(&[])
}

/// Runs `;`-separated statements against app.db.
async fn run_sql(sql: &str) -> laravel::Result<()> {
    for statement in sql
        .split(';')
        .map(str::trim)
        .filter(|statement| !statement.is_empty())
    {
        laravel::db::connection(database::APP)?
            // The checked-in goldens and the fixture above.
            .query(laravel::db::sqlx::AssertSqlSafe(statement.to_owned()))
            .statement()
            .await?;
    }
    Ok(())
}

async fn mcp_request(socket: &std::path::Path, request: &serde_json::Value) -> serde_json::Value {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
    let mut line = request.clone();
    line["version"] = json!(2);
    line["id"] = json!(1);
    let stream = tokio::net::UnixStream::connect(socket)
        .await
        .expect("MCP socket");
    let (read, mut write) = stream.into_split();
    write
        .write_all(format!("{line}\n").as_bytes())
        .await
        .expect("request");
    let mut reply = String::new();
    tokio::io::BufReader::new(read)
        .read_line(&mut reply)
        .await
        .expect("reply");
    let mut reply: serde_json::Value = serde_json::from_str(&reply).expect("JSON reply");
    reply.as_object_mut().expect("object").remove("id");
    reply
}

/// A schema as the helpers advertise it (`advertised_schema` in
/// patterm-mcp-shim): no `$schema`, empty `required` or `properties`.
fn advertised(schema: &serde_json::Value) -> serde_json::Value {
    match schema {
        serde_json::Value::Object(fields) => serde_json::Value::Object(
            fields
                .iter()
                .filter(|(key, value)| {
                    !(*key == "$schema"
                        || (*key == "required" && value.as_array().is_some_and(Vec::is_empty))
                        || (*key == "properties"
                            && value.as_object().is_some_and(serde_json::Map::is_empty)))
                })
                .map(|(key, value)| (key.clone(), advertised(value)))
                .collect(),
        ),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(advertised).collect())
        }
        other => other.clone(),
    }
}

/// What agents read of a reply: schemas as advertised, call timings as 0,
/// psychoscript's diagnostics without their `Error: ` prefix and source
/// location, which M0.1 found differ between its releases. What each run
/// makes anew reads the same in both: generated UUIDs as `<uuid>`, the
/// current time as `<time>` and lease expiries as 0.
fn as_read(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(fields) => serde_json::Value::Object(
            fields
                .iter()
                // TypeScript-only registry fields; no helper reads them.
                .filter(|(key, _)| *key != "hidden" && *key != "changes")
                .map(|(key, value)| {
                    let value = match key.as_str() {
                        "inputSchema" => advertised(value),
                        "ms" => json!(0),
                        "expires_at" if value.is_number() => json!(0),
                        "message" => value
                            .as_str()
                            .map_or_else(|| value.clone(), |text| json!(diagnostic(text))),
                        _ => as_read(value),
                    };
                    (key.clone(), value)
                })
                .collect(),
        ),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(as_read).collect())
        }
        serde_json::Value::String(text) => json!(made_anew(text)),
        // JavaScript has one number type: 0.0 and 0 read the same.
        serde_json::Value::Number(number)
            if number.as_f64().is_some_and(|value| {
                value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0
            }) && number.is_f64() =>
        {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a whole number within 2^53"
            )]
            let whole = number.as_f64().map_or(0, |value| value as i64);
            json!(whole)
        }
        other => other.clone(),
    }
}

/// `text` with its generated UUIDs and times other than the fixture's
/// (December 2026's first) replaced.
fn made_anew(text: &str) -> String {
    static UUID: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new("[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
            .expect("UUID pattern")
    });
    static TIME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z").expect("time pattern")
    });
    let text = UUID.replace_all(text, "<uuid>");
    TIME.replace_all(&text, |time: &regex::Captures<'_>| {
        if time[0].starts_with("2026-12-01T") {
            time[0].to_owned()
        } else {
            "<time>".to_owned()
        }
    })
    .into_owned()
}

fn diagnostic(message: &str) -> String {
    let message = message.strip_prefix("Error: ").unwrap_or(message);
    let message = message
        .split("\n    at <program>:")
        .next()
        .unwrap_or(message);
    match message.rfind(" (line ") {
        Some(at) if message.ends_with(')') => message[..at].to_owned(),
        _ => message.to_owned(),
    }
}

/// The TypeScript reply narrowed to the tools this server registers.
fn registered_only(
    name: &str,
    reply: &serde_json::Value,
    registered: &[String],
) -> serde_json::Value {
    let mut reply = reply.clone();
    let keep = |tools: &mut serde_json::Value| {
        if let Some(list) = tools.as_array_mut() {
            list.retain(|tool| registered.iter().any(|name| tool["name"] == json!(name)));
        }
    };
    if reply.get("result").is_none() {
        return reply;
    }
    if name.starts_with("catalog") {
        keep(&mut reply["result"]);
    } else if let Some(tools) = reply["result"].get_mut("tools") {
        keep(tools);
        let count = reply["result"]["tools"].as_array().map_or(0, Vec::len);
        if let Some(namespaces) = reply["result"]
            .get_mut("namespaces")
            .and_then(|namespaces| namespaces.as_array_mut())
        {
            for namespace in namespaces {
                namespace["tools_cached"] = json!(count);
            }
        }
    }
    reply
}

/// The golden with the PLAN's intentional MCP contract changes made:
/// `browser_open` no longer offers a `patchright` path, so its usage drops
/// the note about it.
fn planned_changes(mut golden: serde_json::Value) -> serde_json::Value {
    fn walk(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(fields) => {
                if fields.get("name") == Some(&json!("browser_open"))
                    && let Some(serde_json::Value::Array(notes)) = fields.get_mut("usageNotes")
                {
                    notes.retain(|note| {
                        !note
                            .as_str()
                            .is_some_and(|note| note.contains("`patchright` path"))
                    });
                }
                fields.values_mut().for_each(walk);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(walk),
            _ => {}
        }
    }
    walk(&mut golden);
    golden
}

/// Search results as a set, without bm25 scores or titles. history.db's
/// index holds the same documents in a different layout, so its scores
/// differ slightly from TypeScript's. Until sessions record resume IDs (M4),
/// TypeScript also indexed conversations under the titles of the sessions
/// that resumed them, which changes titles and order.
fn unscored(reply: &serde_json::Value) -> serde_json::Value {
    let mut reply = as_read(reply);
    if let Some(results) = reply["result"]["results"].as_array_mut() {
        for result in results.iter_mut() {
            if let Some(result) = result.as_object_mut() {
                result.remove("score");
                result.remove("title");
            }
        }
        results.sort_by_key(ToString::to_string);
    }
    reply
}

/// A conversation's title, as the one its CLI gave it. TypeScript showed the
/// title of the session that resumed it, matched by the session's resume
/// ID, which sessions gain in M4.
fn native_titles(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            if let Some(native) = object.get("nativeTitle").cloned() {
                object.insert("title".to_owned(), native);
            }
            object.values_mut().for_each(native_titles);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(native_titles),
        _ => {}
    }
}

/// A usage summary without the dates of the day it was read: its range
/// and the days in it read `<since>` and `<day>`.
fn undated(value: &mut serde_json::Value) {
    let result = &mut value["result"];
    let Some(days) = result["dayKeys"].as_array().cloned() else {
        return;
    };
    result["since"] = json!("<since>");
    result["dayKeys"] = json!(vec!["<day>"; days.len()]);
    for row in result["daily"].as_array_mut().into_iter().flatten() {
        if days.contains(&row["day"]) {
            row["day"] = json!("<day>");
        }
    }
}

/// App search's own rows. Its history rows carry conversation titles that
/// TypeScript copied from the sessions that resumed them, which needs
/// sessions' resume IDs (M4), so until then only app rows compare.
fn app_rows(reply: &serde_json::Value) -> serde_json::Value {
    let mut reply = as_read(reply);
    let result = &mut reply["result"];
    if let Some(results) = result["results"].as_array_mut() {
        results.retain(|row| {
            !row["kind"]
                .as_str()
                .unwrap_or("")
                .starts_with("conversation")
        });
    }
    if let Some(groups) = result["groups"].as_object_mut() {
        groups.retain(|kind, _| !kind.starts_with("conversation"));
    }
    reply
}

/// App search's history rows as a set, without titles or scores, so which
/// conversations and messages it merges, and from which projects, still
/// compares until M4.
fn history_rows(reply: &serde_json::Value) -> Vec<String> {
    let reply = as_read(reply);
    let mut rows: Vec<String> = reply["result"]["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| {
            row["kind"]
                .as_str()
                .unwrap_or("")
                .starts_with("conversation")
        })
        .map(|row| {
            let mut row = row.clone();
            if let Some(row) = row.as_object_mut() {
                row.remove("title");
                row.remove("score");
            }
            row.to_string()
        })
        .collect();
    rows.sort();
    rows
}

/// Catalogue entries by name: the order isn't part of the contract.
fn by_name(list: &serde_json::Value) -> std::collections::BTreeMap<String, serde_json::Value> {
    list.as_array()
        .expect("tool list")
        .iter()
        .map(|tool| {
            (
                tool["name"].as_str().expect("name").to_owned(),
                tool.clone(),
            )
        })
        .collect()
}

/// Model prices are the process's, so the test that sets them and the
/// goldens, captured unpriced, take turns.
static PRICES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Synthetic usage at 2026-12-03T12:00:00Z: a Codex week and 5-hour window
/// from transcripts, with last week's readings; live Claude windows; priced,
/// unpriced and free models; a subagent and free reviews under their thread;
/// and OpenCode GPT usage, which Codex's quota counts.
const USAGE_HISTORY: &str = r#"insert into conversations (id, provider, provider_conversation_id, project_id, title, metadata, status, started_at, updated_at, created_at, imported_at) values ('c_codex_a', 'codex', 'thread-a', 'project_u', 'Refactor parser', '{}', 'imported', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z'), ('c_codex_review', 'codex', 'thread-r', null, 'Review', '{"parentThreadId":"thread-a"}', 'imported', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z'), ('c_codex_sub', 'codex', 'thread-s', null, 'Subagent', '{"parentThreadId":"thread-a"}', 'imported', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z'), ('c_codex_b', 'codex', 'thread-b', null, 'Scratch', '{}', 'imported', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z'), ('c_open', 'opencode', 'ses-o', null, 'OpenCode work', '{}', 'imported', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z'), ('c_claude', 'claude', 'claude-1', 'project_u', 'Claude task', '{}', 'imported', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z', '2026-11-23T12:00:00.000Z', '2026-12-03T11:54:00.000Z');
insert into conversation_usage (conversation_id, provider, model, occurred_at, input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens, output_tokens, reasoning_tokens, subagent) values ('c_codex_a', 'codex', 'gpt-6-sol', '2026-11-29T23:00:00.000Z', 1000, 5000, 0, 0, 200, 0, 0), ('c_codex_a', 'codex', 'gpt-6-sol', '2026-12-01T05:00:00.000Z', 2000, 1000, 0, 0, 300, 50, 0), ('c_codex_a', 'codex', 'gpt-6-sol', '2026-12-02T11:00:00.000Z', 1500, 0, 0, 0, 100, 0, 0), ('c_codex_a', 'codex', 'gpt-6-sol', '2026-12-03T11:00:00.000Z', 800, 200, 0, 0, 50, 0, 0), ('c_codex_a', 'codex', 'gpt-6-sol', '2026-12-03T11:45:00.000Z', 500, 0, 0, 0, 40, 0, 0), ('c_codex_review', 'codex', 'codex-auto-review', '2026-12-02T10:00:00.000Z', 300, 0, 0, 0, 20, 0, 0), ('c_codex_review', 'codex', 'codex-auto-review', '2026-12-03T11:30:00.000Z', 100, 0, 0, 0, 10, 0, 0), ('c_codex_sub', 'codex', 'gpt-6-sol', '2026-12-01T10:00:00.000Z', 400, 0, 0, 0, 60, 0, 0), ('c_codex_b', 'codex', 'gpt-unknown-x', '2026-12-01T20:00:00.000Z', 1000, 0, 0, 0, 100, 0, 0), ('c_open', 'opencode', 'gpt-6-sol', '2026-12-02T16:00:00.000Z', 600, 100, 0, 0, 80, 0, 0), ('c_open', 'opencode', 'claude-opus-5-5', '2026-12-02T16:00:00.000Z', 500, 0, 0, 0, 50, 0, 0), ('c_codex_a', 'codex', 'gpt-6-sol', '2026-11-24T00:00:00.000Z', 3000, 0, 0, 0, 300, 0, 0), ('c_codex_a', 'codex', 'gpt-6-sol', '2026-11-25T07:00:00.000Z', 2000, 0, 0, 0, 200, 0, 0), ('c_claude', 'claude', 'claude-opus-5-5', '2026-12-03T08:30:00.000Z', 100, 2000, 300, 100, 120, 30, 0), ('c_claude', 'claude', 'claude-opus-5-5', '2026-12-03T10:00:00.000Z', 50, 500, 0, 0, 60, 0, 0), ('c_claude', 'claude', 'claude-haiku-4-5', '2026-12-03T10:30:00.000Z', 30, 0, 0, 0, 10, 0, 1);
insert into provider_rate_limits (provider, limit_key, label, used_percent, window_minutes, resets_at, observed_at) values ('codex', 'secondary', 'Weekly limit', 31, 10080, '2026-12-06T12:00:00.000Z', '2026-12-03T11:48:00.000Z'), ('codex', 'primary', '5h limit', 8, 300, '2026-12-03T14:00:00.000Z', '2026-12-03T11:48:00.000Z');
insert into provider_rate_limit_readings (provider, label, used_percent, observed_at) values ('codex', 'Weekly limit', 2, '2026-11-23T12:00:00.000Z'), ('codex', 'Weekly limit', 20, '2026-11-24T12:00:00.000Z'), ('codex', 'Weekly limit', 35, '2026-11-25T12:00:00.000Z'), ('codex', 'Weekly limit', 3, '2026-11-29T18:00:00.000Z'), ('codex', 'Weekly limit', 6, '2026-11-30T04:00:00.000Z'), ('codex', 'Weekly limit', 12, '2026-12-01T08:00:00.000Z'), ('codex', 'Weekly limit', 20, '2026-12-02T12:00:00.000Z'), ('codex', 'Weekly limit', 27, '2026-12-03T11:06:00.000Z'), ('codex', 'Weekly limit', 31, '2026-12-03T11:48:00.000Z'), ('codex', '5h limit', 2, '2026-12-03T10:00:00.000Z'), ('codex', '5h limit', 5, '2026-12-03T11:00:00.000Z'), ('codex', '5h limit', 8, '2026-12-03T11:48:00.000Z');"#;
const USAGE_APP: &str = r#"insert into harness_rate_limits (harness, label, used_percent, resets_at, observed_at) values ('claude', '5h limit', 45, '2026-12-03T13:00:00.000Z', '2026-12-03T11:55:00.000Z'), ('claude', 'Weekly limit', 18, '2026-12-08T12:00:00.000Z', '2026-12-03T11:55:00.000Z');
insert into harness_rate_limit_readings (harness, label, used_percent, observed_at) values ('claude', '5h limit', 10, '2026-12-03T08:00:00.000Z'), ('claude', '5h limit', 22, '2026-12-03T09:00:00.000Z'), ('claude', '5h limit', 35, '2026-12-03T10:12:00.000Z'), ('claude', '5h limit', 45, '2026-12-03T11:55:00.000Z'), ('claude', 'Weekly limit', 15, '2026-12-03T09:00:00.000Z'), ('claude', 'Weekly limit', 18, '2026-12-03T11:55:00.000Z');"#;

/// The TypeScript `UsageService.summary(7, now)` on the same rows and prices
/// gave these figures.
#[tokio::test]
async fn usage_and_quota_attribution_match_the_typescript_server() {
    let _prices = PRICES.lock().await;
    let server = server(None).await;
    let home = tempfile::tempdir().expect("history home");
    let data_dir = server._data.path().to_path_buf();
    let history = server
        .app
        .resolve::<patterm_server::history::HistoryService>()
        .await;
    server
        .app
        .scope(async || {
            history
                .start(
                    &data_dir,
                    &patterm_server::history::HistoryHome::Isolated(home.path().to_path_buf()),
                    false,
                )
                .await
        })
        .await
        .expect("history");
    {
        use laravel::db::sqlx::{self, Connection as _};
        let mut connection = sqlx::SqliteConnection::connect(&format!(
            "sqlite://{}",
            data_dir.join("history.db").display()
        ))
        .await
        .expect("history.db");
        sqlx::raw_sql(sqlx::AssertSqlSafe(USAGE_HISTORY))
            .execute(&mut connection)
            .await
            .expect("history rows");
    }
    let summaries = server
        .app
        .scope(async || {
            run_sql("insert into projects (id, name, path, created_at, updated_at, kind) values ('project_u', 'Usage project', '/tmp/usage-project', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace')").await?;
            run_sql(USAGE_APP).await?;
            let price = |input, output, cache_read, cache_write, cache_write_1h| patterm_server::usage::prices::ModelPrice { input, output, cache_read, cache_write, cache_write_1h };
            patterm_server::usage::prices::apply(&patterm_server::usage::prices::ModelPriceCatalog {
                refreshed_at: Some("parity".into()),
                prices: [
                    ("claude-opus-5-5".to_owned(), price(4.0, 20.0, 0.2, 5.0, 8.0)),
                    ("claude-haiku-4-5".to_owned(), price(1.0, 5.0, 0.1, 1.25, 2.0)),
                    ("gpt-6-sol".to_owned(), price(2.0, 10.0, 0.2, 2.0, 2.0)),
                ]
                .into(),
                ..Default::default()
            });
            let usage = laravel::resolve::<patterm_server::usage::Usage>().await?;
            let now = 1_796_299_200_000;
            let plain = serde_json::to_value(usage.summary(7, now, false).await?)?;
            let detail = serde_json::to_value(usage.summary(7, now, true).await?)?;
            patterm_server::usage::prices::apply(&Default::default());
            Ok::<_, laravel::Error>((plain, detail))
        })
        .await;
    patterm_server::usage::prices::apply(&Default::default());
    let (plain, detail) = summaries.expect("summaries");
    let close = |value: &serde_json::Value, expected: f64| {
        value
            .as_f64()
            .is_some_and(|value| (value - expected).abs() < 1e-9)
    };
    let totals = &plain["totals"];
    assert_eq!(
        [
            &totals["inputTokens"],
            &totals["cacheReadTokens"],
            &totals["outputTokens"],
            &totals["responses"],
            &totals["unpricedTokens"]
        ],
        [
            &json!(8880),
            &json!(8800),
            &json!(1200),
            &json!(14),
            &json!(1100)
        ]
    );
    assert!(
        close(&totals["costUsd"], 0.03274),
        "API cost {}",
        totals["costUsd"]
    );
    let limit = |harness: &str, label: &str| {
        plain["limits"]
            .as_array()
            .and_then(|limits| {
                limits.iter().find(|limit| {
                    limit["harness"] == json!(harness) && limit["label"] == json!(label)
                })
            })
            .cloned()
            .unwrap_or_else(|| panic!("{harness} {label}"))
    };
    // (used, unseen, attributed, value, priced points, [(thread, points, cost, responses, free, last hour)])
    type Expected<'a> = (
        f64,
        f64,
        f64,
        f64,
        f64,
        &'a [(&'a str, f64, f64, i64, i64, f64)],
    );
    let expected: [(&str, &str, Expected); 4] = [
        (
            "claude",
            "5h limit",
            (
                45.0,
                20.0,
                45.0,
                0.00658,
                25.0,
                &[("c_claude", 25.0, 0.00658, 3, 0, 0.0)],
            ),
        ),
        (
            "claude",
            "Weekly limit",
            (
                18.0,
                0.0,
                18.0,
                0.00658,
                18.0,
                &[("c_claude", 18.0, 0.00658, 3, 0, 0.0)],
            ),
        ),
        (
            "codex",
            "5h limit",
            (
                8.0,
                2.0,
                8.0,
                0.00354,
                6.0,
                &[("c_codex_a", 6.0, 0.00354, 2, 1, 6.0)],
            ),
        ),
        (
            "codex",
            "Weekly limit",
            (
                31.0,
                3.0,
                31.0,
                0.02316,
                26.0,
                &[
                    (
                        "c_codex_a",
                        22.600_961_538_461_537,
                        0.02114,
                        6,
                        2,
                        7.600_961_538_461_538,
                    ),
                    ("c_open", 3.399_038_461_538_461, 0.00202, 1, 0, 0.0),
                    ("c_codex_b", 2.0, 0.0, 1, 0, 0.0),
                ],
            ),
        ),
    ];
    for (harness, label, (used, unseen, attributed, value, points, threads)) in expected {
        let limit = limit(harness, label);
        let attribution = &limit["history"]["attribution"];
        assert!(close(&limit["usedPercent"], used), "{harness} {label} used");
        assert!(
            close(&attribution["unseenPercent"], unseen),
            "{harness} {label} unseen: {}",
            attribution["unseenPercent"]
        );
        assert!(
            close(&attribution["attributedPercent"], attributed),
            "{harness} {label} attributed"
        );
        assert!(
            close(&attribution["valueUsd"], value),
            "{harness} {label} value: {}",
            attribution["valueUsd"]
        );
        assert!(
            close(&attribution["valuePoints"], points),
            "{harness} {label} priced points"
        );
        let found = attribution["threads"].as_array().expect("threads");
        assert_eq!(found.len(), threads.len(), "{harness} {label} threads");
        for (thread, (id, percent, cost, responses, free, last_hour)) in found.iter().zip(threads) {
            assert_eq!(
                thread["conversationId"],
                json!(id),
                "{harness} {label} ranking"
            );
            assert!(
                close(&thread["percent"], *percent),
                "{harness} {label} {id} points: {}",
                thread["percent"]
            );
            assert!(
                close(&thread["costUsd"], *cost),
                "{harness} {label} {id} cost"
            );
            assert_eq!(
                [&thread["responses"], &thread["freeResponses"]],
                [&json!(responses), &json!(free)],
                "{harness} {label} {id} responses"
            );
            assert!(
                close(&thread["lastHourPercent"], *last_hour),
                "{harness} {label} {id} last hour"
            );
        }
    }
    // The pace over the last seventh of each window, as JavaScript counts it.
    for (harness, label, projected) in [
        ("claude", "5h limit", Some(58.999_999_999_430_34)),
        ("claude", "Weekly limit", None),
        ("codex", "5h limit", Some(16.399_999_999_658_203)),
        ("codex", "Weekly limit", Some(64.0)),
    ] {
        let found = &limit(harness, label)["projectedPercent"];
        match projected {
            Some(projected) => assert!(close(found, projected), "{harness} {label} pace: {found}"),
            None => assert!(found.is_null(), "{harness} {label} has no pace"),
        }
    }
    // Agents get the window's points without the page's chart series: each
    // thread's cumulative share and last week's readings.
    let codex_week = limit("codex", "Weekly limit");
    assert_eq!(
        codex_week["history"]["points"].as_array().map(Vec::len),
        Some(7)
    );
    assert!(
        codex_week["history"]["attribution"]
            .get("cumulative")
            .is_none()
    );
    assert!(codex_week["history"]["previous"].is_null());
    let page_week = detail["limits"]
        .as_array()
        .and_then(|limits| {
            limits.iter().find(|limit| {
                limit["harness"] == json!("codex") && limit["label"] == json!("Weekly limit")
            })
        })
        .expect("page week");
    assert_eq!(page_week["history"]["lengthMinutes"], json!(10080));
    assert_eq!(
        page_week["history"]["points"].as_array().map(Vec::len),
        Some(7)
    );
    assert_eq!(
        page_week["history"]["previous"]["points"]
            .as_array()
            .map(Vec::len),
        Some(4)
    );
    assert!(page_week["history"]["attribution"]["cumulative"].is_array());
    assert!(
        close(&page_week["history"]["previousPeak"], 35.0),
        "previous peak {}",
        page_week["history"]["previousPeak"]
    );
}

#[tokio::test]
async fn mcp_tools_answer_as_the_typescript_server_did() {
    let server = server_with(48018, None, None).await;
    let _prices = PRICES.lock().await;
    // Shaped like the capture script's, since header snippets that include
    // the path are cut after a number of tokens.
    let fixture = tempfile::Builder::new()
        .prefix("patterm-mcp-goldens-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    let socket = server._data.path().join("mcp.sock");
    let tools = server.app.resolve::<patterm_server::mcp::Tools>().await;
    // The capture script's synthetic vault key, bytes 1 to 32: the secret
    // cases insert values the TypeScript vault sealed with it.
    std::fs::write(
        server._data.path().join("secrets.key"),
        r#"{"version":1,"wrapped":false,"key":"AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA="}"#,
    )
    .expect("secrets.key");
    let mcp = server
        .app
        .scope(async || {
            run_sql(&mcp_fixture(&root)).await?;
            Ok::<_, laravel::Error>(patterm_server::mcp::McpSocket::start(
                &socket,
                patterm_server::mcp::Tools::clone(&tools),
            ))
        })
        .await
        .expect("fixture")
        .expect("MCP socket");
    let home = std::path::Path::new(&root).join("home");
    copy_home(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/goldens/mcp/home"),
        &home,
        &root,
    );
    let history = server
        .app
        .resolve::<patterm_server::history::HistoryService>()
        .await;
    let data_dir = server._data.path().to_path_buf();
    let running = server
        .app
        .scope(async || {
            history
                .start(
                    &data_dir,
                    &patterm_server::history::HistoryHome::Isolated(home.clone()),
                    false,
                )
                .await
        })
        .await
        .expect("history");
    server
        .app
        .scope(async || {
            running
                .queue
                .run_now(patterm_server::history::Action::Import(Default::default()))
                .await
                .map_err(laravel::Error::msg)
        })
        .await
        .expect("import");
    let ids = imported_ids(&data_dir.join("history.db")).await;
    let mut conversations: Vec<&str> = ids
        .iter()
        .filter(|(_, name)| name.starts_with("<conversation:"))
        .map(|(_, name)| name.as_str())
        .collect();
    conversations.sort_unstable();
    assert_eq!(
        conversations,
        [
            "<conversation:019a0000-0000-7000-8000-000000000003>",
            "<conversation:aaaaaaaa-0000-4000-8000-000000000001>",
            "<conversation:bbbbbbbb-0000-4000-8000-000000000002>",
        ],
        "every fixture transcript imports"
    );
    // Only the TypeScript desktop app offered html_preview, so the server's
    // goldens lack it (PLAN: server-side html_preview); it is checked below.
    let registered: Vec<String> = tools
        .offered()
        .filter(|name| *name != "html_preview")
        .map(str::to_owned)
        .collect();

    let cases: Vec<serde_json::Value> = serde_json::from_str(MCP_GOLDENS).expect("goldens");
    for case in cases {
        let name = case["name"].as_str().expect("case name");
        for (file, content) in case["files"].as_object().into_iter().flatten() {
            use base64::Engine as _;
            let file = std::path::Path::new(&root).join(file);
            std::fs::create_dir_all(file.parent().expect("parent")).expect("fixture directory");
            let content = base64::engine::general_purpose::STANDARD
                .decode(content.as_str().expect("base64"))
                .expect("base64");
            std::fs::write(file, content).expect("fixture file");
        }
        if let Some(setup) = case["setup"].as_str() {
            server
                .app
                .scope(async || {
                    run_sql(setup).await?;
                    // A setting changed behind the server's back, as at
                    // start-up, which reads the figures switch.
                    patterm_server::figures::enabled().await.map(drop)?;
                    tools.refresh_availability().await
                })
                .await
                .expect("setup");
        }
        let request = ids
            .iter()
            .fold(case["request"].to_string(), |text, (id, name)| {
                text.replace(name, id)
            });
        let request: serde_json::Value = serde_json::from_str(&request).expect("request");
        let reply = mcp_request(&socket, &request).await;
        let reply: serde_json::Value = serde_json::from_str(
            &name_ids(
                &reply.to_string(),
                &ids,
                matches!(
                    case["request"]["tool"].as_str(),
                    Some("history_list" | "history_get" | "search_conversation_history")
                ),
            )
            .replace(&root, "<root>"),
        )
        .expect("reply");
        if name == "catalog for a code-mode harness" {
            let preview = reply["result"]
                .as_array()
                .and_then(|tools| {
                    tools
                        .iter()
                        .find(|tool| tool["name"] == json!("html_preview"))
                })
                .expect("html_preview is offered");
            assert_eq!(preview["inputSchema"]["required"], json!(["html"]));
            assert_eq!(preview["annotations"]["readOnlyHint"], json!(false));
        }
        let mut golden = planned_changes(registered_only(name, &case["reply"], &registered));
        let mut reply = registered_only(name, &reply, &registered);
        if matches!(
            case["request"]["tool"].as_str(),
            Some("history_list" | "history_get" | "search_conversation_history")
        ) {
            native_titles(&mut golden);
            native_titles(&mut reply);
        }
        if case["request"]["tool"] == json!("usage_summary") {
            undated(&mut golden);
            undated(&mut reply);
        }
        if let Some(error) = golden["error"]
            .as_str()
            .filter(|error| error.starts_with("[\n"))
        {
            // zod's issue list; this server names the field instead.
            let issues: serde_json::Value = serde_json::from_str(error).expect("zod issues");
            let field = issues[0]["path"][0].as_str().expect("field");
            let tool = case["request"]["tool"].as_str().expect("tool");
            let message = reply["error"].as_str().unwrap_or_default();
            // An item in a list is named by its index, as `include[0]`.
            let named = format!("invalid arguments for {tool}: {field}");
            assert!(
                message
                    .strip_prefix(&named)
                    .is_some_and(|rest| rest.starts_with([' ', '['])),
                "{name}: {reply}"
            );
        } else if name.starts_with("catalog") {
            assert_eq!(
                by_name(&as_read(&reply["result"])),
                by_name(&as_read(&golden["result"])),
                "{name}"
            );
        } else if case["request"]["tool"] == json!("search") {
            assert_eq!(app_rows(&reply), app_rows(&golden), "{name}");
            assert_eq!(history_rows(&reply), history_rows(&golden), "{name}");
        } else if case["request"]["tool"] == json!("search_conversation_history") {
            assert_eq!(unscored(&reply), unscored(&golden), "{name}");
        } else {
            assert_eq!(as_read(&reply), as_read(&golden), "{name}");
        }
        if name == "html_render with local images and videos" {
            figures_read_back(&server.app, &golden["result"]).await;
        }
    }

    // Focus tools are advertised as in TypeScript, but only the owning bot
    // or assistant can read or change Focus.
    for (tool, args) in [
        ("assistant_focus", json!({})),
        ("assistant_focus_set", json!({"enabled": true})),
    ] {
        let reply = mcp_request(
            &socket,
            &json!({"tool": tool, "identity": "identity-orch", "args": args}),
        )
        .await;
        assert!(
            reply["error"]
                .as_str()
                .is_some_and(|error| error.contains("only the assistant and bots")),
            "{tool}: {reply}"
        );
    }

    // OpenCode's shared bridge lists what a local OpenCode agent may call:
    // not role-gated tools, nor `execute`, since OpenCode has its own code
    // mode. A token that isn't the saved one lists nothing.
    let token = "6f1c2b9e-3d4a-4c5b-8e7f-0a1b2c3d4e5f";
    let token_file = server._data.path().join("opencode-bridge-token");
    std::fs::write(&token_file, token).expect("bridge token");
    std::fs::set_permissions(
        &token_file,
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .expect("owner-only token");
    let bridged = mcp_request(
        &socket,
        &json!({ "op": "catalog", "opencodeBridge": token }),
    )
    .await;
    let names: Vec<&str> = bridged["result"]
        .as_array()
        .expect("bridge catalogue")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for local in [
        "spawn_agent",
        "send_message",
        "get_conversation_output",
        "whoami",
        "assistant_memory_read",
    ] {
        assert!(
            names.contains(&local),
            "bridge catalogue lacks {local}: {names:?}"
        );
    }
    for gated in ["agent_request_reply", "execute"] {
        assert!(!names.contains(&gated), "bridge catalogue lists {gated}");
    }
    let forged = mcp_request(
        &socket,
        &json!({ "op": "catalog", "opencodeBridge": "6f1c2b9e-0000-4c5b-8e7f-0a1b2c3d4e5f" }),
    )
    .await;
    assert_eq!(forged["error"], json!("Invalid OpenCode bridge identity"));
    let call = mcp_request(
        &socket,
        &json!({ "tool": "whoami", "args": {}, "opencodeBridge": token, "opencodeSessionId": "ses_unknown" }),
    )
    .await;
    assert_eq!(
        call["error"],
        json!("OpenCode session is not attached to one active Patterm agent")
    );
    mcp.stop();
    running.stop().await;
}

/// `discord_reply` is listed only for a bot with Discord on: an assistant's
/// own bot, a bot's own id, or, without an identity, when any bot has it on.
/// The runtime handler still decides whether a reply may be sent.
#[tokio::test]
async fn mcp_catalogue_lists_discord_reply_only_for_enabled_bots() {
    use patterm_server::mcp::{Caller, Tools};

    let server = server_with(48020, None, None).await;
    let tools = server.app.resolve::<Tools>().await;
    let caller = |role: &str, bot_id: Option<&str>| Caller {
        session_id: "session".to_owned(),
        project_id: "project".to_owned(),
        process_id: None,
        session_role: role.to_owned(),
        bot_id: bot_id.map(str::to_owned),
        harness: Some("codex".to_owned()),
        cwd: None,
        worktree_id: None,
        title: None,
        parent_process_id: None,
        project_path: None,
    };
    let listed = |caller: Option<&Caller>| -> Vec<&'static str> {
        tools.listed(caller).map(|tool| tool.name).collect()
    };
    let helper = caller("bot", Some("helper"));
    let assistant = caller("assistant", Some("helper"));
    let assistant_default = caller("assistant", None);
    let orchestrator = caller("orchestrator", None);

    // No bot has Discord on.
    assert!(!listed(None).contains(&"discord_reply"));
    assert!(!listed(Some(&Caller::opencode_bridge())).contains(&"discord_reply"));
    assert!(!listed(Some(&helper)).contains(&"discord_reply"));

    let avatars = r#"{"kind":"mark","look":{"color":"graphite","shape":"circle","finish":"soft","marking":"none","eyes":"sparkle","mouth":"smile","cheeks":false,"hat":"none","accent":"violet","idle":"blink"}}"#;
    let enable = |enabled: bool| {
        format!(
            "insert into settings (key, value, updated_at) values ('bots.v1', '{{\"bots\":[{{\"id\":\"helper\",\"name\":\"Helper\",\"avatar\":{avatars},\"purview\":{{\"kind\":\"all\"}},\"discord\":{{\"enabled\":{enabled}}}}}]}}', '2026-12-01T00:00:00.000Z') on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at"
        )
    };
    server
        .app
        .scope(async || {
            run_sql(&enable(true)).await?;
            tools.refresh_availability().await
        })
        .await
        .expect("enable Discord");

    assert!(listed(None).contains(&"discord_reply"));
    assert!(listed(Some(&Caller::opencode_bridge())).contains(&"discord_reply"));
    assert!(listed(Some(&helper)).contains(&"discord_reply"));
    assert!(listed(Some(&assistant)).contains(&"discord_reply"));
    let other = caller("bot", Some("other"));
    assert!(!listed(Some(&other)).contains(&"discord_reply"));
    assert!(!listed(Some(&assistant_default)).contains(&"discord_reply"));
    assert!(!listed(Some(&orchestrator)).contains(&"discord_reply"));

    server
        .app
        .scope(async || {
            run_sql(&enable(false)).await?;
            tools.refresh_availability().await
        })
        .await
        .expect("disable Discord");

    assert!(!listed(None).contains(&"discord_reply"));
    assert!(!listed(Some(&helper)).contains(&"discord_reply"));
}

/// An ended agent reads its linked imported history through the real MCP
/// tool, staying inside the process's project and session identity.
#[tokio::test]
async fn ended_agent_output_reads_scoped_history() {
    let server = server(None).await;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-output-history-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    for project in ["alpha", "beta"] {
        std::fs::create_dir_all(std::path::Path::new(&root).join(project))
            .expect("project directory");
    }
    server
        .app
        .scope(async || run_sql(&mcp_fixture(&root)).await)
        .await
        .expect("fixture");
    // The session exists before the import with its exact native identity, so
    // the alpha transcript links canonically rather than by cwd.
    server
        .app
        .scope(async || {
            run_sql(
                "update sessions set resume_id = 'aaaaaaaa-0000-4000-8000-000000000001'
                 where id = 'session_child'",
            )
            .await
        })
        .await
        .expect("session resume id");
    let home = std::path::Path::new(&root).join("home");
    copy_home(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/goldens/mcp/home"),
        &home,
        &root,
    );
    let data_dir = server._data.path().to_path_buf();
    let history = server
        .app
        .resolve::<patterm_server::history::HistoryService>()
        .await;
    let running = server
        .app
        .scope(async || {
            history
                .start(
                    &data_dir,
                    &patterm_server::history::HistoryHome::Isolated(home.clone()),
                    false,
                )
                .await
        })
        .await
        .expect("history");
    running
        .queue
        .run_now(patterm_server::history::Action::Import(Default::default()))
        .await
        .expect("import");
    server
        .app
        .scope(async || {
            run_sql(
                "update processes set status = 'exited', exited_at = '2026-12-01T05:00:00.000Z',
                   updated_at = '2026-12-01T05:00:00.000Z' where id = 'process_11';
                 update sessions set exited_at = '2026-12-01T05:00:00.000Z' where id = 'session_child'",
            )
            .await
        })
        .await
        .expect("exit child");

    let tools = (*server.app.resolve::<patterm_server::mcp::Tools>().await).clone();
    let caller = server
        .app
        .scope(async || patterm_server::mcp::Caller::resolve("identity-orch").await)
        .await
        .expect("caller");
    let caller = Arc::new(caller);

    let first = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2 }),
    )
    .await;
    let first_result = &first;
    assert!(first_result["conversation_id"].as_str().is_some());
    assert_eq!(first_result["sources"], json!(["history"]));
    assert_eq!(first_result["stale"], json!(false));
    let first_messages = first_result["messages"].as_array().expect("messages");
    assert_eq!(first_messages.len(), 2);
    assert_eq!(first_result["has_more"], json!(true));
    let cursor = first_result["next_before"]
        .as_str()
        .expect("next_before")
        .to_owned();
    assert_eq!(
        first_messages[0]["text"],
        json!("Also log each retry with the invoice number")
    );
    assert_eq!(
        first_messages[1]["text"],
        json!("Done: every retry now logs the invoice number and the attempt.")
    );

    let second = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2, "before": cursor }),
    )
    .await;
    let second_result = &second;
    let second_messages = second_result["messages"].as_array().expect("messages");
    assert_eq!(second_messages.len(), 2);
    assert_eq!(second_result["has_more"], json!(false));
    assert_eq!(
        second_messages[0]["text"],
        json!("Refactor the billing service so invoice retries back off")
    );
    assert_eq!(
        second_messages[1]["text"],
        json!(
            "I'll move the retry loop into the billing queue and add exponential backoff for failed invoices."
        )
    );

    let small = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 10, "max_bytes": 40 }),
    )
    .await;
    let small_messages = small["messages"].as_array().expect("messages");
    assert_eq!(small_messages.len(), 1);
    assert_eq!(small_messages[0]["truncated"], json!(true));
    let bytes: usize = small_messages
        .iter()
        .map(|message| {
            message["text"].as_str().unwrap_or_default().len()
                + message["title"].as_str().unwrap_or_default().len()
        })
        .sum();
    assert!(bytes <= 40, "{bytes} bytes in a 40-byte page");

    // A hibernated agent has no usable host window. Its imported archive is
    // read through the same scoped output path, without waking it.
    server
        .app
        .scope(async || {
            run_sql(
                "update processes set status = 'running', exited_at = null,
                   updated_at = '2026-12-01T05:00:00.000Z' where id = 'process_11';
                 update sessions set exited_at = null,
                   runtime_state = json_set(coalesce(runtime_state, '{}'),
                     '$.hibernatedAt', '2026-12-02T00:00:00.000Z')
                 where id = 'session_child'",
            )
            .await
        })
        .await
        .expect("hibernated child");
    let hibernated = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2 }),
    )
    .await;
    assert_eq!(hibernated["sources"], json!(["archive"]));
    assert_eq!(hibernated["conversation_id"], json!(null));
    let hibernated_messages = hibernated["messages"].as_array().expect("messages");
    assert_eq!(hibernated_messages.len(), 2);
    assert_eq!(
        hibernated_messages[0]["text"],
        json!("Also log each retry with the invoice number")
    );
    assert_eq!(
        hibernated_messages[1]["text"],
        json!("Done: every retry now logs the invoice number and the attempt.")
    );
    let hibernated_cursor = hibernated["next_before"]
        .as_str()
        .expect("next_before")
        .to_owned();
    let older = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2, "before": hibernated_cursor }),
    )
    .await;
    let older_messages = older["messages"].as_array().expect("messages");
    assert_eq!(older_messages.len(), 2, "{older}");
    assert_eq!(
        older_messages[0]["text"],
        json!("Refactor the billing service so invoice retries back off")
    );
    assert_eq!(older["sources"], json!(["archive"]));

    // A native cursor from before hibernation cannot resume the archive.
    let native_cursor =
        BASE64URL.encode(r#"{"k":"live","b":"native-cursor","id":null}"#.as_bytes());
    let expired = call_conversation_output_result(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2, "before": native_cursor }),
    )
    .await
    .expect_err("a native cursor expired when the agent hibernated");
    assert!(
        expired.contains("cursor expired; read again without before"),
        "{expired}"
    );
    server
        .app
        .scope(async || {
            run_sql(
                "update processes set status = 'exited', exited_at = '2026-12-01T05:00:00.000Z',
                   updated_at = '2026-12-01T05:00:00.000Z' where id = 'process_11';
                 update sessions set exited_at = '2026-12-01T05:00:00.000Z',
                   runtime_state = json_remove(runtime_state, '$.hibernatedAt')
                 where id = 'session_child'",
            )
            .await
        })
        .await
        .expect("restore ended child");

    // A matching cwd is not a session identity, so this ended agent has no
    // history even though its cwd is the alpha project's.
    server
        .app
        .scope(async || {
            run_sql(&format!(
                "insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, exited_at, created_at, updated_at)
                   values ('process_14', 'project_alpha', null, 'agent', 'No history', 'exited', '{root}/alpha',
                     '2026-12-01T05:00:00.000Z', '2026-12-01T01:00:00.000Z', '2026-12-01T05:00:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, session_role, started_at, cwd, exited_at, display_name)
                   values ('session_14', 'project_alpha', 'process_14', 'claude', 'orchestrator',
                     '2026-12-01T01:00:00.000Z', '{root}/alpha', '2026-12-01T05:00:00.000Z', 'No history')"
            ))
            .await
        })
        .await
        .expect("absent history process");
    let absent = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_14", "limit": 5 }),
    )
    .await;
    assert_eq!(absent["conversation_id"], json!(null));
    assert_eq!(absent["messages"], json!([]));
    assert_eq!(absent["sources"], json!([]));
    assert_eq!(absent["stale"], json!(true));

    // A conversation with the same provider and native ID in another project
    // is not a candidate for a process in this project.
    let beta = running
        .history
        .reader()
        .list(
            &patterm_history::ListQuery {
                project_id: Some("project_beta".to_owned()),
                provider: Some(patterm_history::Provider::Claude),
                ..patterm_history::ListQuery::default()
            },
            &[],
        )
        .await
        .expect("beta conversations")
        .conversations
        .into_iter()
        .next()
        .expect("beta conversation");
    let beta_native = beta.provider_conversation_id.expect("beta native id");
    server
        .app
        .scope(async || {
            run_sql(&format!(
                "insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, exited_at, created_at, updated_at)
                   values ('process_15', 'project_alpha', null, 'agent', 'Wrong project', 'exited', '{root}/alpha',
                     '2026-12-01T05:00:00.000Z', '2026-12-01T01:00:00.000Z', '2026-12-01T05:00:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, session_role, resume_id, started_at, cwd, exited_at, display_name)
                   values ('session_15', 'project_alpha', 'process_15', 'claude', 'orchestrator', '{beta_native}',
                     '2026-12-01T01:00:00.000Z', '{root}/alpha', '2026-12-01T05:00:00.000Z', 'Wrong project')"
            ))
            .await
        })
        .await
        .expect("wrong-project process");
    let wrong = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_15", "limit": 5 }),
    )
    .await;
    assert_eq!(wrong["conversation_id"], json!(null));
    assert_eq!(wrong["messages"], json!([]));
    assert_eq!(wrong["sources"], json!([]));
    assert_eq!(wrong["stale"], json!(true));

    // The archive fallback keeps the same owner scope: a hibernated session
    // whose native ID belongs to another project reads no archive.
    server
        .app
        .scope(async || {
            run_sql(
                "update processes set status = 'running', exited_at = null where id = 'process_15';
                 update sessions set exited_at = null,
                   runtime_state = json_set(coalesce(runtime_state, '{}'),
                     '$.hibernatedAt', '2026-12-02T00:00:00.000Z')
                 where id = 'session_15'",
            )
            .await
        })
        .await
        .expect("hibernated wrong-project process");
    let wrong_hibernated = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_15", "limit": 5 }),
    )
    .await;
    assert_eq!(wrong_hibernated["conversation_id"], json!(null));
    assert_eq!(wrong_hibernated["messages"], json!([]));
    assert_eq!(wrong_hibernated["sources"], json!([]));
    server
        .app
        .scope(async || {
            run_sql(
                "update processes set status = 'exited', exited_at = '2026-12-01T05:00:00.000Z'
                   where id = 'process_15';
                 update sessions set exited_at = '2026-12-01T05:00:00.000Z',
                   runtime_state = json_remove(runtime_state, '$.hibernatedAt')
                 where id = 'session_15'",
            )
            .await
        })
        .await
        .expect("restore wrong-project process");

    // A relink between the first page and an older page must fail closed, not
    // read the other project's prose through the pinned conversation ID. Fill
    // the first history batch with 200 tool rows so the page and the
    // latest-answer scan cross into the older batch before the relink.
    let page = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2 }),
    )
    .await;
    let conversation_id = page["conversation_id"]
        .as_str()
        .expect("conversation id")
        .to_owned();
    let tools_fill: Vec<patterm_history::NewMessage> = (4..204)
        .map(|seq| patterm_history::NewMessage {
            id: format!("tool-message-{seq}"),
            seq,
            role: "assistant".to_owned(),
            kind: "tool_call".to_owned(),
            text: "tool output".to_owned(),
            tool_name: Some("Bash".to_owned()),
            tool_input_summary: Some("echo".to_owned()),
            tool_status: Some("completed".to_owned()),
            metadata: "{}".to_owned(),
            created_at: "2099-01-02T10:00:00.000Z".to_owned(),
            ..patterm_history::NewMessage::default()
        })
        .collect();
    running
        .history
        .writer()
        .append_messages(&conversation_id, &tools_fill)
        .await
        .expect("tool rows");
    let page = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 2 }),
    )
    .await;
    assert_eq!(page["latest_answer"]["in_page"], json!(true));
    assert_eq!(page["has_more"], json!(true));
    assert_eq!(
        page["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .map(|message| message["text"].as_str().unwrap_or_default())
            .collect::<Vec<_>>(),
        vec![
            "Also log each retry with the invoice number",
            "Done: every retry now logs the invoice number and the attempt."
        ]
    );
    let cursor = page["next_before"]
        .as_str()
        .expect("next_before")
        .to_owned();
    {
        use laravel::db::sqlx::Connection as _;
        let mut history_db = laravel::db::sqlx::SqliteConnection::connect(&format!(
            "sqlite://{}",
            data_dir.join("history.db").display()
        ))
        .await
        .expect("history.db");
        laravel::db::sqlx::query(
            "update conversations set project_id = 'project_beta' where id = ?",
        )
        .bind(&conversation_id)
        .execute(&mut history_db)
        .await
        .expect("relink conversation");
        history_db.close().await.expect("close history.db");
    }
    let relinked = call_conversation_output_result(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "before": cursor }),
    )
    .await;
    assert!(
        relinked
            .as_ref()
            .err()
            .is_some_and(|error| error.contains("cursor expired")),
        "{relinked:?}"
    );

    // A batch-boundary archive cursor is anchored to its archive row. The
    // same archive continues; another project's transcript expires it.
    {
        use laravel::db::sqlx::Connection as _;
        let mut history_db = laravel::db::sqlx::SqliteConnection::connect(&format!(
            "sqlite://{}",
            data_dir.join("history.db").display()
        ))
        .await
        .expect("history.db");
        laravel::db::sqlx::query(
            "update conversations set project_id = 'project_alpha' where id = ?",
        )
        .bind(&conversation_id)
        .execute(&mut history_db)
        .await
        .expect("restore the alpha conversation");
        history_db.close().await.expect("close history.db");
    }
    server
        .app
        .scope(async || {
            run_sql(&format!(
                "insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, exited_at, created_at, updated_at)
                   values ('process_16', 'project_alpha', null, 'agent', 'Exact native', 'exited', '{root}/alpha',
                     '2026-12-01T05:00:00.000Z', '2026-12-01T01:00:00.000Z', '2026-12-01T05:00:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, session_role, resume_id, started_at, cwd, exited_at, display_name)
                   values ('session_16', 'project_alpha', 'process_16', 'claude', 'orchestrator',
                     'aaaaaaaa-0000-4000-8000-000000000001', '2026-12-01T01:00:00.000Z',
                     '{root}/alpha', '2026-12-01T05:00:00.000Z', 'Exact native')"
            ))
            .await
        })
        .await
        .expect("second exact process");
    server
        .app
        .scope(async || {
            run_sql(
                "update processes set status = 'running', exited_at = null
                   where id in ('process_11', 'process_15', 'process_16');
                 update sessions set exited_at = null,
                   runtime_state = json_set(coalesce(runtime_state, '{}'),
                     '$.hibernatedAt', '2026-12-02T00:00:00.000Z')
                 where id in ('session_child', 'session_15', 'session_16')",
            )
            .await
        })
        .await
        .expect("hibernated boundary processes");
    let boundary_page = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 80, "include": ["tools"] }),
    )
    .await;
    assert_eq!(boundary_page["sources"], json!(["archive"]));
    let boundary = boundary_page["next_before"]
        .as_str()
        .expect("a batch-boundary cursor")
        .to_owned();
    let continued = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_16", "limit": 5, "before": boundary }),
    )
    .await;
    assert_eq!(continued["sources"], json!(["archive"]));
    assert!(
        !continued["messages"]
            .as_array()
            .expect("messages")
            .is_empty()
    );
    let wrong_boundary = call_conversation_output_result(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_15", "limit": 5, "before": boundary }),
    )
    .await
    .expect_err("a cursor for another archive expires");
    assert!(
        wrong_boundary.contains("cursor expired; read again without before"),
        "{wrong_boundary}"
    );
    server
        .app
        .scope(async || {
            run_sql(
                "update processes set status = 'exited', exited_at = '2026-12-01T05:00:00.000Z'
                   where id in ('process_11', 'process_15', 'process_16');
                 update sessions set exited_at = '2026-12-01T05:00:00.000Z',
                   runtime_state = json_remove(runtime_state, '$.hibernatedAt')
                 where id in ('session_child', 'session_15', 'session_16')",
            )
            .await
        })
        .await
        .expect("restore boundary processes");

    running.stop().await;
}

/// A cwd-derived session mapping is not an exact native identity, so output
/// does not read the wrong thread through it.
#[tokio::test]
async fn output_requires_exact_native_not_cwd_session_link() {
    let server = server(None).await;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-output-cwd-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    for project in ["alpha", "beta"] {
        std::fs::create_dir_all(std::path::Path::new(&root).join(project))
            .expect("project directory");
    }
    server
        .app
        .scope(async || run_sql(&mcp_fixture(&root)).await)
        .await
        .expect("fixture");
    // The session exists before the import but names a different native
    // thread, so the alpha transcript is linked to it only by cwd.
    server
        .app
        .scope(async || {
            run_sql(
                "update sessions set resume_id = 'dddddddd-0000-4000-8000-000000000099'
                 where id = 'session_child'",
            )
            .await
        })
        .await
        .expect("wrong native id");
    let home = std::path::Path::new(&root).join("home");
    copy_home(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/goldens/mcp/home"),
        &home,
        &root,
    );
    let data_dir = server._data.path().to_path_buf();
    let history = server
        .app
        .resolve::<patterm_server::history::HistoryService>()
        .await;
    let running = server
        .app
        .scope(async || {
            history
                .start(
                    &data_dir,
                    &patterm_server::history::HistoryHome::Isolated(home.clone()),
                    false,
                )
                .await
        })
        .await
        .expect("history");
    running
        .queue
        .run_now(patterm_server::history::Action::Import(Default::default()))
        .await
        .expect("import");
    let alpha = running
        .history
        .reader()
        .list(
            &patterm_history::ListQuery {
                project_id: Some("project_alpha".to_owned()),
                provider: Some(patterm_history::Provider::Claude),
                limit: 100,
                ..patterm_history::ListQuery::default()
            },
            &[],
        )
        .await
        .expect("alpha conversations")
        .conversations
        .into_iter()
        .find(|conversation| {
            conversation.provider_conversation_id.as_deref()
                == Some("aaaaaaaa-0000-4000-8000-000000000001")
        })
        .expect("the alpha conversation");
    assert_eq!(alpha.session_id.as_deref(), Some("session_child"));
    assert_eq!(alpha.link_confidence, Some(0.9));
    assert_eq!(
        alpha.link_reason.as_deref(),
        Some("matched session cwd"),
        "the persisted mapping is cwd-derived, not native"
    );
    server
        .app
        .scope(async || {
            run_sql(
                &"update processes set status = 'exited', exited_at = '2026-12-01T05:00:00.000Z',
                   updated_at = '2026-12-01T05:00:00.000Z' where id = 'process_11';
                 update sessions set exited_at = '2026-12-01T05:00:00.000Z' where id = 'session_child';
                 insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, exited_at, created_at, updated_at)
                   values ('process_16', 'project_alpha', null, 'agent', 'Exact native', 'exited', '<root>/alpha',
                     '2026-12-01T05:00:00.000Z', '2026-12-01T01:00:00.000Z', '2026-12-01T05:00:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, session_role, resume_id, started_at, cwd, exited_at, display_name)
                   values ('session_16', 'project_alpha', 'process_16', 'claude', 'orchestrator',
                     'aaaaaaaa-0000-4000-8000-000000000001', '2026-12-01T01:00:00.000Z',
                     '<root>/alpha', '2026-12-01T05:00:00.000Z', 'Exact native')"
                    .replace("<root>", &root),
            )
            .await
        })
        .await
        .expect("exit and add exact process");

    let tools = (*server.app.resolve::<patterm_server::mcp::Tools>().await).clone();
    let caller = server
        .app
        .scope(async || patterm_server::mcp::Caller::resolve("identity-orch").await)
        .await
        .expect("caller");
    let caller = Arc::new(caller);

    let cwd_mapped = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_11", "limit": 5 }),
    )
    .await;
    assert_eq!(cwd_mapped["conversation_id"], json!(null));
    assert_eq!(cwd_mapped["messages"], json!([]));
    assert_eq!(cwd_mapped["stale"], json!(true));

    let exact = call_conversation_output(
        &server,
        &tools,
        &caller,
        json!({ "process_id": "process_16", "limit": 5 }),
    )
    .await;
    assert!(exact["conversation_id"].as_str().is_some());
    assert_eq!(exact["sources"], json!(["history"]));
    assert!(!exact["messages"].as_array().expect("messages").is_empty());

    running.stop().await;
}

/// Imported conversations resume only inside the project they were linked
/// to, through the action and the typed route, and an invalid context is
/// refused before an agent starts.
#[tokio::test]
async fn imported_conversations_resume_in_their_project_only() {
    let server = server(None).await;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-history-resume-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    for project in ["alpha", "beta"] {
        std::fs::create_dir_all(std::path::Path::new(&root).join(project))
            .expect("project directory");
    }
    server
        .app
        .scope(async || run_sql(&mcp_fixture(&root)).await)
        .await
        .expect("fixture");
    let home = std::path::Path::new(&root).join("home");
    copy_home(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/goldens/mcp/home"),
        &home,
        &root,
    );
    let data_dir = server._data.path().to_path_buf();
    let history = server
        .app
        .resolve::<patterm_server::history::HistoryService>()
        .await;
    let running = server
        .app
        .scope(async || {
            history
                .start(
                    &data_dir,
                    &patterm_server::history::HistoryHome::Isolated(home.clone()),
                    false,
                )
                .await
        })
        .await
        .expect("history");
    server
        .app
        .scope(async || {
            running
                .queue
                .run_now(patterm_server::history::Action::Import(Default::default()))
                .await
                .map_err(laravel::Error::msg)
        })
        .await
        .expect("import");
    let alpha = running
        .history
        .reader()
        .list(
            &patterm_history::ListQuery {
                project_id: Some("project_alpha".to_owned()),
                ..patterm_history::ListQuery::default()
            },
            &[],
        )
        .await
        .expect("alpha conversations");
    let alpha = alpha
        .conversations
        .iter()
        .find(|conversation| conversation.provider == "claude")
        .expect("the alpha transcript");
    let beta = running
        .history
        .reader()
        .list(
            &patterm_history::ListQuery {
                project_id: Some("project_beta".to_owned()),
                ..patterm_history::ListQuery::default()
            },
            &[],
        )
        .await
        .expect("beta conversations");
    let beta = beta
        .conversations
        .iter()
        .find(|conversation| conversation.provider == "claude")
        .expect("the beta transcript");

    let outside = server
        .app
        .scope(async || {
            patterm_server::agents::resume::resume(patterm_server::agents::resume::Conversation {
                conversation_id: alpha.id.clone(),
                project_id: "project_beta".to_owned(),
                actor_id: None,
                parent_process_id: None,
                name: None,
                initial_prompt: None,
                replace_process_id: None,
            })
            .await
        })
        .await
        .expect_err("a conversation outside the project is refused");
    assert!(
        outside
            .to_string()
            .contains("conversation is outside the current caller project"),
        "{outside}"
    );

    let unknown = server
        .app
        .scope(async || {
            patterm_server::agents::resume::resume(patterm_server::agents::resume::Conversation {
                conversation_id: "conversation_missing".to_owned(),
                project_id: "project_alpha".to_owned(),
                actor_id: None,
                parent_process_id: None,
                name: None,
                initial_prompt: None,
                replace_process_id: None,
            })
            .await
        })
        .await
        .expect_err("an unknown conversation is refused");
    assert!(
        unknown
            .to_string()
            .contains("unknown conversation: conversation_missing"),
        "{unknown}"
    );

    let reply = server
        .app
        .post("/api/history/resume")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({
            "conversation_id": "conversation_missing",
            "project_id": "project_alpha"
        }))
        .await;
    reply
        .assert_status(409)
        .assert_exact_json(json!({ "message": "unknown conversation: conversation_missing" }));

    // The linked conversation reaches the launch, which this test server
    // cannot start; the invalid replacement stays open.
    let reply = server
        .app
        .post("/api/history/resume")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({
            "conversation_id": beta.id,
            "project_id": "project_beta",
            "replace_process_id": "process_10"
        }))
        .await;
    let body: serde_json::Value = reply.assert_status(422).json();
    assert_eq!(body["message"], json!("harness not available: claude"));

    // An agent resumes only a conversation linked to its own project.
    let resolved = server.app.resolve::<patterm_server::mcp::Tools>().await;
    let tools = (*resolved).clone();
    let tool = tools.get("spawn_agent").expect("spawn_agent");
    let caller = server
        .app
        .scope(async || patterm_server::mcp::Caller::resolve("identity-orch").await)
        .await
        .expect("caller");
    let call = patterm_server::mcp::Call {
        caller: std::sync::Arc::new(caller),
        tools: tools.clone(),
    };
    let error = server
        .app
        .scope(async || tool.run(call, json!({ "conversation_id": beta.id })).await)
        .await
        .expect_err("a conversation outside the caller project is refused");
    assert!(
        error
            .to_string()
            .contains("conversation is outside the current caller project"),
        "{error}"
    );
    running.stop().await;
}

#[tokio::test]
async fn a_settled_turn_flushes_its_provider_into_history() {
    let server = server(None).await;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-history-checkpoint-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    for project in ["alpha", "beta"] {
        std::fs::create_dir_all(std::path::Path::new(&root).join(project))
            .expect("project directory");
    }
    server
        .app
        .scope(async || run_sql(&mcp_fixture(&root)).await)
        .await
        .expect("fixture");
    let home = std::path::Path::new(&root).join("home");
    let projects = home.join(".claude/projects/-fixture-alpha");
    std::fs::create_dir_all(&projects).expect("transcript directory");
    let session = "cccccccc-0000-4000-8000-000000000004";
    std::fs::write(
        projects.join(format!("{session}.jsonl")),
        format!(
            r#"{{"sessionId":"{session}","cwd":"{root}/alpha","version":"2.1.0","type":"user","uuid":"c1","timestamp":"2099-01-03T12:00:00.000Z","message":{{"role":"user","content":"Checkpoint this turn"}}}}
{{"sessionId":"{session}","cwd":"{root}/alpha","version":"2.1.0","type":"assistant","uuid":"c2","parentUuid":"c1","timestamp":"2099-01-03T12:01:00.000Z","message":{{"id":"msg_c2","role":"assistant","model":"claude-opus-5-5","content":[{{"type":"text","text":"It is checkpointed."}}],"usage":{{"input_tokens":2,"output_tokens":3}}}}}}
"#
        ),
    )
    .expect("transcript");
    let data_dir = server._data.path().to_path_buf();
    let history = server
        .app
        .resolve::<patterm_server::history::HistoryService>()
        .await;
    let running = server
        .app
        .scope(async || {
            history
                .start(
                    &data_dir,
                    &patterm_server::history::HistoryHome::Isolated(home.clone()),
                    false,
                )
                .await
        })
        .await
        .expect("history");
    // The watcher's debounce keeps the turn out of history on its own.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let before = running
        .history
        .reader()
        .list(&patterm_history::ListQuery::default(), &[])
        .await
        .expect("conversations");
    assert!(
        before.conversations.is_empty(),
        "nothing imported before the checkpoint"
    );
    server
        .app
        .scope(async || {
            patterm_server::events::ActivityChanged {
                process_id: "process_11".to_owned(),
                previous: "working".to_owned(),
                activity: "idle".to_owned(),
                snapshot: false,
                preserve_attention: false,
            }
            .dispatch()
            .await
        })
        .await
        .expect("activity");
    let mut imported = false;
    for _ in 0..100 {
        let list = running
            .history
            .reader()
            .list(&patterm_history::ListQuery::default(), &[])
            .await
            .expect("conversations");
        if !list.conversations.is_empty() {
            imported = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(imported, "a settled turn should flush its provider");
    running.stop().await;
}

/// A relayed resumable history read terminates at the receiving owner's own
/// history handler, even with a bilateral link that the old fallback would
/// have used to relay it onward. The owner path stays local.
#[tokio::test]
async fn a_relayed_history_request_terminates_at_the_receiving_router() {
    let server = server(None).await;
    let fixture = tempfile::Builder::new()
        .prefix("patterm-paired-history-")
        .rand_bytes(6)
        .tempdir()
        .expect("fixture root");
    let root = fixture.path().to_str().expect("UTF-8 path").to_owned();
    for project in ["alpha", "beta"] {
        std::fs::create_dir_all(std::path::Path::new(&root).join(project))
            .expect("project directory");
    }
    server
        .app
        .scope(async || run_sql(&mcp_fixture(&root)).await)
        .await
        .expect("fixture");
    // Both hosts keep the link. Without the Relayed guard the receiving host
    // would pick this peer for the unqualified resumable read.
    server
        .app
        .scope(async || {
            run_sql(
                "insert into paired_hosts
                   (host_id, name, url, credential, show_agents, created_at, updated_at)
                 values
                   ('host_a', 'workstation', 'http://127.0.0.1:9', x'00', 1,
                    '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
                 insert into project_links
                   (host_id, project_id, remote_project_id, remote_project_name, created_at)
                 values
                   ('host_a', 'project_alpha', 'project_local', 'Local', '2026-12-01T00:00:00.000Z');",
            )
            .await
        })
        .await
        .expect("linked state");
    let home = std::path::Path::new(&root).join("home");
    copy_home(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/goldens/mcp/home"),
        &home,
        &root,
    );
    // One pasted image, so the media list and bytes round trip through the
    // receiving handlers.
    {
        use std::io::Write as _;
        let transcript =
            home.join(".claude/projects/-fixture-alpha/aaaaaaaa-0000-4000-8000-000000000001.jsonl");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .expect("alpha transcript");
        writeln!(
            file,
            r#"{{"sessionId":"aaaaaaaa-0000-4000-8000-000000000001","cwd":"{root}/alpha","version":"2.1.0","gitBranch":"main","userType":"external","type":"user","uuid":"a5","parentUuid":"a4","promptId":"p2","timestamp":"2099-01-03T09:04:00.000Z","message":{{"role":"user","content":[{{"type":"text","text":"Here is the screenshot"}},{{"type":"image","source":{{"type":"base64","media_type":"image/png","data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="}}}}]}}}}"#
        )
        .expect("append image");
    }
    let data_dir = server._data.path().to_path_buf();
    let history = server
        .app
        .resolve::<patterm_server::history::HistoryService>()
        .await;
    let running = server
        .app
        .scope(async || {
            history
                .start(
                    &data_dir,
                    &patterm_server::history::HistoryHome::Isolated(home.clone()),
                    false,
                )
                .await
        })
        .await
        .expect("history");
    server
        .app
        .scope(async || {
            running
                .queue
                .run_now(patterm_server::history::Action::Import(Default::default()))
                .await
                .map_err(laravel::Error::msg)
        })
        .await
        .expect("import");
    let routes = server.app.clone().into_router();
    let sockets = server
        .app
        .resolve::<patterm_server::socket::Sockets>()
        .await;
    let peers = server.app.resolve::<patterm_server::pairing::Peers>().await;
    patterm_server::relay::start(
        &peers,
        patterm_server::socket::Sockets::clone(&sockets),
        routes,
    );
    let caller = patterm_server::pairing::PeerCaller {
        host_id: "host_a".to_owned(),
        name: "workstation".to_owned(),
        generation: 1,
    };
    let list = server
        .app
        .scope(async || {
            patterm_server::relay::serve::api(
                &peers,
                &caller,
                json!({
                    "method": "GET",
                    "path": "/api/projects/project_alpha/history",
                    "query": { "provider": "codex", "resumable": "true", "limit": "30", "offset": "0" }
                }),
            )
            .await
        })
        .await
        .expect("the receiving local list runs");
    assert!(
        list["conversations"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "{list}"
    );
    let search = server
        .app
        .scope(async || {
            patterm_server::relay::serve::api(
                &peers,
                &caller,
                json!({
                    "method": "GET",
                    "path": "/api/projects/project_alpha/history/search",
                    "query": { "query": "invoices", "provider": "codex", "resumable": "true", "limit": "30" }
                }),
            )
            .await
        })
        .await
        .expect("the receiving local search runs");
    assert!(search["conversations"].is_array(), "{search}");
    let families = server
        .app
        .scope(async || {
            patterm_server::relay::serve::api(
                &peers,
                &caller,
                json!({
                    "method": "GET",
                    "path": "/api/projects/project_alpha/history/families",
                    "query": { "provider": "codex", "limit": "40", "offset": "0" }
                }),
            )
            .await
        })
        .await
        .expect("the receiving local families run");
    assert!(
        families["conversations"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "{families}"
    );
    let conversation_id = list["conversations"][0]["id"]
        .as_str()
        .expect("a conversation id");
    let conversation = server
        .app
        .scope(async || {
            patterm_server::relay::serve::api(
                &peers,
                &caller,
                json!({
                    "method": "GET",
                    "path": format!("/api/history/conversations/{conversation_id}"),
                    "query": { "limit": "20", "offset": "0" }
                }),
            )
            .await
        })
        .await
        .expect("the receiving local conversation runs");
    assert_eq!(conversation["conversation"]["id"], conversation_id);
    assert!(conversation["messages"].is_array(), "{conversation}");
    let media = server
        .app
        .scope(async || {
            patterm_server::relay::serve::api(
                &peers,
                &caller,
                json!({
                    "method": "GET",
                    "path": "/api/projects/project_alpha/media",
                    "query": { "limit": "48", "offset": "0" }
                }),
            )
            .await
        })
        .await
        .expect("the receiving local media list runs");
    assert!(
        !media["items"].as_array().expect("media items").is_empty(),
        "{media}"
    );
    let media_hash = media["items"][0]["sha256"].as_str().expect("a media hash");
    let media_data = server
        .app
        .scope(async || {
            patterm_server::relay::serve::api(
                &peers,
                &caller,
                json!({
                    "method": "GET",
                    "path": format!("/api/projects/project_alpha/media/{media_hash}")
                }),
            )
            .await
        })
        .await
        .expect("the receiving local media bytes run");
    assert_eq!(media_data["mime"], "image/png");
    assert!(!media_data["data"].as_str().unwrap_or_default().is_empty());
    let anchor = conversation["messages"][0]["id"]
        .as_str()
        .expect("a message id");
    let anchored = server
        .app
        .scope(async || {
            patterm_server::relay::serve::api(
                &peers,
                &caller,
                json!({
                    "method": "GET",
                    "path": format!("/api/history/conversations/{conversation_id}"),
                    "query": { "anchor_message_id": anchor, "limit": "20", "offset": "0" }
                }),
            )
            .await
        })
        .await
        .expect("the receiving anchored conversation runs");
    assert!(
        anchored["messages"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["id"] == anchor)),
        "{anchored}"
    );
    // An ordinary owner request has no Relayed marker and still reaches the
    // same local handler.
    let owner: serde_json::Value = server
        .app
        .get("/api/projects/project_alpha/history?resumable=true&limit=30")
        .header("host", HOST)
        .await
        .assert_ok()
        .json();
    assert!(
        owner["conversations"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()),
        "{owner}"
    );
    running.stop().await;
}

#[tokio::test]
async fn presence_tracks_the_socket_while_ordered_work_drains() {
    let started = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let mut operations = Operations::default();
    patterm_server::push::presence::register(&mut operations);
    operations.add("hold", Lane::Ordered, Access::Any, {
        let started = started.clone();
        let release = release.clone();
        move |_: Caller, _: serde_json::Value| {
            let started = started.clone();
            let release = release.clone();
            async move {
                started.notify_one();
                release.notified().await;
                Ok(())
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("address").port();
    let origin = format!("http://127.0.0.1:{port}");
    let server = server_with(port, None, Some(operations)).await;
    let presence = server
        .app
        .resolve::<patterm_server::push::presence::Presence>()
        .await;
    let sockets = server.app.resolve::<Sockets>().await;
    let router = server.app.clone().into_router();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    let mut client = Client::connect(port, Some(&origin)).await.expect("client");
    const PRESENCE: &str = "patterm:presence:update";
    let state = |focused| json!({ "visible": true, "focused": focused });
    assert_eq!(
        client.call(PRESENCE, state(true)).await["result"]["ok"],
        true
    );
    assert!(presence.present(&sockets));

    client.send("hold", json!({})).await;
    started.notified().await;
    let blur = client.send(PRESENCE, state(false)).await;
    assert_eq!(ids(&client.replies(1).await), [blur]);
    assert!(!presence.present(&sockets));
    assert_eq!(
        client.call(PRESENCE, state(true)).await["result"]["ok"],
        true
    );

    use futures_util::SinkExt as _;
    client
        .stream
        .send(Message::Close(None))
        .await
        .expect("close");
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while presence.present(&sockets) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("presence ends before the ordered request");
    release.notify_one();
}

#[tokio::test]
async fn push_subscriptions_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let get = |path| app.get(path).header("host", HOST);
    let key: serde_json::Value = get("/api/push/key").await.assert_ok().json();
    let reread: serde_json::Value = get("/api/push/key").await.assert_ok().json();
    assert_eq!(reread, key);

    let endpoint = "https://fcm.googleapis.com/push-fixture";
    let auth = "BTBZMqHH6r4Tts7J_aSIgg";
    let subscribe = |endpoint, label| {
        app.post("/api/push/subscriptions")
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(json!({
                "endpoint": endpoint,
                "keys": { "p256dh": key["publicKey"], "auth": auth },
                "label": label
            }))
    };
    subscribe("https://example.test/push-fixture", "Invalid")
        .await
        .assert_status(422);
    let first: serde_json::Value = subscribe(endpoint, "Browser").await.assert_ok().json();
    let replacement: serde_json::Value = subscribe(endpoint, "Renamed browser")
        .await
        .assert_ok()
        .json();
    assert_eq!(replacement["id"], first["id"]);
    assert_eq!(replacement["created_at"], first["created_at"]);
    assert_eq!(replacement["label"], "Renamed browser");
    let listed: serde_json::Value = get("/api/push/subscriptions").await.assert_ok().json();
    assert_eq!(listed, json!([replacement]));

    let id = first["id"].as_str().expect("subscription ID");
    app.scope(async || {
        let sealed: Vec<u8> = laravel::db::connection(database::APP)?
            .query("select auth from push_subscriptions where id = ?")
            .bind(id)
            .scalar()
            .await?
            .expect("stored subscription");
        assert_ne!(sealed, auth.as_bytes());
        let secrets = laravel::resolve::<patterm_server::secrets::Secrets>().await?;
        assert_eq!(
            secrets
                .vault()
                .open_field("push_subscriptions", id, "auth", &sealed)
                .expect("open fixture auth"),
            auth
        );
        Ok::<_, laravel::Error>(())
    })
    .await
    .expect("sealed subscription");

    for removed in [true, false] {
        app.delete("/api/push/subscriptions")
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(json!({ "endpoint": id }))
            .await
            .assert_ok()
            .assert_json_path("removed", removed);
    }
}

/// Notifications round-trip as the client reads them: an agent's
/// `notify_user` raises one, the unread state and history show it, reading
/// clears it, and a root agent's close request is answered over HTTP. Until
/// the Integrated session service delivers agent messages, a child's request
/// to its parent fails rather than claim a delivery.
#[tokio::test]
async fn notifications_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let root = server._data.path().join("fixture");
    let root = root.to_str().expect("UTF-8 path").to_owned();
    let socket = server._data.path().join("mcp.sock");
    let tools = app.resolve::<patterm_server::mcp::Tools>().await;
    let mcp = app
        .scope(async || {
            run_sql(&mcp_fixture(&root)).await?;
            Ok::<_, laravel::Error>(patterm_server::mcp::McpSocket::start(
                &socket,
                patterm_server::mcp::Tools::clone(&tools),
            ))
        })
        .await
        .expect("fixture")
        .expect("MCP socket");
    let call = |identity: &str, tool: &str, args: serde_json::Value| {
        let request = json!({ "tool": tool, "identity": identity, "args": args });
        let socket = socket.clone();
        async move { mcp_request(&socket, &request).await }
    };
    let get = |path: &str| app.get(path).header("host", HOST);
    let post = |path: &str, body: serde_json::Value| {
        app.post(path)
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };

    let raised = call(
        "identity-orch",
        "notify_user",
        json!({ "title": "Need a decision", "message": "Pick **one** database" }),
    )
    .await;
    assert_eq!(raised["result"]["status"], "raised", "{raised}");
    let id = raised["result"]["notification_id"]
        .as_str()
        .expect("notification_id")
        .to_owned();

    let state: serde_json::Value = get("/api/notifications/state").await.assert_ok().json();
    assert_eq!(
        state,
        json!({ "unread": [{
            "process_id": "process_10", "project_id": "project_alpha", "count": 1,
            "urgency": "normal", "snoozed": false, "preview": "Pick one database"
        }] })
    );
    let page: serde_json::Value = get("/api/notifications?project_id=project_alpha&limit=10")
        .await
        .assert_ok()
        .json();
    assert_eq!(page["total"], 1);
    assert_eq!(page["next_cursor"], serde_json::Value::Null);
    let record = &page["items"][0];
    assert_eq!(record["id"], id.as_str());
    assert_eq!(record["source"], "mcp");
    assert_eq!(record["kind"], "attention");
    assert_eq!(record["delivery"], "all");
    assert_eq!(record["audience"], "user");
    assert_eq!(record["body"], "Pick one database");
    assert_eq!(record["url"], "/projects/project_alpha/agents/session_orch");
    assert_eq!(record["process_name"], "Orchestrator");

    // An ID selected alongside a process wins, as the base selection rules
    // say: the second notice stays unread.
    let other = call(
        "identity-orch",
        "notify_user",
        json!({ "title": "Another decision" }),
    )
    .await;
    assert_eq!(other["result"]["status"], "raised", "{other}");

    // A child's request goes to its parent, whose host isn't running here.
    let routed = call("identity-child", "notify_user", json!({ "title": "Stuck" })).await;
    assert_eq!(
        routed,
        json!({ "error": "process process_10 is not a running Integrated agent" })
    );
    // So is a message to it; the scope and parent checks are in the goldens.
    let sent = call(
        "identity-child",
        "send_message",
        json!({ "target_process_id": "parent", "message": "Progress." }),
    )
    .await;
    assert_eq!(
        sent,
        json!({ "error": "process process_10 is not a running Integrated agent" })
    );

    post("/api/notifications/read", json!({ "ids": vec!["x"; 201] }))
        .await
        .assert_status(422);
    post(
        "/api/notifications/read",
        json!({ "ids": [id], "process_id": "process_10" }),
    )
    .await
    .assert_ok()
    .assert_json_path("updated", 1);
    let state: serde_json::Value = get("/api/notifications/state").await.assert_ok().json();
    assert_eq!(state["unread"][0]["count"], 1, "{state}");
    post(
        "/api/notifications/read",
        json!({ "process_id": "process_10" }),
    )
    .await
    .assert_ok()
    .assert_json_path("updated", 1);
    let state: serde_json::Value = get("/api/notifications/state").await.assert_ok().json();
    assert_eq!(state, json!({ "unread": [] }));
    post(
        "/api/notifications/resolve",
        json!({ "ids": [id], "process_id": "process_10" }),
    )
    .await
    .assert_ok()
    .assert_json_path("updated", 1);
    post(
        "/api/notifications/resolve",
        json!({ "process_id": "process_10" }),
    )
    .await
    .assert_ok()
    .assert_json_path("updated", 1);
    get("/api/notifications?include_resolved=true")
        .await
        .assert_ok()
        .assert_json_path("total", 2);
    get("/api/notifications")
        .await
        .assert_ok()
        .assert_json_path("total", 0);

    let requested = call(
        "identity-orch",
        "request_close",
        json!({ "summary": "Done: the migration is merged." }),
    )
    .await;
    assert_eq!(requested, json!({ "result": { "status": "requested" } }));
    post(
        "/api/processes/process_10/close-request",
        json!({ "decision": "keep_open" }),
    )
    .await
    .assert_ok()
    .assert_json_path("kept_open", true);
    post(
        "/api/processes/process_10/close-request",
        json!({ "decision": "close" }),
    )
    .await
    .assert_status(422);

    // A turn: work after idle starts it, and idle ends it with a notice,
    // or with the close request the agent made meanwhile.
    let activity = |previous: &'static str, activity: &'static str| async move {
        app.scope(async || {
            patterm_server::events::ActivityChanged {
                process_id: "process_10".to_owned(),
                previous: previous.to_owned(),
                activity: activity.to_owned(),
                snapshot: false,
                preserve_attention: false,
            }
            .dispatch()
            .await
        })
        .await
        .expect("activity");
    };
    activity("idle", "working").await;
    let status = call("identity-orch", "get_project_status", json!({})).await;
    let me = status["result"]["processes"]
        .as_array()
        .expect("processes")
        .iter()
        .find(|process| process["process_id"] == "process_10")
        .expect("orchestrator");
    assert!(me["turn_started_at"].is_string(), "{status}");
    activity("working", "idle").await;
    let page: serde_json::Value = get("/api/notifications?process_id=process_10")
        .await
        .assert_ok()
        .json();
    assert_eq!(page["items"][0]["kind"], "turn_finished", "{page}");
    assert_eq!(page["items"][0]["body"], "Finished its turn");

    activity("idle", "working").await;
    call(
        "identity-orch",
        "request_close",
        json!({ "summary": "All done." }),
    )
    .await;
    activity("working", "idle").await;
    let page: serde_json::Value = get("/api/notifications?process_id=process_10")
        .await
        .assert_ok()
        .json();
    assert_eq!(page["items"][0]["title"], "Ready to close", "{page}");
    let workbench: serde_json::Value = get("/api/workbench").await.assert_ok().json();
    let alpha = workbench["projects"]
        .as_array()
        .expect("projects")
        .iter()
        .find(|project| project["project"]["id"] == "project_alpha")
        .expect("Alpha");
    let sessions = alpha["projectSessions"].as_array().expect("sessions");
    let orch = sessions
        .iter()
        .find(|session| session["id"] == "session_orch")
        .expect("orchestrator");
    assert_eq!(orch["closeRequest"]["summary"], "All done.");
    assert_eq!(orch["processId"], "process_10");
    assert_eq!(orch["activity"], "idle");
    let child = sessions
        .iter()
        .find(|session| session["id"] == "session_child")
        .expect("child");
    assert_eq!(child["parentId"], "session_orch");
    assert_eq!(child["parentProcessId"], "process_10");

    // Launches are checked before any harness starts.
    for (body, message) in [
        (
            json!({ "project_id": "project_alpha" }),
            "harness or preset is required",
        ),
        (
            json!({ "harness": "codex", "project_id": "project_alpha", "preset": "  " }),
            "preset must not be blank",
        ),
        (
            json!({ "harness": "codex", "project_id": "project_missing" }),
            "unknown project: project_missing",
        ),
        (
            json!({ "harness": "codex", "project_id": "project_alpha", "worktree_id": "worktree_none" }),
            "unknown worktree: worktree_none",
        ),
    ] {
        post("/api/agents", body)
            .await
            .assert_status(422)
            .assert_json_path("message", message);
    }
    post(
        "/api/agents",
        json!({ "harness": "nope", "project_id": "project_alpha" }),
    )
    .await
    .assert_status(422);
    let started = app
        .scope(async || {
            let terminals = laravel::resolve::<patterm_server::terminals::Terminals>().await?;
            patterm_server::agents::new_session::new_session(
                &terminals,
                "process_12",
                "project_alpha",
            )
            .await
        })
        .await;
    let error = started.err().map(|error| error.to_string());
    assert_eq!(
        error.as_deref(),
        Some("unknown Integrated agent: process_12")
    );
    mcp.stop();
}

/// The browser reads back what `html_render` stored: the page, its image,
/// its video and the template pages it may draw.
async fn figures_read_back(app: &Application, rendered: &serde_json::Value) {
    // The MCP test's server listens on 48018.
    let get = |path: String| app.get(path).header("host", "127.0.0.1:48018");
    let sha256 = rendered["sha256"].as_str().expect("sha256");
    let stored: serde_json::Value = get(format!("/api/figures/{sha256}"))
        .await
        .assert_ok()
        .json();
    assert_eq!(stored["page"]["id"], json!("media"));
    assert_eq!(stored["images"], rendered["images"]);
    assert_eq!(stored["videos"], rendered["videos"]);
    get(format!("/api/figures/{}", "0".repeat(64)))
        .await
        .assert_status(404);
    get("/api/figures/nope".into()).await.assert_status(404);

    // A figure's images are transcript images, read the same way.
    let image = rendered["images"]["pic.png"].as_str().expect("image");
    let read: serde_json::Value = get(format!("/api/transcript-images/{image}"))
        .await
        .assert_ok()
        .json();
    assert_eq!(read["mime"], json!("image/png"));
    get(format!("/api/figure-images/{image}"))
        .await
        .assert_status(404);

    let video = rendered["videos"]["clip.mp4"].as_str().expect("video");
    let response = get(format!("/api/figure-video/{video}")).await;
    response
        .assert_ok()
        .assert_header("content-type", "video/mp4");
    assert!(response.text().ends_with("mdatclip-mp4!"));
    get(format!("/api/figure-video/{}", "0".repeat(64)))
        .await
        .assert_status(404);

    get("/api/settings/figures".into())
        .await
        .assert_exact_json(json!({ "enabled": true }));
    get("/api/settings/figure-templates".into())
        .await
        .assert_exact_json(json!({ "versions": [] }));
    get("/api/figure-templates/page?name=Bad%20Name&version=1".into())
        .await
        .assert_status(422);
    get("/api/figure-templates/page?name=status/none&version=1".into())
        .await
        .assert_status(404);
}

fn git(dir: &str, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .current_dir(dir)
        .stdout(std::process::Stdio::null())
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?}");
}

#[tokio::test]
async fn worktrees_diffs_timers_and_uploads_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let folders = tempfile::tempdir().expect("folders");
    let repo = folders.path().join("repo");
    let repo = repo.to_str().expect("UTF-8").to_owned();
    std::fs::create_dir(&repo).expect("repo");
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(format!("{repo}/a.txt"), "one\n").expect("a.txt");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "first"]);

    let get = |path: String| app.get(path).header("host", HOST);
    let send = |method: &str, path: String, body: serde_json::Value| {
        let request = match method {
            "POST" => app.post(path),
            _ => app.delete(path),
        };
        request
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };
    let project: serde_json::Value = send("POST", "/api/projects".into(), json!({ "path": repo }))
        .await
        .assert_ok()
        .json();
    let project = project["project"]["id"].as_str().expect("id").to_owned();

    // A new worktree gets a branch and directory from its name.
    let created: serde_json::Value = send(
        "POST",
        format!("/api/projects/{project}/worktrees"),
        json!({ "name": "Feature One" }),
    )
    .await
    .assert_ok()
    .json();
    let worktree = created["worktree"]["id"].as_str().expect("id").to_owned();
    let path = format!("{repo}/.worktrees/feature-one");
    assert_eq!(
        created,
        json!({ "worktree": {
            "id": worktree, "repoPath": repo, "worktreePath": path, "branch": "patterm/feature-one"
        } })
    );
    send(
        "POST",
        format!("/api/projects/{project}/worktrees"),
        json!({ "name": "Feature One" }),
    )
    .await
    .assert_status(422)
    .assert_exact_json(json!({ "message": format!("worktree path already exists: {path}") }));

    // Its changes since it split from main, and one file's contents.
    std::fs::write(format!("{path}/b.txt"), "two\n").expect("b.txt");
    let diff: serde_json::Value = get(format!("/api/worktrees/{worktree}/diff"))
        .await
        .assert_ok()
        .json();
    assert_eq!(diff["scope"], "branch");
    assert_eq!(diff["files"][0]["path"], "b.txt");
    assert_eq!(diff["files"][0]["status"], "added");
    assert_eq!(diff["files"][0]["untracked"], true);
    let file: serde_json::Value = get(format!("/api/worktrees/{worktree}/diff/file?path=b.txt"))
        .await
        .assert_ok()
        .json();
    assert_eq!(file["oldContents"], serde_json::Value::Null);
    assert_eq!(file["newContents"], "two\n");
    get(format!("/api/worktrees/{worktree}/diff/file?path=../a.txt"))
        .await
        .assert_status(422);

    // Linking the main checkout registers it; linking it again returns it.
    let linked: serde_json::Value = send(
        "POST",
        format!("/api/projects/{project}/worktrees/link"),
        json!({ "worktree_path": repo }),
    )
    .await
    .assert_ok()
    .json();
    assert_eq!(linked["worktree"]["branch"], "main");
    send(
        "POST",
        format!("/api/projects/{project}/worktrees/link"),
        json!({ "worktree_path": format!("{repo}/") }),
    )
    .await
    .assert_ok()
    .assert_json_path(
        "worktree.id",
        linked["worktree"]["id"].as_str().expect("id"),
    );
    let listed: serde_json::Value = get(format!("/api/projects/{project}/worktrees"))
        .await
        .assert_ok()
        .json();
    assert_eq!(listed["worktrees"].as_array().map(Vec::len), Some(2));

    // Abandoning forgets the registration; the directory and branch stay.
    send("DELETE", format!("/api/worktrees/{worktree}"), json!({}))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "worktree_id": worktree, "abandoned": true, "deleted": false }));
    assert!(std::path::Path::new(&format!("{path}/b.txt")).exists());
    git(
        &repo,
        &["rev-parse", "--verify", "-q", "patterm/feature-one"],
    );
    get(format!("/api/worktrees/{worktree}/diff"))
        .await
        .assert_status(404);

    // Timers: a reminder with the default message. The owner is a real
    // process row so the registration guard accepts it.
    let timer_project = project.clone();
    app.scope(async || {
        laravel::db::connection(database::APP)?
            .query(
                "insert into processes (id, project_id, kind, name, status, created_at, updated_at)
                 values ('process_1', ?, 'command', 'shell', 'closed',
                   '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
            )
            .bind(&timer_project)
            .statement()
            .await?;
        Ok::<_, laravel::Error>(())
    })
    .await
    .expect("the timer owner process");
    send(
        "POST",
        "/api/timers".into(),
        json!({ "seconds": -1, "owner_process_id": "process_1" }),
    )
    .await
    .assert_status(422)
    .assert_exact_json(json!({ "message": "seconds must be zero or more" }));
    let timer: serde_json::Value = send(
        "POST",
        "/api/timers".into(),
        json!({ "seconds": 60, "owner_process_id": "process_1", "label": " later " }),
    )
    .await
    .assert_ok()
    .json();
    assert_eq!(timer["kind"], "delay");
    assert_eq!(timer["status"], "pending");
    assert_eq!(timer["label"], "later");
    assert_eq!(
        timer["body"],
        "[system] Your timer has completed. Please resume from the current state and inspect what changed next."
    );
    assert_eq!(
        timer["firesAtUnixMs"].as_i64().expect("deadline")
            - timer["createdAtUnixMs"].as_i64().expect("created"),
        60_000
    );

    // Uploads keep their bytes under a safe name.
    let uploaded: serde_json::Value = app
        .post("/api/upload?name=..%2Fmy%20notes.txt")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body("hello\n")
        .await
        .assert_ok()
        .json();
    let stored = uploaded["path"].as_str().expect("path");
    let uploads = server._data.path().join("uploads");
    assert!(
        stored.starts_with(uploads.to_str().expect("UTF-8")),
        "{stored}"
    );
    assert!(stored.ends_with("-my_notes.txt"), "{stored}");
    assert_eq!(std::fs::read_to_string(stored).expect("upload"), "hello\n");
    app.post("/api/upload?name=big")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body(vec![0_u8; 10 * 1024 * 1024 + 1])
        .await
        .assert_status(413);
}

#[tokio::test]
async fn agent_files_search_and_resolve_prompt_files() {
    let server = server(None).await;
    let app = &server.app;
    let folders = tempfile::tempdir().expect("folders");
    let root = folders.path().join("work");
    let write = |relative: &str, content: &[u8]| {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        std::fs::write(path, content).expect("file");
    };
    write(".gitignore", b"*.log\n");
    write("src/main.rs", b"fn main() {}\n");
    write("src/debug.log", b"");
    write("README.md", b"hello\n");
    std::fs::write(folders.path().join("outside.txt"), "no\n").expect("outside");
    std::os::unix::fs::symlink(folders.path().join("outside.txt"), root.join("escape.txt"))
        .expect("link");
    let cwd = root.to_str().expect("UTF-8").to_owned();
    app.scope(async || {
        run_sql(&format!(
            "insert into processes (id, project_id, kind, name, status, cwd, created_at, updated_at) values
               ('process_files', 'project_personal', 'agent', 'Agent', 'running', '{cwd}', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
             insert into sessions (id, project_id, process_id, harness, session_role, started_at, mcp_identity, display_name) values
               ('session_files', 'project_personal', 'process_files', 'claude', 'orchestrator', '2026-12-01T00:00:00.000Z', 'identity-files', 'Agent')"
        ))
        .await
    })
    .await
    .expect("fixture");

    let get = |path: &str| app.get(path).header("host", HOST);
    let found: serde_json::Value = get("/api/agents/process_files/files?query=main")
        .await
        .assert_ok()
        .json();
    assert_eq!(
        found[0],
        json!({ "path": "src/main.rs", "name": "main.rs", "matches": [4, 5, 6, 7] })
    );
    let listed: serde_json::Value = get("/api/agents/process_files/files?query=src/")
        .await
        .assert_ok()
        .json();
    assert_eq!(
        listed,
        json!([{ "path": "src/main.rs", "name": "main.rs" }])
    );
    get("/api/agents/process_files/files?limit=51")
        .await
        .assert_status(422);
    get("/api/agents/process_missing/files")
        .await
        .assert_status(404);

    let uploaded: serde_json::Value = app
        .post("/api/upload?name=notes.txt")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body("hello\n")
        .await
        .assert_ok()
        .json();
    let stored = uploaded["path"].as_str().expect("path").to_owned();
    let binary: serde_json::Value = app
        .post("/api/upload?name=a.png")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .body(vec![0_u8, 1, 2])
        .await
        .assert_ok()
        .json();
    let binary = binary["path"].as_str().expect("path").to_owned();

    use patterm_protocol::agents::AgentAttachment;
    use patterm_server::agents::files::resolve;
    let attachment = |path: &str| AgentAttachment {
        path: path.to_owned(),
        name: None,
        mime: None,
    };
    let refs = |paths: &[&str]| {
        paths
            .iter()
            .map(|path| (*path).to_owned())
            .collect::<Vec<_>>()
    };
    let (references, attachments) = app
        .scope(async || {
            resolve(
                "process_files",
                &refs(&["src/main.rs", "src/", "src/main.rs"]),
                &[attachment(&stored)],
            )
            .await
        })
        .await
        .expect("resolved");
    let real = std::fs::canonicalize(&root).expect("real");
    assert_eq!(references.len(), 2);
    assert_eq!(references[0].relative_path, "src/main.rs");
    assert_eq!(
        references[0].path,
        real.join("src/main.rs").to_str().expect("UTF-8")
    );
    assert_eq!(references[1].name, "src/");
    assert!(references[1].directory);
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].mime, "text/plain");
    assert_eq!(attachments[0].size, 6);

    let refused = |references: Vec<String>, attachments: Vec<AgentAttachment>| async move {
        app.scope(async || resolve("process_files", &references, &attachments).await)
            .await
            .expect_err("refused")
            .to_string()
    };
    for (reference, message) in [
        (
            "../outside.txt",
            "File reference is outside the agent working directory",
        ),
        (
            "escape.txt",
            "File reference is outside the agent working directory",
        ),
        ("src", "Directory references must end with /: src"),
        (
            "README.md/",
            "File reference is not a directory: README.md/",
        ),
        ("gone.rs", "File reference not found: gone.rs"),
        (
            "./",
            "File reference names the agent working directory itself",
        ),
    ] {
        let error = refused(refs(&[reference]), Vec::new()).await;
        assert!(error.contains(message), "{reference}: {error}");
    }
    let outside = folders.path().join("outside.txt");
    for (path, message) in [
        (
            outside.to_str().expect("UTF-8"),
            "Attachment is not a managed upload",
        ),
        (
            binary.as_str(),
            "Attachment content is not text or a supported image or PDF",
        ),
    ] {
        let error = refused(Vec::new(), vec![attachment(path)]).await;
        assert!(error.contains(message), "{path}: {error}");
    }
}

/// The Scheduled page's routines, saved and read as the owner.
#[tokio::test]
async fn routines_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let get = |path: &str| app.get(path).header("host", HOST);
    let send = |method: &str, path: String, body: serde_json::Value| {
        let request = match method {
            "POST" => app.post(path),
            "PUT" => app.put(path),
            _ => app.delete(path),
        };
        request
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(body)
    };

    send(
        "POST",
        "/api/routines".into(),
        json!({ "name": "Late", "time": "25:00" }),
    )
    .await
    .assert_status(422)
    .assert_exact_json(json!({ "message": "time must be HH:MM in 24-hour time" }));
    send(
        "POST",
        "/api/routines".into(),
        json!({ "name": "Odd", "colour": "red" }),
    )
    .await
    .assert_status(422);

    // The owner may make a workspace routine, which reads every project.
    let created: serde_json::Value = send(
        "POST",
        "/api/routines".into(),
        json!({
            "name": " Morning brief ", "project_id": null, "enabled": false, "days": [5, 1, 1],
            "time": "07:30", "timezone": "Europe/London", "prompt": "Brief {{date}}", "delivery": "none"
        }),
    )
    .await
    .assert_ok()
    .json();
    let routine = created["routine_id"].as_str().expect("id").to_owned();
    assert_eq!(created["name"], "Morning brief");
    assert_eq!(created["project_id"], serde_json::Value::Null);
    assert_eq!(created["days"], json!([1, 5]));
    assert_eq!(
        created["created_by"],
        json!({ "type": "user", "id": null, "name": null })
    );
    assert_eq!(created["next_run_at"], serde_json::Value::Null);

    // Enabling schedules it; a null clears what it names.
    let updated: serde_json::Value = send(
        "PUT",
        format!("/api/routines/{routine}"),
        json!({ "enabled": true, "harness": "codex", "model": "gpt-5", "service_tier": "priority" }),
    )
    .await
    .assert_ok()
    .json();
    assert_eq!(updated["service_tier"], "priority");
    assert!(updated["next_run_at"].as_str().is_some(), "{updated}");
    send(
        "PUT",
        format!("/api/routines/{routine}"),
        json!({ "harness": "claude", "model": "opus", "service_tier": "priority" }),
    )
    .await
    .assert_status(422);
    let listed: serde_json::Value = get("/api/routines").await.assert_ok().json();
    assert_eq!(listed["routines"].as_array().map(Vec::len), Some(1));

    get(&format!("/api/routines/{routine}/runs?limit=2"))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "runs": [] }));
    get(&format!("/api/routines/{routine}/runs?limit=0"))
        .await
        .assert_status(422);
    get(&format!("/api/routine-runs?routine_id={routine}&offset=1"))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "runs": [] }));
    get("/api/routine-runs/routine_run_nope")
        .await
        .assert_status(404);

    // Before agents are reconciled, nothing starts and the schedule stays.
    send("POST", format!("/api/routines/{routine}/run"), json!({}))
        .await
        .assert_status(422);
    let kept: serde_json::Value = get("/api/routines").await.assert_ok().json();
    assert_eq!(kept["routines"][0]["next_run_at"], updated["next_run_at"]);

    // The sweep settles runs whose agent never started or has ended, and
    // leaves a live one alone.
    app.scope(async || {
        run_sql(&format!(
            "insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
               ('process_gone', 'project_personal', 'agent', 'Gone', 'exited', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z'),
               ('process_done', 'project_personal', 'agent', 'Done', 'exited', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z'),
               ('process_live', 'project_personal', 'agent', 'Live', 'running', 'working', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
             insert into routine_runs (id, routine_id, scheduled_for, started_at, reported_at, process_id, status, report_status, created_at) values
               ('run_unbound', '{routine}', '2026-12-01T01:00:00.000Z', '2026-12-01T01:00:00.000Z', null, null, 'running', null, '2026-12-01T01:00:00.000Z'),
               ('run_gone', '{routine}', '2026-12-01T02:00:00.000Z', '2026-12-01T02:00:00.000Z', null, 'process_gone', 'running', null, '2026-12-01T02:00:00.000Z'),
               ('run_done', '{routine}', '2026-12-01T03:00:00.000Z', '2026-12-01T03:00:00.000Z', '2026-12-01T03:05:00.000Z', 'process_done', 'reported', 'completed', '2026-12-01T03:00:00.000Z'),
               ('run_live', '{routine}', '2026-12-01T04:00:00.000Z', '2026-12-01T04:00:00.000Z', null, 'process_live', 'running', null, '2026-12-01T04:00:00.000Z')"
        ))
        .await?;
        laravel::resolve::<patterm_server::routines::Routines>()
            .await?
            .sweep()
            .await
    })
    .await
    .expect("sweep");
    let swept: serde_json::Value = get(&format!("/api/routines/{routine}/runs"))
        .await
        .assert_ok()
        .json();
    let settled = |run_id: &str| {
        let run = swept["runs"]
            .as_array()
            .and_then(|runs| runs.iter().find(|run| run["run_id"] == run_id))
            .expect("run");
        (
            run["status"].as_str().unwrap_or_default().to_owned(),
            run["excerpt"].as_str().map(str::to_owned),
            run["finished_at"].is_string(),
        )
    };
    assert_eq!(
        settled("run_unbound"),
        (
            "failed".into(),
            Some("The run's agent never started.".into()),
            true
        )
    );
    assert_eq!(
        settled("run_gone"),
        (
            "failed".into(),
            Some("The agent ended before it reported.".into()),
            true
        )
    );
    assert_eq!(settled("run_done"), ("reported".into(), None, true));
    assert_eq!(settled("run_live"), ("running".into(), None, false));

    // A project's caller can't delete a routine that ran in another project
    // before it moved: its runs there would go with it. The owner can.
    let routine_row = |id: &str, project: &str, run_at: Option<&str>, enabled: bool| {
        format!(
            "insert into routines (id, project_id, name, enabled, days, time, timezone, harness, created_by_type,
               next_run_at, run_at, created_at, updated_at)
             values ('{id}', '{project}', '{id}', {}, '[1]', '09:00', 'UTC', 'claude', 'user',
               {next}, {run_at}, '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');",
            i64::from(enabled),
            next = match (run_at, enabled) {
                (Some(_), true) => "'2027-01-01T00:00:00.000Z'",
                _ => "null",
            },
            run_at = run_at.map_or("null".to_owned(), |at| format!("'{at}'")),
        )
    };
    let runs_in = |project: &'static str| async move {
        app.scope(async || {
            laravel::db::connection(patterm_server::database::APP_READ)?
                .query("select count(*) from routine_runs where project_id = ?")
                .bind(project)
                .scalar::<i64>()
                .await
        })
        .await
        .expect("runs")
        .unwrap_or(0)
    };
    app.scope(async || {
        run_sql(&format!(
            "insert into projects (id, name, path, created_at, updated_at) values
               ('project_a', 'A', '/tmp/a', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z'),
               ('project_b', 'B', '/tmp/b', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
             {}{}
             insert into routine_runs (id, routine_id, project_id, scheduled_for, status, created_at) values
               ('run_before_move', 'routine_moved', 'project_a', '2026-12-01T01:00:00.000Z', 'reported', '2026-12-01T01:00:00.000Z'),
               ('run_at_home', 'routine_home', 'project_b', '2026-12-01T01:00:00.000Z', 'reported', '2026-12-01T01:00:00.000Z');",
            routine_row("routine_moved", "project_b", None, true),
            routine_row("routine_home", "project_b", None, true),
        ))
        .await
    })
    .await
    .expect("moved routine");
    let delete = |routine: &'static str, within: patterm_server::routines::Within<'static>| async move {
        app.scope(async || {
            Ok::<_, laravel::Error>(
                laravel::resolve::<patterm_server::routines::Routines>()
                    .await?
                    .delete(routine, within)
                    .await,
            )
        })
        .await
        .expect("delete")
    };
    use patterm_server::routines::{Problem, Within};
    match delete("routine_moved", Within::Project("project_b")).await {
        Err(Problem::Refused(message)) => {
            assert!(message.contains("runs from another project"), "{message}")
        }
        other => panic!(
            "a project's caller deleted a moved routine: {:?}",
            other.is_ok()
        ),
    }
    assert_eq!(runs_in("project_a").await, 1);
    assert!(
        delete("routine_home", Within::Project("project_b"))
            .await
            .is_ok()
    );
    assert!(delete("routine_moved", Within::Workspace).await.is_ok());
    assert_eq!(runs_in("project_a").await, 0);

    // Two saves that each would take a project's last pending one-off
    // place: only one does, whether it creates one or turns one back on.
    let soon = "2027-01-01T00:00:00.000Z";
    let pending: String = (0..19)
        .map(|n| routine_row(&format!("routine_once_{n}"), "project_a", Some(soon), true))
        .collect();
    app.scope(async || {
        run_sql(&format!(
            "{pending}{}{}",
            routine_row("routine_paused_1", "project_a", Some(soon), false),
            routine_row("routine_paused_2", "project_a", Some(soon), false),
        ))
        .await
    })
    .await
    .expect("pending one-offs");
    let run_at =
        (laravel::time::Timestamp::now() + std::time::Duration::from_secs(3600)).to_string();
    let one_off = || {
        send(
            "POST",
            "/api/routines".into(),
            json!({ "name": "Once", "project_id": "project_a", "run_at": run_at }),
        )
    };
    let (first, second) = tokio::join!(one_off(), one_off());
    let mut statuses = [first.status().as_u16(), second.status().as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 422]);
    let created = if first.status() == 200 { first } else { second };
    let created: serde_json::Value = created.json();
    let created = created["routine_id"].as_str().expect("id").to_owned();
    send("DELETE", format!("/api/routines/{created}"), json!({}))
        .await
        .assert_ok();
    let resume = |routine: &str| {
        send(
            "PUT",
            format!("/api/routines/{routine}"),
            json!({ "enabled": true, "run_at": run_at }),
        )
    };
    let (first, second) = tokio::join!(resume("routine_paused_1"), resume("routine_paused_2"));
    let mut statuses = [first.status().as_u16(), second.status().as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 422]);
    let waiting: i64 = app
        .scope(async || {
            laravel::db::connection(patterm_server::database::APP_READ)?
                .query(
                    "select count(*) from routines where project_id = 'project_a' and run_at is not null
                     and enabled = 1 and next_run_at is not null",
                )
                .scalar::<i64>()
                .await
        })
        .await
        .expect("pending")
        .unwrap_or(0);
    assert_eq!(waiting, 20);
    app.scope(async || run_sql("delete from routines where project_id = 'project_a'").await)
        .await
        .expect("cleared");

    send("DELETE", format!("/api/routines/{routine}"), json!({}))
        .await
        .assert_ok()
        .assert_exact_json(json!({ "ok": true }));
    send("DELETE", format!("/api/routines/{routine}"), json!({}))
        .await
        .assert_status(404);
    get("/api/routines")
        .await
        .assert_ok()
        .assert_exact_json(json!({ "routines": [] }));
}

/// Settings › Bots and the client's bot reads: the assistant always leads
/// the list, and a saved bot's state follows its settings.
#[tokio::test]
async fn bots_round_trip() {
    let server = server(None).await;
    let app = &server.app;
    let get = |path: &str| app.get(path).header("host", HOST);
    let put = |body: serde_json::Value| {
        app.put("/api/settings/bots")
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(&body)
    };

    let overview: serde_json::Value = get("/api/settings/bots").await.json();
    assert_eq!(overview["bots"][0]["id"], json!("assistant"));
    assert_eq!(overview["bots"][0]["purview"], json!({ "kind": "all" }));
    assert_eq!(overview["voices"].as_array().map(Vec::len), Some(9));
    assert_eq!(overview["remote"], json!([]));
    assert_eq!(overview["states"][0]["bot_id"], json!("assistant"));
    app.post("/api/bots/voice/start")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({"bot_id": "assistant", "transport": "websocket"}))
        .await
        .assert_status(422);

    let initial_revision = overview["revision"].clone();
    let initial_bots = overview["bots"].clone();
    let raw = app
        .scope(async || patterm_server::settings::read_raw("bots.v1").await)
        .await
        .expect("read bot settings")
        .expect("migrated bot settings");
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(raw.as_bytes());
    let stored_revision: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(initial_revision, json!(stored_revision));

    put(json!({ "bots": "everyone" })).await.assert_status(422);

    // Leaving the assistant out keeps it.
    let saved: serde_json::Value = put(json!({
        "bots": [{
            "id": "helper", "name": "Helper", "enabled": false, "harness": "codex",
            "avatar": { "kind": "emoji", "emoji": "🦊", "look": {
                "color": "graphite", "shape": "circle", "finish": "soft", "marking": "none", "eyes": "sparkle",
                "mouth": "smile", "cheeks": false, "hat": "none", "accent": "violet", "idle": "blink",
            } },
        }],
        "userName": "Sam",
        "revision": initial_revision,
    }))
    .await
    .json();
    let ids: Vec<&str> = saved["bots"]
        .as_array()
        .expect("bots")
        .iter()
        .filter_map(|bot| bot["id"].as_str())
        .collect();
    assert_eq!(ids, ["assistant", "helper"]);
    assert_eq!(saved["userName"], json!("Sam"));

    // A save sends only what it changes: the name alone keeps the bots,
    // and the list alone keeps the name.
    let renamed: serde_json::Value = put(json!({ "userName": "Alex" })).await.json();
    assert_eq!(renamed["bots"].as_array().map(Vec::len), Some(2));
    assert_eq!(renamed["userName"], json!("Alex"));
    let revision = renamed["revision"].as_str().expect("revision").to_owned();
    let overview: serde_json::Value = get("/api/settings/bots").await.json();
    assert_eq!(overview["revision"], json!(revision));

    // A list saved over one that changed since it was read is refused.
    put(json!({ "bots": initial_bots, "revision": initial_revision }))
        .await
        .assert_status(409);
    // So is a bot the kept assistant's name would clash with.
    let mut clash = saved["bots"][1].clone();
    clash["id"] = json!("other");
    clash["name"] = json!("assistant");
    put(json!({ "bots": [clash] })).await.assert_status(422);
    let cleared: serde_json::Value = put(json!({ "bots": [], "revision": revision }))
        .await
        .json();
    assert_eq!(cleared["bots"].as_array().map(Vec::len), Some(1));
    assert_eq!(cleared["userName"], json!("Alex"));
    put(json!({ "bots": [saved["bots"][1].clone()] }))
        .await
        .assert_ok();

    let states: serde_json::Value = get("/api/bots/state").await.json();
    assert_eq!(states["bots"].as_array().map(Vec::len), Some(2));
    get("/api/bots/helper/state")
        .await
        .assert_exact_json(json!({
            "bot_id": "helper",
            "enabled": false,
            "process_id": null,
            "voice": { "available": false, "active": false },
            "focus": { "enabled": false, "since": null, "pending": 0, "allowed": false },
        }));
}

/// Direct assistant holds are internal: the caller/process/project tuple is
/// re-read in the writer, the row and its non-counted mark commit together,
/// no body enters the event, and active report timers are untouched.
#[tokio::test]
async fn focus_direct_hold_records_provenance_without_counting_or_timers() {
    use patterm_protocol::timers::{TimerKind, TimerStatus};
    use patterm_server::bots::inbox;
    use patterm_server::mcp::Caller;
    use patterm_server::timers::{ReportWatch, Timers};

    let server = server(None).await;
    server
        .app
        .scope(async || {
            run_sql(
                "insert into projects (id, name, path, created_at, updated_at, kind) values
                   ('project_sender', 'Sender', '/tmp/sender', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
                   ('project_assistant', 'Assistant', '/tmp/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant');
                 insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
                   ('process_sender', 'project_sender', 'agent', 'Sender', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z'),
                   ('process_assistant', 'project_assistant', 'agent', 'Assistant', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, mcp_identity) values
                   ('session_sender', 'project_sender', 'process_sender', 'codex', 'child', null, '2026-12-01T00:00:00.000Z', 'identity_sender'),
                   ('session_assistant', 'project_assistant', 'process_assistant', 'codex', 'assistant', 'assistant', '2026-12-01T00:00:00.000Z', 'identity_assistant')",
            )
            .await?;
            let sender = Caller::resolve("identity_sender").await?;
            assert_eq!(sender.project_id, "project_sender");

            // Focus off and no backlog: the direct lane does not hold, so
            // public send_message's ordinary path is unchanged.
            assert!(inbox::hold_direct(&sender, "assistant", "ordinary").await?.is_none());
            let rows: i64 = laravel::db::connection(database::APP_READ)?
                .query("select count(*) from assistant_inbox")
                .scalar()
                .await?
                .unwrap_or(0);
            assert_eq!(rows, 0);

            // A capability change with no backlog also does not hold.
            set_assistant_focus_capability(false).await?;
            inbox::set_focus("assistant", true).await?;
            assert!(inbox::hold_direct(&sender, "assistant", "no capability").await?.is_none());
            set_assistant_focus_capability(true).await?;
            inbox::set_focus("assistant", true).await?;

            let timers = server.app.resolve::<Timers>().await;
            timers.activate();
            let (any, _) = timers
                .set_report(
                    TimerKind::ReportAny,
                    ReportWatch {
                        project_id: "project_sender",
                        processes: vec!["process_sender".to_owned()],
                    },
                    Some("process_assistant".to_owned()),
                    "callback any".to_owned(),
                    None,
                    None,
                )
                .await?;
            let (all, _) = timers
                .set_report(
                    TimerKind::ReportAll,
                    ReportWatch {
                        project_id: "project_sender",
                        processes: vec!["process_sender".to_owned()],
                    },
                    Some("process_assistant".to_owned()),
                    "callback all".to_owned(),
                    None,
                    None,
                )
                .await?;

            let held = inbox::hold_direct(&sender, "assistant", "held body").await?.expect("held");
            let row: (String, String, Option<String>, String) =
                laravel::db::connection(database::APP_READ)?
                    .query(
                        "select source_scope, title, source_process_id, body from assistant_inbox
                         where id = ?",
                    )
                    .bind(&held.item_id)
                    .select_one_as()
                    .await?
                    .expect("held row");
            assert_eq!(row.0, "project:project_sender");
            assert_eq!(row.1, "Message from Sender / Sender");
            assert_eq!(row.2.as_deref(), Some("process_sender"));
            assert_eq!(row.3, "held body");

            let event: (Option<String>, Option<String>, Option<String>, String) =
                laravel::db::connection(database::APP_READ)?
                    .query(
                        "select project_id, session_id, process_id, metadata from timeline_events
                         where id = ?",
                    )
                    .bind(&held.event_id)
                    .select_one_as()
                    .await?
                    .expect("held event");
            assert_eq!(event.0.as_deref(), Some("project_sender"));
            assert_eq!(event.1.as_deref(), Some("session_sender"));
            assert_eq!(event.2.as_deref(), Some("process_sender"));
            let metadata: serde_json::Value = serde_json::from_str(&event.3)?;
            assert_eq!(metadata["hold_id"], json!(held.item_id));
            assert_eq!(metadata["to_process_id"], json!("process_assistant"));
            assert_eq!(metadata["to_session_id"], json!("session_assistant"));
            assert!(metadata.get("body").is_none(), "{metadata}");
            assert!(!event.3.contains("held body"));

            let sent: Option<String> = laravel::db::connection(database::APP_READ)?
                .query(
                    "select id from timeline_events
                     where event_type = 'message.sent' and process_id = 'process_sender'
                     limit 1",
                )
                .scalar()
                .await?;
            assert!(sent.is_none(), "a held message is not counted as sent");

            // The active evaluator sees neither timer satisfied by the held
            // mark, and both keep their pending ownership.
            let taken = timers
                .take_report_callbacks("process_assistant", None)
                .await?;
            assert!(taken.texts.is_empty(), "{:?}", taken.texts);
            for timer in [&any, &all] {
                let found = timers
                    .list()
                    .into_iter()
                    .find(|held| held.id == timer.id)
                    .expect("timer still pending");
                assert_eq!(found.status, TimerStatus::Pending);
                assert_eq!(found.owner_process_id.as_deref(), Some("process_assistant"));
            }

            // A backlog keeps holding after Focus ends, and binds the
            // assistant route current at insert time.
            inbox::set_focus("assistant", false).await?;
            run_sql(
                "insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
                   ('process_assistant_two', 'project_assistant', 'agent', 'Assistant Two', 'running', 'idle', '2026-12-01T00:01:00.000Z', '2026-12-01T00:01:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at) values
                   ('session_assistant_two', 'project_assistant', 'process_assistant_two', 'codex', 'assistant', 'assistant', '2026-12-01T00:01:00.000Z')",
            )
            .await?;
            let second = inbox::hold_direct(&sender, "assistant", "backlog body")
                .await?
                .expect("backlog hold");
            let second_event: (String, String) = laravel::db::connection(database::APP_READ)?
                .query(
                    "select json_extract(metadata, '$.to_process_id'),
                       json_extract(metadata, '$.to_session_id')
                     from timeline_events where id = ?",
                )
                .bind(&second.event_id)
                .select_one_as()
                .await?
                .expect("backlog event");
            assert_eq!(second_event.0, "process_assistant_two");
            assert_eq!(second_event.1, "session_assistant_two");
            Ok::<_, laravel::Error>(())
        })
        .await
        .expect("direct hold");
}

/// A failed mark insert rolls the held row back; invalid, moved and revoked
/// callers/projects fail closed with no row.
#[tokio::test]
async fn focus_direct_hold_rolls_back_and_rejects_stale_provenance() {
    use patterm_server::bots::inbox;
    use patterm_server::mcp::Caller;

    let server = server(None).await;
    server
        .app
        .scope(async || {
            run_sql(
                "insert into projects (id, name, path, created_at, updated_at, kind) values
                   ('project_sender', 'Sender', '/tmp/sender', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
                   ('project_assistant', 'Assistant', '/tmp/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant');
                 insert into processes (id, project_id, kind, name, status, activity, created_at, updated_at) values
                   ('process_sender', 'project_sender', 'agent', 'Sender', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z'),
                   ('process_assistant', 'project_assistant', 'agent', 'Assistant', 'running', 'idle', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, mcp_identity) values
                   ('session_sender', 'project_sender', 'process_sender', 'codex', 'child', null, '2026-12-01T00:00:00.000Z', 'identity_sender'),
                   ('session_assistant', 'project_assistant', 'process_assistant', 'codex', 'assistant', 'assistant', '2026-12-01T00:00:00.000Z', 'identity_assistant')",
            )
            .await?;
            inbox::set_focus("assistant", true).await?;
            let sender = Caller::resolve("identity_sender").await?;
            laravel::db::connection(database::APP)?
                .query(
                    "create trigger fail_message_held before insert on timeline_events
                     when new.event_type = 'message.held'
                     begin select raise(abort, 'held mark refused'); end",
                )
                .statement()
                .await?;
            assert!(inbox::hold_direct(&sender, "assistant", "rolled back").await.is_err());
            let rows: i64 = laravel::db::connection(database::APP_READ)?
                .query("select count(*) from assistant_inbox")
                .scalar()
                .await?
                .unwrap_or(0);
            assert_eq!(rows, 0, "the row and mark roll back together");
            laravel::db::connection(database::APP)?
                .query("drop trigger fail_message_held")
                .statement()
                .await?;

            let mut wrong_project = sender.clone();
            wrong_project.project_id = "project_missing".to_owned();
            assert!(inbox::hold_direct(&wrong_project, "assistant", "wrong project").await.is_err());
            let mut moved = sender.clone();
            moved.process_id = Some("process_old".to_owned());
            assert!(inbox::hold_direct(&moved, "assistant", "moved process").await.is_err());
            let mut processless = sender.clone();
            processless.process_id = None;
            assert!(inbox::hold_direct(&processless, "assistant", "no process").await.is_err());
            let mut remote = sender.clone();
            remote.process_id = Some("workstation:process_9".to_owned());
            assert!(inbox::hold_direct(&remote, "assistant", "remote").await.is_err());
            let mut self_message = sender.clone();
            self_message.session_id = "session_assistant".to_owned();
            self_message.process_id = Some("process_assistant".to_owned());
            self_message.project_id = "project_assistant".to_owned();
            assert!(inbox::hold_direct(&self_message, "assistant", "self").await.is_err());

            run_sql("delete from projects where id = 'project_sender'").await?;
            assert!(inbox::hold_direct(&sender, "assistant", "revoked").await.is_err());
            let rows: i64 = laravel::db::connection(database::APP_READ)?
                .query("select count(*) from assistant_inbox")
                .scalar()
                .await?
                .unwrap_or(0);
            assert_eq!(rows, 0);
            Ok::<_, laravel::Error>(())
        })
        .await
        .expect("rollback and provenance");
}

/// The assistant's message path refuses before any native work while Focus
/// is active or the message is outside its limits; stay_quiet records its
/// mark and resolves only its own finished notice.
#[tokio::test]
async fn assistant_messages_and_stay_quiet_stop_before_native_work() {
    let server = server_with(PORT, None, None).await;
    let root = server._data.path().join("fixture");
    let root = root.to_str().expect("UTF-8 path").to_owned();
    let socket = server._data.path().join("mcp-assistant.sock");
    let tools = server.app.resolve::<patterm_server::mcp::Tools>().await;
    let _mcp = server
        .app
        .scope(async || {
            run_sql(&mcp_fixture(&root)).await?;
            run_sql(&format!(
                "insert into projects (id, name, path, created_at, updated_at, kind) values
                   ('project_assistant', 'Assistant', '{root}/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant');
                 insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, created_at, updated_at) values
                   ('process_assistant', 'project_assistant', null, 'agent', 'Assistant', 'running', '{root}/assistant', '2026-12-01T01:00:00.000Z', '2026-12-01T01:00:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, cwd, mcp_identity, display_name) values
                   ('session_assistant', 'project_assistant', 'process_assistant', 'codex', 'assistant', 'assistant', '2026-12-01T01:00:00.000Z', '{root}/assistant', 'identity-assistant', 'Assistant');
                 insert into settings (key, value, updated_at) values
                   ('bot.focus.v1:assistant', '{{\"enabled\":true}}', '2026-12-01T01:00:00.000Z');"
            ))
            .await?;
            Ok::<_, laravel::Error>(patterm_server::mcp::McpSocket::start(
                &socket,
                patterm_server::mcp::Tools::clone(&tools),
            ))
        })
        .await
        .expect("fixture")
        .expect("MCP socket");

    let send = |message: &str, identity: &'static str| {
        let message = message.to_owned();
        let request = json!({
            "tool": "send_message",
            "identity": identity,
            "args": { "target_process_id": "assistant", "message": message },
        });
        let socket = socket.clone();
        async move { mcp_request(&socket, &request).await }
    };

    // Focus is already on, so a direct message is held in the inbox before
    // rate, timer or native work.
    let held = send("hello", "identity-orch").await;
    assert_eq!(held["result"]["delivery"], json!("queued"));
    assert_eq!(
        held["result"]["detail"],
        json!(
            "The assistant is in Focus mode. Your message is held and reaches it when focus ends; do not resend it."
        )
    );

    // A local process written with this host's own prefix is normalised
    // before the assistant/bot lookup, so it reaches the same hold.
    let host = server
        .app
        .scope(async || patterm_server::pairing::hosts::identity().await)
        .await
        .expect("host identity")
        .name;
    let held = mcp_request(
        &socket,
        &json!({
            "tool": "send_message",
            "identity": "identity-orch",
            "args": {
                "target_process_id": format!("{host}:process_assistant"),
                "message": "hello",
            },
        }),
    )
    .await;
    assert_eq!(held["result"]["delivery"], json!("queued"));
    let queued: i64 = server
        .app
        .scope(async || {
            laravel::db::connection(database::APP_READ)?
                .query("select count(*) from assistant_inbox where bot_id = 'assistant' and delivered_at is null")
                .scalar()
                .await
        })
        .await
        .expect("inbox count")
        .unwrap_or(0);
    assert_eq!(queued, 2);

    server
        .app
        .scope(async || {
            run_sql("delete from settings where key = 'bot.focus.v1:assistant'").await?;
            Ok::<_, laravel::Error>(())
        })
        .await
        .expect("clear focus");
    let too_long = "x".repeat(8 * 1024 + 1);
    let refused = send(&too_long, "identity-orch").await;
    assert_eq!(
        refused["error"],
        json!(
            "send_message: messages to the assistant are limited to 8 KB; put details in a scratchpad and link it"
        )
    );

    // The assistant cannot message itself.
    let refused = send("hello", "identity-assistant").await;
    assert_eq!(
        refused["error"],
        json!("send_message: the assistant cannot message itself")
    );

    server
        .app
        .scope(async || {
            run_sql(
                "update processes set turn_started_at = '2026-12-01T01:30:00.000Z' where id = 'process_10';
                 insert into notifications
                   (id, project_id, process_id, source, kind, urgency, delivery, audience, title,
                    body, created_at, updated_at, dedupe_key)
                 values
                   ('notification_quiet', 'project_alpha', 'process_10', 'integrated', 'turn_finished',
                    'normal', 'in_app', 'user', 'Finished its turn', '',
                    '2026-12-01T01:40:00.000Z', '2026-12-01T01:40:00.000Z',
                    'integrated:turn_finished')",
            )
            .await?;
            Ok::<_, laravel::Error>(())
        })
        .await
        .expect("notification");

    let quiet = mcp_request(
        &socket,
        &json!({ "tool": "stay_quiet", "identity": "identity-orch", "args": { "reason": "nothing to add" } }),
    )
    .await;
    assert_eq!(quiet["result"], json!({ "ok": true, "quiet": true }));
    let (resolved, marked): (Option<String>, Option<String>) = server
        .app
        .scope(async || {
            let resolved = laravel::db::connection(database::APP)?
                .query("select resolved_at from notifications where id = 'notification_quiet'")
                .scalar()
                .await?;
            let marked = laravel::db::connection(database::APP)?
                .query("select metadata from timeline_events where event_type = 'bot.stayed_quiet' and process_id = 'process_10' order by created_at desc limit 1")
                .scalar()
                .await?;
            Ok::<_, laravel::Error>((resolved, marked))
        })
        .await
        .expect("quiet effects");
    assert!(resolved.is_some(), "the turn's notice was resolved");
    assert_eq!(marked.as_deref(), Some(r#"{"reason":"nothing to add"}"#));
}

/// Held prompts follow only an acknowledged replacement of the same native
/// thread, and never a distinct thread or a session the host hasn't
/// acknowledged.
#[tokio::test]
async fn held_prompts_follow_only_the_acknowledged_same_thread() {
    let server = server(None).await;
    let root = server._data.path().join("held");
    let root = root.to_str().expect("UTF-8 path").to_owned();
    server
        .app
        .scope(async || {
            run_sql(&format!(
                "insert into projects (id, name, path, created_at, updated_at, kind) values
                   ('project_held', 'Held', '{root}', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant');
                 insert into processes (id, project_id, parent_process_id, kind, name, status, cwd, created_at, updated_at) values
                   ('p_old', 'project_held', null, 'agent', 'Old', 'exited', '{root}', '2026-12-01T01:00:00.000Z', '2026-12-01T01:00:00.000Z'),
                   ('p_new', 'project_held', null, 'agent', 'New', 'running', '{root}', '2026-12-01T02:00:00.000Z', '2026-12-01T02:00:00.000Z'),
                   ('p_dist', 'project_held', null, 'agent', 'Distinct', 'exited', '{root}', '2026-12-01T01:00:00.000Z', '2026-12-01T01:00:00.000Z'),
                   ('p_pre', 'project_held', null, 'agent', 'Prestart', 'running', '{root}', '2026-12-01T03:00:00.000Z', '2026-12-01T03:00:00.000Z'),
                   ('p_old_pre', 'project_held', null, 'agent', 'Old prestart', 'exited', '{root}', '2026-12-01T01:00:00.000Z', '2026-12-01T01:00:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, interface_mode, session_role, bot_id,
                   started_at, cwd, resume_id, exited_at, runtime_state) values
                   ('s_old', 'project_held', 'p_old', 'codex', 'integrated', 'assistant', 'assistant',
                    '2026-12-01T01:00:00.000Z', '{root}', 'thread_a', '2026-12-01T01:10:00.000Z', '{{\"hostKind\":\"harness\"}}'),
                   ('s_new', 'project_held', 'p_new', 'codex', 'integrated', 'assistant', 'assistant',
                    '2026-12-01T02:00:00.000Z', '{root}', 'thread_a', null, '{{\"hostKind\":\"harness\"}}'),
                   ('s_dist', 'project_held', 'p_dist', 'codex', 'integrated', 'assistant', 'assistant',
                    '2026-12-01T01:00:00.000Z', '{root}', 'thread_b', '2026-12-01T01:10:00.000Z', '{{\"hostKind\":\"harness\"}}'),
                   ('s_pre', 'project_held', 'p_pre', 'codex', 'integrated', 'assistant', 'assistant',
                    '2026-12-01T03:00:00.000Z', '{root}', 'thread_c', null, '{{}}'),
                   ('s_old_pre', 'project_held', 'p_old_pre', 'codex', 'integrated', 'assistant', 'assistant',
                    '2026-12-01T01:00:00.000Z', '{root}', 'thread_c', '2026-12-01T01:10:00.000Z', '{{\"hostKind\":\"harness\"}}');
                 insert into integrated_held_prompts
                   (process_id, message_id, payload, payload_hash, turn_kind, state, created_at) values
                   ('p_old', 'msg_held', '{{\"text\":\"held\"}}', 'h1', 'review', 'held', '2026-12-01T01:05:00.000Z'),
                   ('p_dist', 'msg_dist', '{{\"text\":\"distinct\"}}', 'h2', 'review', 'held', '2026-12-01T01:05:00.000Z'),
                   ('p_old_pre', 'msg_pre', '{{\"text\":\"prestart\"}}', 'h3', 'review', 'held', '2026-12-01T01:05:00.000Z');
                 insert into integrated_submissions
                   (process_id, message_id, payload_hash, state, created_at) values
                   ('p_old', 'msg_held', 'h1', 'accepted', '2026-12-01T01:05:00.000Z');"
            ))
            .await?;
            Ok::<_, laravel::Error>(())
        })
        .await
        .expect("fixture");
    let agents = server.app.resolve::<patterm_server::agents::Agents>().await;
    server
        .app
        .scope(async || {
            agents.adopt_held("s_new", "p_new").await?;
            agents.adopt_held("s_pre", "p_pre").await?;
            Ok::<_, laravel::Error>(())
        })
        .await
        .expect("adopt");
    let owners: Vec<(String, String)> = server
        .app
        .scope(async || {
            laravel::db::connection(database::APP_READ)?
                .query(
                    "select message_id, process_id from integrated_held_prompts
                     where message_id in ('msg_held', 'msg_dist', 'msg_pre') order by message_id",
                )
                .select_as()
                .await
        })
        .await
        .expect("held owners");
    assert_eq!(
        owners,
        vec![
            ("msg_dist".to_owned(), "p_dist".to_owned()),
            ("msg_held".to_owned(), "p_new".to_owned()),
            ("msg_pre".to_owned(), "p_old_pre".to_owned()),
        ]
    );
    let submission_owner: Option<String> = server
        .app
        .scope(async || {
            laravel::db::connection(database::APP_READ)?
                .query(
                    "select process_id from integrated_submissions where message_id = 'msg_held'",
                )
                .scalar()
                .await
        })
        .await
        .expect("submission owner");
    assert_eq!(submission_owner.as_deref(), Some("p_new"));
}

async fn save_helper_purview(project_ids: &[&str]) -> laravel::Result<()> {
    use patterm_protocol::bots::BotPurview;
    use patterm_server::bots::settings;

    let current = settings::read().await?;
    let assistant = current
        .bots
        .iter()
        .find(|bot| bot.id == "assistant")
        .cloned()
        .expect("the assistant is configured");
    let mut helper = current
        .bots
        .iter()
        .find(|bot| bot.id == "helper")
        .cloned()
        .unwrap_or_else(|| {
            let mut helper = assistant.clone();
            helper.id = "helper".to_owned();
            helper.name = "Helper".to_owned();
            helper
        });
    helper.enabled = true;
    helper.focus = true;
    helper.purview = BotPurview::Projects {
        project_ids: project_ids.iter().map(|id| (*id).to_owned()).collect(),
    };
    let mut bots = current.bots.clone();
    if let Some(index) = bots.iter().position(|bot| bot.id == "helper") {
        bots[index] = helper;
    } else {
        bots.push(helper);
    }
    settings::update(&json!({ "bots": bots })).await?;
    Ok(())
}

async fn set_assistant_focus_capability(enabled: bool) -> laravel::Result<()> {
    use patterm_server::bots::settings;
    let current = settings::read().await?;
    let mut value = serde_json::to_value(&current)?;
    if let Some(bots) = value["bots"].as_array_mut() {
        for bot in bots {
            if bot["id"] == json!("assistant") {
                bot["focus"] = json!(enabled);
            }
        }
    }
    settings::update(&value).await?;
    Ok(())
}

/// A configured bot narrowed from projects A+B to A loses B from the scoped
/// count, page and guarded dispatch payload after its rows are claimed.
#[tokio::test]
async fn focus_dispatch_rechecks_bot_purview_after_claim() {
    use patterm_server::bots::inbox::{self, Input, Kind};

    let server = server(None).await;
    server
        .app
        .scope(async || {
            run_sql(
                "insert into projects (id, name, path, created_at, updated_at, kind) values
                   ('project_a', 'A', '/tmp/a', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
                   ('project_b', 'B', '/tmp/b', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace');
                 insert into processes (id, project_id, kind, name, status, created_at, updated_at) values
                   ('process_helper', 'project_a', 'agent', 'Helper', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, runtime_state) values
                   ('session_helper', 'project_a', 'process_helper', 'codex', 'bot', 'helper', '2026-12-01T00:00:00.000Z', '{\"hostKind\":\"harness\"}')",
            )
            .await?;
            save_helper_purview(&["project_a", "project_b"]).await?;
            inbox::set_focus("helper", true).await?;
            let item = |scope: &str, body: &str| Input {
                kind: Kind::AgentMessage,
                source_process_id: None,
                source_scope: scope.to_owned(),
                source_scopes: Vec::new(),
                title: String::new(),
                body: body.to_owned(),
                dedupe_key: Some(body.to_owned()),
            };
            assert!(
                inbox::hold_for("helper", item("project:project_a", "project A body")).await?
            );
            assert!(
                inbox::hold_for("helper", item("project:project_b", "project B body")).await?
            );
            let claim = inbox::claim("helper").await?.expect("claim");
            let target = inbox::Target {
                process_id: "process_helper".to_owned(),
                session_id: "session_helper".to_owned(),
            };
            save_helper_purview(&["project_a"]).await?;
            inbox::set_focus("helper", false).await?;

            let listed = inbox::list("helper", None, 20, 0).await?;
            assert_eq!(listed.total, 1);
            assert_eq!(listed.items[0].source_scope.as_deref(), Some("project:project_a"));
            let paged = inbox::list("helper", None, 1, 1).await?;
            assert_eq!(paged.total, 1);
            assert!(paged.items.is_empty());
            let count_only = inbox::list("helper", None, 0, 0).await?;
            assert_eq!(count_only.total, 1);
            assert!(count_only.items.is_empty());

            let payload = inbox::begin_dispatch("helper", &target, &claim.digest_id)
                .await?
                .expect("dispatch payload");
            assert_eq!(payload.session_id, "session_helper");
            assert_eq!(payload.items.len(), 1);
            assert_eq!(payload.items[0].source_scope.as_deref(), Some("project:project_a"));
            assert_eq!(payload.items[0].body, "project A body");
            Ok::<_, laravel::Error>(())
        })
        .await
        .expect("purview narrowing");
}

/// A capability revocation after the consent read cannot admit an empty
/// backlog, while an existing backlog still holds as the intentional
/// exception.
#[tokio::test]
async fn focus_hold_rechecks_capability_in_the_writer() {
    use patterm_server::bots::inbox::{self, Input, Kind};

    let server = server(None).await;
    server
        .app
        .scope(async || {
            run_sql(
                "insert into projects (id, name, path, created_at, updated_at, kind) values
                   ('project_a', 'A', '/tmp/a', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace')",
            )
            .await?;
            let item = |body: &str, key: &str| Input {
                kind: Kind::AgentMessage,
                source_process_id: None,
                source_scope: "project:project_a".to_owned(),
                source_scopes: Vec::new(),
                title: String::new(),
                body: body.to_owned(),
                dedupe_key: Some(key.to_owned()),
            };
            inbox::set_focus("assistant", true).await?;
            assert!(inbox::hold_for("assistant", item("first", "first")).await?);
            set_assistant_focus_capability(false).await?;
            assert!(
                inbox::hold_for("assistant", item("backlog", "backlog")).await?,
                "an existing backlog is the intentional exception"
            );
            let claim = inbox::claim("assistant").await?.expect("claim");
            inbox::confirm("assistant", &claim.digest_id, inbox::Delivery::Delivered).await?;
            assert!(
                !inbox::hold_for("assistant", item("empty", "empty")).await?,
                "an empty backlog with capability revoked does not admit"
            );
            set_assistant_focus_capability(true).await?;
            assert!(inbox::hold_for("assistant", item("allowed", "allowed")).await?);
            Ok::<_, laravel::Error>(())
        })
        .await
        .expect("capability guard");
}

/// Focus controls are limited to the owner and the bot itself, require the
/// bot's capability when enabling, still allow turning off after a
/// capability change, and stay unexposed in this gated pin.
#[tokio::test]
async fn focus_control_requires_owner_or_self_and_capability() {
    use patterm_server::bots::inbox::{self, FocusAuthority};

    let server = server(None).await;
    server
        .app
        .scope(async || {
            set_assistant_focus_capability(false).await?;
            assert!(
                inbox::set_focus_as("assistant", true, FocusAuthority::Owner)
                    .await
                    .is_err(),
                "enabling needs the bot's Focus capability"
            );
            assert!(!inbox::focus("assistant").await?.enabled);

            set_assistant_focus_capability(true).await?;
            assert!(
                inbox::set_focus_as("assistant", true, FocusAuthority::Owner)
                    .await?
                    .enabled
            );
            assert!(
                !inbox::set_focus_as("assistant", false, FocusAuthority::Assistant("assistant"))
                    .await?
                    .enabled
            );
            assert!(
                inbox::set_focus_as("assistant", true, FocusAuthority::Bot("helper"))
                    .await
                    .is_err(),
                "a different bot cannot change the assistant"
            );

            save_helper_purview(&["project_a"]).await?;
            assert!(
                inbox::set_focus_as("helper", true, FocusAuthority::Assistant("assistant"))
                    .await
                    .is_err(),
                "the assistant is not the owner of another bot"
            );
            assert!(
                inbox::set_focus_as("helper", true, FocusAuthority::Bot("helper"))
                    .await?
                    .enabled
            );
            assert!(
                !inbox::set_focus_as("helper", false, FocusAuthority::Owner)
                    .await?
                    .enabled
            );

            inbox::set_focus_as("assistant", true, FocusAuthority::Owner).await?;
            set_assistant_focus_capability(false).await?;
            assert!(
                !inbox::set_focus_as("assistant", false, FocusAuthority::Owner)
                    .await?
                    .enabled,
                "turning off is allowed after capability is revoked"
            );
            Ok::<_, laravel::Error>(())
        })
        .await
        .expect("Focus controls");
}

/// An empty string is a valid pending dedupe key, so recovery must fold a
/// newer repeat under it rather than trip the pending unique index.
#[tokio::test]
async fn focus_inbox_empty_dedupe_key_recovers() {
    use patterm_server::bots::inbox::{self, Input, Kind};

    let server = server(None).await;
    server
        .app
        .scope(async || {
            run_sql(
                "insert into projects (id, name, path, created_at, updated_at, kind) values
                   ('project_a', 'A', '/tmp/a', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace')",
            )
            .await?;
            inbox::set_focus("assistant", true).await?;
            let item = |body: &str| Input {
                kind: Kind::AgentMessage,
                source_process_id: None,
                source_scope: "project:project_a".to_owned(),
                source_scopes: Vec::new(),
                title: String::new(),
                body: body.to_owned(),
                dedupe_key: Some(String::new()),
            };
            assert!(inbox::hold_for("assistant", item("old")).await?);
            inbox::claim("assistant").await?.expect("claim");
            assert!(inbox::hold_for("assistant", item("newer")).await?);
            let recovered = inbox::recover().await?;
            assert_eq!(recovered.released, 1);
            let waiting = inbox::list("assistant", None, 20, 0).await?;
            assert_eq!(waiting.total, 1);
            assert_eq!(waiting.items[0].occurrences, 2);
            assert_eq!(waiting.items[0].body, "newer");
            assert!(waiting.items[0].digest_id.is_none());
            Ok::<_, laravel::Error>(())
        })
        .await
        .expect("empty dedupe recovery");
}

/// The Focus inbox keeps scope with each item, dedupes only within one
/// scope, releases a pre-dispatch claim, and settles an interrupted dispatch
/// as uncertain rather than sending it again.
#[tokio::test]
async fn focus_inbox_state_claims_and_recovery() {
    use patterm_server::bots::inbox::{self, Delivery, Input, Kind};

    let server = server(None).await;
    server
        .app
        .scope(async || {
            run_sql(
                "insert into projects (id, name, path, created_at, updated_at, kind) values
                   ('project_a', 'A', '/tmp/a', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
                   ('project_b', 'B', '/tmp/b', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
                   ('project_c', 'C', '/tmp/c', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace'),
                   ('project_assistant', 'Assistant', '/tmp/assistant', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'assistant');
                 insert into processes (id, project_id, kind, name, status, created_at, updated_at) values
                   ('process_assistant', 'project_assistant', 'agent', 'Assistant', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, runtime_state) values
                   ('session_assistant', 'project_assistant', 'process_assistant', 'codex', 'assistant', 'assistant', '2026-12-01T00:00:00.000Z', '{\"hostKind\":\"harness\"}')",
            )
            .await?;
            let target = inbox::Target {
                process_id: "process_assistant".to_owned(),
                session_id: "session_assistant".to_owned(),
            };
            let raw = || async {
                let count: Option<i64> = laravel::db::connection(database::APP_READ)?
                    .query(
                        "select count(*) from assistant_inbox
                         where bot_id = 'assistant' and delivered_at is null",
                    )
                    .scalar()
                    .await?;
                Ok::<_, laravel::Error>(count.unwrap_or(0))
            };
            assert!(!inbox::focus("assistant").await?.enabled);
            inbox::set_focus("assistant", true).await?;
            assert!(inbox::focus("assistant").await?.enabled);

            let item = |scope: &str, body: &str, key: &str| Input {
                kind: Kind::AgentMessage,
                source_process_id: Some("process_sender".to_owned()),
                source_scope: scope.to_owned(),
                source_scopes: Vec::new(),
                title: "Message".to_owned(),
                body: body.to_owned(),
                dedupe_key: Some(key.to_owned()),
            };
            assert!(
                inbox::hold_for("assistant", item("project:project_a", "first", "shared")).await?
            );
            assert!(
                inbox::hold_for("assistant", item("project:project_a", "second", "shared")).await?
            );
            assert!(
                inbox::hold_for("assistant", item("project:project_b", "other", "shared")).await?
            );
            assert!(
                inbox::hold_for("assistant", item("project:project_c", "third", "third")).await?
            );
            assert!(
                inbox::hold_for("assistant", item("project:missing", "gone", "missing"))
                    .await
                    .is_err(),
                "a missing project scope fails closed"
            );
            assert_eq!(raw().await?, 3);

            // Revocation before claim drops C from the scoped count/page.
            run_sql("delete from projects where id = 'project_c'").await?;
            let listed = inbox::list("assistant", None, 20, 0).await?;
            assert_eq!(listed.total, 2);
            assert_eq!(
                listed.items[0].source_scope.as_deref(),
                Some("project:project_a")
            );
            assert_eq!(listed.items[0].occurrences, 2, "same-scope repeats coalesce");
            assert_eq!(
                listed.items[1].source_scope.as_deref(),
                Some("project:project_b")
            );
            assert_ne!(listed.items[0].id, listed.items[1].id, "scopes dedupe apart");

            let paged = inbox::list("assistant", None, 1, 1).await?;
            assert_eq!(paged.total, 2);
            assert_eq!(paged.items.len(), 1, "the page is bounded after filtering");
            assert_eq!(raw().await?, 3, "raw rows remain");

            let claim = inbox::claim("assistant").await?.expect("claim");
            assert!(!claim.digest_id.is_empty());
            // Revocation after claim: the digest page hides B, and dispatch
            // later deletes it from the same claim.
            run_sql("delete from projects where id = 'project_b'").await?;
            let revoked = inbox::list("assistant", None, 20, 0).await?;
            assert_eq!(revoked.total, 1, "only A remains in purview");
            let digest_page = inbox::list("assistant", Some(&claim.digest_id), 20, 0).await?;
            assert_eq!(digest_page.total, 1);
            assert!(
                inbox::claim("assistant").await?.is_none(),
                "one in-flight digest at a time"
            );
            // The fence is bound to this exact live session. An arbitrary
            // process, an older session, a session without the host's
            // acknowledgement, and a newer session that is not running are
            // all refused without starting the digest.
            let wrong_process = inbox::Target {
                process_id: "process_other".to_owned(),
                session_id: "session_assistant".to_owned(),
            };
            assert!(
                inbox::begin_dispatch("assistant", &wrong_process, &claim.digest_id)
                    .await?
                    .is_none()
            );
            let wrong_session = inbox::Target {
                process_id: "process_assistant".to_owned(),
                session_id: "session_other".to_owned(),
            };
            assert!(
                inbox::begin_dispatch("assistant", &wrong_session, &claim.digest_id)
                    .await?
                    .is_none()
            );
            run_sql(
                "insert into processes (id, project_id, kind, name, status, created_at, updated_at) values
                   ('process_older', 'project_assistant', 'agent', 'Older', 'running', '2026-11-01T00:00:00.000Z', '2026-11-01T00:00:00.000Z'),
                   ('process_newer', 'project_assistant', 'agent', 'Newer', 'exited', '2026-12-02T00:00:00.000Z', '2026-12-02T00:00:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, session_role, bot_id, started_at, runtime_state) values
                   ('session_older', 'project_assistant', 'process_older', 'codex', 'assistant', 'assistant', '2026-11-01T00:00:00.000Z', '{\"hostKind\":\"harness\"}'),
                   ('session_newer', 'project_assistant', 'process_newer', 'codex', 'assistant', 'assistant', '2026-12-02T00:00:00.000Z', '{\"hostKind\":\"harness\"}')",
            )
            .await?;
            let older = inbox::Target {
                process_id: "process_older".to_owned(),
                session_id: "session_older".to_owned(),
            };
            assert!(
                inbox::begin_dispatch("assistant", &older, &claim.digest_id)
                    .await?
                    .is_none(),
                "an older live session is not the current route"
            );
            run_sql(
                "update sessions set runtime_state = '{}' where id = 'session_assistant'",
            )
            .await?;
            assert!(
                inbox::begin_dispatch("assistant", &target, &claim.digest_id)
                    .await?
                    .is_none(),
                "a session without the host acknowledgement is not admitted"
            );
            run_sql(
                "update sessions set runtime_state = '{\"hostKind\":\"harness\",\"hibernatedAt\":\"2026-12-02T00:00:00.000Z\"}' where id = 'session_assistant'",
            )
            .await?;
            assert!(
                inbox::begin_dispatch("assistant", &target, &claim.digest_id)
                    .await?
                    .is_none(),
                "a still-hibernated session is not admitted"
            );
            run_sql(
                "update sessions set runtime_state = '{\"hostKind\":\"harness\"}' where id = 'session_assistant'",
            )
            .await?;
            // Focus turning on between claim and dispatch blocks admission
            // without starting the digest.
            assert!(
                inbox::begin_dispatch("assistant", &target, &claim.digest_id)
                    .await?
                    .is_none()
            );
            inbox::set_focus("assistant", false).await?;
            let digest = inbox::list("assistant", Some(&claim.digest_id), 20, 0).await?;
            assert_eq!(digest.total, 1, "the revoked row is absent from the digest page");
            assert_eq!(
                digest.items[0].source_scope.as_deref(),
                Some("project:project_a")
            );

            // A scoped repeat arrives while the old item is claimed. Recovery
            // folds it through release, and the backlog exception still
            // admits it with Focus off.
            assert!(
                inbox::hold_for("assistant", item("project:project_a", "newer", "shared")).await?
            );
            let recovered = inbox::recover().await?;
            assert_eq!(recovered.released, 3);
            assert_eq!(raw().await?, 3);
            let waiting = inbox::list("assistant", None, 20, 0).await?;
            assert_eq!(waiting.total, 1);
            assert_eq!(waiting.items[0].occurrences, 3);
            assert_eq!(waiting.items[0].body, "newer");
            assert!(waiting.items[0].digest_id.is_none());
            assert!(waiting.items[0].dispatch_started_at.is_none());
            assert!(waiting.items[0].delivery.is_none());

            let claim = inbox::claim("assistant").await?.expect("claim");
            let payload = inbox::begin_dispatch("assistant", &target, &claim.digest_id)
                .await?
                .expect("dispatch payload");
            assert_eq!(payload.session_id, "session_assistant");
            assert_eq!(payload.items.len(), 1);
            assert_eq!(
                payload.items[0].source_scope.as_deref(),
                Some("project:project_a")
            );
            assert!(payload.items[0].dispatch_started_at.is_some());
            assert!(payload.items[0].delivery.is_none());
            assert!(
                inbox::begin_dispatch("assistant", &target, &claim.digest_id)
                    .await?
                    .is_none(),
                "a second start marker is refused"
            );
            let recovered = inbox::recover().await?;
            assert_eq!(recovered.uncertain, 1);
            assert!(
                inbox::begin_dispatch("assistant", &target, &claim.digest_id)
                    .await?
                    .is_none(),
                "a settled uncertain digest is not dispatchable"
            );

            // An explicit uncertain is settled too.
            inbox::set_focus("assistant", true).await?;
            assert!(
                inbox::hold_for("assistant", item("project:project_a", "explicit", "explicit"))
                    .await?
            );
            inbox::set_focus("assistant", false).await?;
            let claim = inbox::claim("assistant").await?.expect("claim");
            assert!(
                inbox::begin_dispatch("assistant", &target, &claim.digest_id)
                    .await?
                    .is_some()
            );
            inbox::confirm("assistant", &claim.digest_id, Delivery::Uncertain).await?;
            let recovered = inbox::recover().await?;
            assert_eq!(recovered.uncertain, 0);
            assert!(
                inbox::begin_dispatch("assistant", &target, &claim.digest_id)
                    .await?
                    .is_none()
            );

            // A definitive refusal releases the claim and clears its marker.
            inbox::set_focus("assistant", true).await?;
            assert!(
                inbox::hold_for("assistant", item("project:project_a", "retry", "retry")).await?
            );
            inbox::set_focus("assistant", false).await?;
            let claim = inbox::claim("assistant").await?.expect("claim");
            assert!(
                inbox::begin_dispatch("assistant", &target, &claim.digest_id)
                    .await?
                    .is_some()
            );
            assert_eq!(inbox::release("assistant", &claim.digest_id).await?, 1);
            let claim = inbox::claim("assistant").await?.expect("reclaim");
            assert!(
                inbox::begin_dispatch("assistant", &target, &claim.digest_id)
                    .await?
                    .is_some(),
                "release cleared the dispatch marker"
            );
            inbox::release("assistant", &claim.digest_id).await?;

            inbox::set_focus("assistant", false).await?;
            assert!(!inbox::focus("assistant").await?.enabled);
            Ok::<_, laravel::Error>(())
        })
        .await
        .expect("Focus inbox");
}

/// The server's OpenCode pending-prompt table keeps ordinary tracked text
/// but never a Focus body: the host sends no tracked entry for a relayed
/// Focus prompt, and an empty list clears an older mirror.
#[tokio::test]
async fn opencode_pending_prompts_keep_only_ordinary_mirrors() {
    use patterm_server::agents::opencode;

    let server = server(None).await;
    server
        .app
        .scope(async || {
            run_sql(
                "insert into projects (id, name, path, created_at, updated_at, kind) values
                   ('project_opencode', 'OpenCode', '/tmp/opencode', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace');
                 insert into processes (id, project_id, kind, name, status, created_at, updated_at) values
                   ('process_opencode', 'project_opencode', 'agent', 'OpenCode', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, session_role, started_at, resume_id) values
                   ('session_opencode', 'project_opencode', 'process_opencode', 'opencode', 'child', '2026-12-01T00:00:00.000Z', 'native_opencode')",
            )
            .await?;
            let ordinary = json!([
                {
                    "message_id": "msg_pending",
                    "text": "ordinary pending body",
                    "files": 0,
                    "state": "pending",
                    "created_at": "2026-12-01T00:00:00.000Z",
                },
                {
                    "message_id": "msg_uncertain",
                    "text": "ordinary uncertain body",
                    "files": 1,
                    "state": "uncertain",
                    "created_at": "2026-12-01T00:00:01.000Z",
                },
            ]);
            opencode::save("session_opencode", ordinary.clone()).await?;
            let restored = opencode::tracked("native_opencode").await?;
            assert_eq!(restored.len(), 2);
            assert_eq!(restored[0].message_id, "msg_pending");
            assert_eq!(restored[0].text, "ordinary pending body");
            assert_eq!(restored[1].message_id, "msg_uncertain");
            assert_eq!(restored[1].text, "ordinary uncertain body");

            // A Focus prompt reports no tracked entry of its own, so the
            // host's saved list is the same ordinary set, not an empty
            // replacement. Saving it must keep both ordinary mirrors and
            // drop a historical leaked Focus body.
            run_sql(
                "insert into opencode_pending_prompts
                   (session_id, message_id, process_id, text, files, state, created_at)
                 values ('native_opencode', 'msg_leaked', 'process_opencode',
                   'scoped focus body', 0, 'pending', '2026-12-01T00:00:02.000Z')",
            )
            .await?;
            opencode::save("session_opencode", ordinary).await?;
            let restored = opencode::tracked("native_opencode").await?;
            assert_eq!(restored.len(), 2);
            assert_eq!(restored[0].message_id, "msg_pending");
            assert_eq!(restored[1].message_id, "msg_uncertain");
            let leaked: Option<String> = laravel::db::connection(database::APP_READ)?
                .query("select text from opencode_pending_prompts where text like '%focus%'")
                .scalar()
                .await?;
            assert!(leaked.is_none());
            Ok::<_, laravel::Error>(())
        })
        .await
        .expect("OpenCode mirrors");
}

/// Status labels as Settings and an agent's menu use them, and keyword
/// search over the timeline events they write and the sessions a rebuild
/// indexes.
#[tokio::test]
async fn status_labels_and_search_round_trip() {
    use patterm_server::status_labels::{self, Source};
    let server = server(None).await;
    let app = &server.app;
    app.scope(async || {
        let get = |path: String| app.get(&path).header("host", HOST);
        let post = |path: &'static str, body: serde_json::Value| {
            app.post(path).header("host", HOST).header("origin", ORIGIN).json(body)
        };
        let ids = |body: &serde_json::Value| -> Vec<String> {
            body["labels"]
                .as_array()
                .expect("labels")
                .iter()
                .map(|label| label["id"].as_str().expect("id").to_owned())
                .collect()
        };
        let defaults = get("/api/settings/status-labels".into()).await.assert_ok().json();
        assert_eq!(
            ids(&defaults),
            ["waiting-for-review", "waiting-on-ci", "blocked", "needs-input", "ready-to-merge"]
        );

        // Adding trims and takes an ID from the name; an ID edits.
        let added = post("/api/settings/status-labels", json!({ "id": null, "name": " Deploying! ", "color": "teal" }))
            .await
            .assert_ok()
            .json();
        assert_eq!(
            added["labels"][5],
            json!({ "id": "deploying", "name": "Deploying!", "color": "teal", "description": "", "createdBy": "user" })
        );
        post("/api/settings/status-labels", json!({ "id": null, "name": "BLOCKED", "color": "red" }))
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "message": "There is already a label called BLOCKED." }));
        post("/api/settings/status-labels", json!({ "id": "gone", "name": "Gone", "color": "red" }))
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "message": "This label was deleted." }));
        post("/api/settings/status-labels", json!({ "name": "Wrong", "color": "magenta" }))
            .await
            .assert_status(422);
        post("/api/settings/status-labels", json!({ "id": "deploying", "name": "Shipping", "color": "teal", "description": "Releasing." }))
            .await
            .assert_ok();

        laravel::db::connection(database::APP)
            .expect("writer")
            .query(laravel::db::sqlx::AssertSqlSafe(
                "insert into projects (id, name, path, created_at, updated_at, kind) values
                   ('project_alpha', 'Alpha', '/tmp/alpha', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace');
                 insert into processes (id, project_id, kind, name, status, created_at, updated_at) values
                   ('process_1', 'project_alpha', 'agent', 'Agent', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z'),
                   ('process_2', 'project_alpha', 'command', 'shell', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
                 insert into sessions (id, project_id, process_id, harness, session_role, started_at, last_title) values
                   ('session_1', 'project_alpha', 'process_1', 'codex', 'orchestrator', '2026-12-01T00:00:00.000Z', 'Refactoring the frobnicator')"
                    .to_owned(),
            ))
            .statement()
            .await
            .expect("fixture");
        let put = |path: &'static str, body: serde_json::Value| {
            app.put(path).header("host", HOST).header("origin", ORIGIN).json(body)
        };
        put("/api/processes/process_1/status-label", json!({ "label": "shipping" }))
            .await
            .assert_ok()
            .assert_exact_json(json!({ "label": { "id": "deploying", "name": "Shipping", "color": "teal" } }));
        put("/api/processes/process_2/status-label", json!({ "label": "shipping" }))
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "message": "Only an agent can have a status label" }));
        let pin = async || {
            laravel::db::connection(database::APP_READ)
                .expect("reader")
                .query("select status_label_id, status_label_set_by from processes where id = 'process_1'")
                .select_one_as::<(Option<String>, Option<String>)>()
                .await
                .expect("pin")
                .expect("row")
        };
        assert_eq!(pin().await, (Some("deploying".to_owned()), Some("user".to_owned())));

        // The owner's message clears only an agent's own label.
        status_labels::user_input("process_1").await.expect("user input");
        assert_eq!(pin().await.0.as_deref(), Some("deploying"));
        status_labels::set("process_1", Some("Blocked"), Source::Agent).await.expect("set");
        status_labels::user_input("process_1").await.expect("user input");
        assert_eq!(pin().await, (None, None));

        // Timeline events are indexed as they're written.
        let found = get("/api/search?query=Shipping&kinds=timeline".into()).await.assert_ok().json();
        assert_eq!(found["results"][0]["title"], json!("agent.status_set"));
        assert_eq!(found["results"][0]["target"], json!({ "project_id": "project_alpha", "tab": "timeline", "terminal_process_id": null }));
        assert_eq!(found["groups"]["timeline"].as_array().map(Vec::len), Some(1));
        get("/api/search?query=Shipping&limit=0".into()).await.assert_status(422);

        // Sessions written before the index existed join on a rebuild.
        let before = get("/api/search?query=frobnicator".into()).await.assert_ok().json();
        assert_eq!(before["results"], json!([]));
        patterm_server::search::rebuild_index().await.expect("rebuild");
        let after = get("/api/search?query=frobnicator&project_id=project_alpha".into()).await.assert_ok().json();
        assert_eq!(after["results"][0]["owner_id"], json!("session_1"));
        assert_eq!(after["results"][0]["target"]["terminal_process_id"], json!("process_1"));
        assert!(!patterm_server::search::ensure_index().await.expect("ensure"), "the version is current");

        // Deleting a label unpins it.
        put("/api/processes/process_1/status-label", json!({ "label": "deploying" })).await.assert_ok();
        let deleted = app
            .delete("/api/settings/status-labels/deploying")
            .header("host", HOST)
            .header("origin", ORIGIN)
            .await
            .assert_ok()
            .json();
        assert_eq!(ids(&deleted), ids(&defaults));
        assert_eq!(pin().await, (None, None));
    })
    .await;
}

#[tokio::test]
async fn agent_browsers_answer_before_they_start_and_unpack_chrome_safely() {
    let server = server(None).await;
    let app = &server.app;
    app.scope(async || {
        run_sql(
            "insert into projects (id, name, path, created_at, updated_at, kind) values
               ('project_alpha', 'Alpha', '/tmp/alpha', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z', 'workspace');
             insert into processes (id, project_id, kind, name, status, created_at, updated_at) values
               ('process_1', 'project_alpha', 'agent', 'Agent', 'running', '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z');
             insert into sessions (id, project_id, process_id, harness, session_role, started_at) values
               ('session_1', 'project_alpha', 'process_1', 'codex', 'orchestrator', '2026-12-01T00:00:00.000Z')",
        )
        .await?;
        let get = |path: &'static str| app.get(path).header("host", HOST);
        get("/api/browser/process_1/state").await.assert_ok().assert_exact_json(json!({
            "running": false,
            "headed": false,
            "version": null,
            "install": { "status": "absent" },
            "tabs": [],
            "activeTargetId": null,
            "help": null
        }));
        get("/api/browser/process_1/frame?after=7&wait_ms=0")
            .await
            .assert_ok()
            .assert_exact_json(json!({ "seq": 7, "data": null }));
        get("/api/browser/process_1/frame?wait_ms=25001")
            .await
            .assert_status(422);
        get("/api/browser/process_9/state")
            .await
            .assert_status(422)
            .assert_exact_json(json!({ "message": "That agent is not running" }));
        Ok::<_, laravel::Error>(())
    })
    .await
    .expect("browser routes");

    // An archive entry may not climb out of the folder Chrome unpacks into.
    use std::io::Write as _;
    let scratch = tempfile::tempdir().expect("scratch");
    let pack = |entries: &[&str]| {
        let path = scratch.path().join("chrome.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).expect("zip"));
        for name in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .expect("entry");
            zip.write_all(b"chrome").expect("write");
        }
        zip.finish().expect("finish");
        path
    };
    let into = scratch.path().join("out");
    let archive = pack(&["chrome-linux64/chrome", "chrome-linux64/locales/en-GB.pak"]);
    patterm_server::browser::chrome::extract_zip(&archive, &into).expect("extract");
    assert_eq!(
        std::fs::read(into.join("chrome-linux64/locales/en-GB.pak")).expect("unpacked"),
        b"chrome"
    );
    let archive = pack(&["chrome-linux64/chrome", "../escaped"]);
    assert!(
        patterm_server::browser::chrome::extract_zip(&archive, &scratch.path().join("bad"))
            .is_err()
    );
    assert!(!scratch.path().join("escaped").exists());
}

/// The semantic-search routes are owner-local: sign-in is required, a boot or
/// status read never starts a download, and a verified model reports as
/// installed without touching the network.
#[tokio::test]
async fn semantic_search_routes_admit_the_owner_and_do_not_start_on_boot() {
    use patterm_history::semantic::{MODEL_BYTES, MODEL_ID, MODEL_SHA256, model_path};
    use patterm_server::history::model_installer::InstallState;
    use patterm_server::history::{HistoryHome, HistoryService};

    let server = server(Some(node_access())).await;
    let app = &server.app;
    let home = tempfile::tempdir().expect("history home");
    let data_dir = server._data.path().to_path_buf();
    let history = app.resolve::<HistoryService>().await;
    app.scope(async || {
        history
            .start(
                &data_dir,
                &HistoryHome::Isolated(home.path().to_path_buf()),
                false,
            )
            .await
    })
    .await
    .expect("history");

    // Without a cookie, the status, install and cancel routes are refused.
    app.get("/api/settings/semantic-search")
        .header("host", HOST)
        .await
        .assert_status(401);
    for path in [
        "/api/settings/semantic-search/install",
        "/api/settings/semantic-search/cancel",
        "/api/settings/semantic-search/rebuild",
        "/api/settings/semantic-search/remove",
    ] {
        app.post(path)
            .header("host", HOST)
            .header("origin", ORIGIN)
            .json(json!({}))
            .await
            .assert_status(401);
    }
    app.put("/api/settings/semantic-search")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "enabled": false }))
        .await
        .assert_status(401);

    // The owner signs in as the TypeScript server's password does.
    let response = app
        .post("/api/login")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "password": "correct horse fi" }))
        .await;
    response.assert_ok();
    let set_cookie = response
        .header("set-cookie")
        .expect("set-cookie")
        .to_owned();
    let token = set_cookie
        .strip_prefix("patterm_session=")
        .and_then(|rest| rest.split_once(';'))
        .map(|(token, _)| token)
        .expect("cookie value");
    let cookie = format!("patterm_session={token}");

    let model = model_path(&data_dir);
    let model_dir = model.parent().expect("model directory").to_path_buf();

    // Missing on boot, and neither boot nor a status read creates the model
    // directory or starts an operation.
    assert!(!model_dir.exists());
    app.get("/api/settings/semantic-search")
        .header("host", HOST)
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_json_path("enabled", false)
        .assert_json_path("model.label", "EmbeddingGemma 2")
        .assert_json_path("model.quantization", "Q8_0")
        .assert_json_path("model.bytes", MODEL_BYTES)
        .assert_json_path("model.license", "Apache-2.0")
        .assert_json_path("model.dimensions", 512)
        .assert_json_path("model.install.status", "absent")
        .assert_json_path("index.state", "off")
        .assert_json_path_where("threads", |threads: u16| (1..=4).contains(&threads));
    app.get("/api/settings/semantic-search")
        .header("host", HOST)
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_json_path("model.install.status", "absent");
    assert!(!model_dir.exists());
    app.scope(async || -> laravel::Result<()> {
        let running = laravel::resolve::<HistoryService>().await?.get()?;
        assert_eq!(
            running.semantic.installer().state(),
            InstallState::Absent,
            "boot and GET must not start an install"
        );
        assert!(!running.semantic.installed());
        Ok(())
    })
    .await
    .expect("installer state");

    // Enabling needs a verified model; turning off is always allowed.
    app.put("/api/settings/semantic-search")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("cookie", &cookie)
        .json(json!({ "enabled": true }))
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "Install the embedding model before turning on semantic search"
        }));
    app.put("/api/settings/semantic-search")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("cookie", &cookie)
        .json(json!({ "enabled": false }))
        .await
        .assert_ok()
        .assert_json_path("enabled", false);

    // A verified file and marker, created without downloading the model,
    // reports as installed. The sparse file keeps the fixture small on disk.
    std::fs::create_dir_all(&model_dir).expect("model directory");
    let file = std::fs::File::create(&model).expect("model");
    file.set_len(MODEL_BYTES).expect("sparse model");
    std::fs::write(
        model_dir.join("installed.json"),
        json!({
            "id": MODEL_ID,
            "sha256": MODEL_SHA256,
            "bytes": MODEL_BYTES,
            "installedAt": "2026-01-01T00:00:00Z"
        })
        .to_string(),
    )
    .expect("marker");

    app.get("/api/settings/semantic-search")
        .header("host", HOST)
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_json_path("model.install.status", "installed")
        .assert_json_path("index.state", "off");

    // With a verified model, the owner can turn search on, and can always turn
    // it off again. The worker is woken, not given a download.
    app.put("/api/settings/semantic-search")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("cookie", &cookie)
        .json(json!({ "enabled": true }))
        .await
        .assert_ok()
        .assert_json_path("enabled", true);
    app.get("/api/settings/semantic-search")
        .header("host", HOST)
        .header("cookie", &cookie)
        .await
        .assert_ok()
        .assert_json_path("enabled", true);
    app.put("/api/settings/semantic-search")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("cookie", &cookie)
        .json(json!({ "enabled": false }))
        .await
        .assert_ok()
        .assert_json_path("enabled", false);

    // Install is a no-op for the verified model, and cancel leaves it alone;
    // both stay offline because there is nothing to download.
    app.post("/api/settings/semantic-search/install")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("cookie", &cookie)
        .json(json!({}))
        .await
        .assert_ok()
        .assert_json_path("model.install.status", "installed");
    app.post("/api/settings/semantic-search/cancel")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("cookie", &cookie)
        .json(json!({}))
        .await
        .assert_ok()
        .assert_json_path("model.install.status", "installed");

    for entry in std::fs::read_dir(&model_dir).expect("model directory") {
        let name = entry
            .expect("entry")
            .file_name()
            .to_string_lossy()
            .into_owned();
        assert!(
            !name.ends_with(".partial") && !name.ends_with(".tmp"),
            "a route left a temporary file: {name}"
        );
    }

    // Rebuild requires search on and a verified model. Removal requires the
    // explicit confirmation and deletes the model and index, not history.
    app.put("/api/settings/semantic-search")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("cookie", &cookie)
        .json(json!({ "enabled": true }))
        .await
        .assert_ok()
        .assert_json_path("enabled", true);
    app.post("/api/settings/semantic-search/rebuild")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("cookie", &cookie)
        .json(json!({}))
        .await
        .assert_ok()
        .assert_json_path("enabled", true);
    for body in [
        json!({}),
        json!({ "confirmed": false }),
        json!({ "confirmed": true, "extra": 1 }),
    ] {
        app.post("/api/settings/semantic-search/remove")
            .header("host", HOST)
            .header("origin", ORIGIN)
            .header("cookie", &cookie)
            .json(body)
            .await
            .assert_status(422);
    }
    app.post("/api/settings/semantic-search/remove")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("cookie", &cookie)
        .json(json!({ "confirmed": true }))
        .await
        .assert_ok()
        .assert_json_path("enabled", false)
        .assert_json_path("model.install.status", "absent")
        .assert_json_path("index.state", "off");
    assert!(!model_dir.exists(), "removal deleted the model directory");
    assert!(!model.exists());
}

/// Signs the owner in for the semantic-search route tests.
async fn semantic_owner_cookie(app: &Application) -> String {
    let response = app
        .post("/api/login")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "password": "correct horse fi" }))
        .await;
    response.assert_ok();
    let set_cookie = response
        .header("set-cookie")
        .expect("set-cookie")
        .to_owned();
    let token = set_cookie
        .strip_prefix("patterm_session=")
        .and_then(|rest| rest.split_once(';'))
        .map(|(token, _)| token)
        .expect("cookie value");
    format!("patterm_session={token}")
}

/// The status checks the disk rather than trusting a cached Installed, and a
/// late install is refused once history has closed admission.
#[tokio::test]
async fn semantic_status_follows_the_disk_and_refuses_a_late_install() {
    use patterm_history::semantic::{MODEL_BYTES, MODEL_ID, MODEL_SHA256, model_path};
    use patterm_server::history::model_installer::InstallState;
    use patterm_server::history::{HistoryHome, HistoryService};

    let server = server(Some(node_access())).await;
    let app = &server.app;
    let data_dir = server._data.path().to_path_buf();
    let model = model_path(&data_dir);
    let model_dir = model.parent().expect("model directory").to_path_buf();
    std::fs::create_dir_all(&model_dir).expect("model directory");
    std::fs::File::create(&model)
        .expect("model")
        .set_len(MODEL_BYTES)
        .expect("sparse model");
    let marker = model_dir.join("installed.json");
    let marker_json = json!({
        "id": MODEL_ID,
        "sha256": MODEL_SHA256,
        "bytes": MODEL_BYTES,
        "installedAt": "2026-01-01T00:00:00Z"
    })
    .to_string();
    std::fs::write(&marker, &marker_json).expect("marker");

    // Build history only after the files exist, so the installer's cached
    // state starts as Installed.
    let home = tempfile::tempdir().expect("history home");
    let history = app.resolve::<HistoryService>().await;
    let running = app
        .scope(async || {
            history
                .start(
                    &data_dir,
                    &HistoryHome::Isolated(home.path().to_path_buf()),
                    false,
                )
                .await
        })
        .await
        .expect("history");
    let cookie = semantic_owner_cookie(app).await;
    let get = || {
        app.get("/api/settings/semantic-search")
            .header("host", HOST)
            .header("cookie", cookie.clone())
    };

    get()
        .await
        .assert_ok()
        .assert_json_path("model.install.status", "installed");

    // A cached Installed is not trusted after the marker disappears.
    std::fs::remove_file(&marker).expect("marker");
    get()
        .await
        .assert_ok()
        .assert_json_path("model.install.status", "absent");

    // Nor after the model disappears while the marker remains.
    std::fs::write(&marker, &marker_json).expect("marker");
    std::fs::remove_file(&model).expect("model");
    get()
        .await
        .assert_ok()
        .assert_json_path("model.install.status", "absent");

    // The cached state itself is still Installed; the route checks the disk.
    app.scope(async || -> laravel::Result<()> {
        let running = laravel::resolve::<HistoryService>().await?.get()?;
        assert_eq!(
            running.semantic.installer().state(),
            InstallState::Installed
        );
        Ok(())
    })
    .await
    .expect("cached state");

    // The global shutdown transition closes admission synchronously, before
    // any drain awaits. A delayed caller already holding this Running is
    // refused, and an authenticated POST that resolves it afterwards cannot
    // spawn a worker either.
    running.close_install();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(
        !running.semantic.installer().start(),
        "the transition-closed installer refuses a delayed start"
    );
    assert_eq!(
        running.semantic.installer().state(),
        InstallState::Installed,
        "refusal does not start progress"
    );
    app.post("/api/settings/semantic-search/install")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .header("cookie", &cookie)
        .json(json!({}))
        .await
        .assert_ok()
        .assert_json_path("model.install.status", "absent");
    // The eventual stop still closes, cancels and settles.
    app.scope(async || running.stop().await).await;
    assert!(
        !running.semantic.installer().start(),
        "the stopped installer refuses a start"
    );

    // No worker created a model or a temporary file.
    assert!(!model.exists());
    for entry in std::fs::read_dir(&model_dir).expect("model directory") {
        let name = entry
            .expect("entry")
            .file_name()
            .to_string_lossy()
            .into_owned();
        assert!(
            !name.ends_with(".partial") && !name.ends_with(".tmp"),
            "a late install left {name}"
        );
    }
}
