//! Contract tests: sign-in stays byte-compatible with the TypeScript server,
//! and settings round-trip as the client expects.
//!
//! The goldens came from the TypeScript `ServerAccess` (`app/Http/ServerAccess.ts`),
//! bundled with esbuild and run under Node 26: `hashPassword("correct horse ﬁ")`,
//! then `signIn("correct horse fi")` with the clock at 1700000000000.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL;
use hmac::{Hmac, Mac as _};
use laravel::Application;
use laravel::testing::prelude::*;
use patterm_server::access::ServerAccess;
use patterm_server::config::ServerConfig;
use patterm_server::events::DataChanged;
use patterm_server::{configure, database};

const PORT: u16 = 48019;
const HOST: &str = "127.0.0.1:48019";
const ORIGIN: &str = "http://127.0.0.1:48019";

const NODE_HASH: &str =
    "scrypt$32768$8$1$LETN2E8Vi86CUPPfMmmTTg$Y1R0tqYtC22Rl2vgacKAt5bfhr4R-jkwXRJlXUYLN5c";
const NODE_SECRET: &str = "S3cr3t-golden-key_for-patterm-contract-tests-0123456789";
const NODE_TOKEN: &str = "1700000000000.v2_g6EgIkVTmaP_aojhpa9lxGAI-nlYoxNpjP4iYudI";

struct Server {
    app: Application,
    _data: tempfile::TempDir,
}

/// A booted, migrated server on its own data directory, optionally with a
/// `server-access.json` written by the TypeScript server.
async fn server(access: Option<serde_json::Value>) -> Server {
    let data = tempfile::tempdir().expect("data directory");
    if let Some(access) = access {
        std::fs::write(data.path().join("server-access.json"), access.to_string())
            .expect("server-access.json");
    }
    let config = ServerConfig {
        data_dir: data.path().to_path_buf(),
        port: PORT,
        public_origin: ORIGIN.to_owned(),
        owner_login: None,
        renderer_dir: data.path().join("renderer"),
        listen: vec![[127, 0, 0, 1].into()],
    };
    let access = ServerAccess::load(data.path()).expect("access");
    let app = configure(config, access).create();
    app.boot().await.expect("boot");
    let migrations = database::migrations();
    app.scope(async || database::migrate(&migrations).await)
        .await
        .expect("migrate");
    Server { app, _data: data }
}

fn node_access() -> serde_json::Value {
    json!({ "version": 1, "password": NODE_HASH, "secret": NODE_SECRET })
}

/// Node's `createHmac('sha256', secret).update('session.' + issued).digest('base64url')`.
fn node_signature(secret: &str, issued: &str) -> String {
    let mut mac = <Hmac<sha2::Sha256>>::new_from_slice(secret.as_bytes()).expect("key");
    mac.update(format!("session.{issued}").as_bytes());
    BASE64URL.encode(mac.finalize().into_bytes())
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis()
}

#[tokio::test]
async fn a_node_password_signs_in_and_its_cookie_matches_node() {
    let server = server(Some(node_access())).await;
    let app = &server.app;

    // The test's signer reproduces Node's cookie, so it stands in for Node below.
    let (issued, signature) = NODE_TOKEN.split_once('.').expect("token");
    assert_eq!(node_signature(NODE_SECRET, issued), signature);

    app.post("/api/login")
        .header("host", HOST)
        .header("origin", ORIGIN)
        .json(json!({ "password": "correct horse" }))
        .await
        .assert_status(401)
        .assert_exact_json(json!({ "message": "Wrong password" }));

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
    let set_cookie = response
        .header("set-cookie")
        .expect("set-cookie")
        .to_owned();
    let token = set_cookie
        .strip_prefix("patterm_session=")
        .and_then(|rest| rest.split_once(';'))
        .map(|(token, _)| token)
        .expect("cookie value");
    assert!(
        set_cookie.ends_with("; Path=/; Max-Age=31536000; HttpOnly; SameSite=Strict"),
        "{set_cookie}"
    );
    let (issued, signature) = token.split_once('.').expect("issued.signature");
    assert_eq!(
        node_signature(NODE_SECRET, issued),
        signature,
        "the server signs as Node does"
    );

    // A cookie Node would mint now is accepted; Node's own from 2023 has expired.
    let issued = now_ms().to_string();
    let fresh = format!("{issued}.{}", node_signature(NODE_SECRET, &issued));
    for (cookie, status) in [(fresh.as_str(), 200), (NODE_TOKEN, 401), ("1.x", 401)] {
        app.get("/api/settings/layout")
            .header("host", HOST)
            .header("cookie", format!("other=1; patterm_session={cookie}"))
            .await
            .assert_status(status);
    }
    app.get("/api/session")
        .header("host", HOST)
        .await
        .assert_exact_json(json!({ "password_set": true, "signed_in": false, "tailnet": false }));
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
