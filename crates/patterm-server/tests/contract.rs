//! Contract tests: sign-in stays byte-compatible with the TypeScript server,
//! settings round-trip as the client expects, and the `/api/events` socket
//! keeps its lanes, control gate and bounds. Projects, folder listing and the
//! workbench round-trip as the client expects, and the server refuses work
//! past its request bounds. MCP tools answer agents as the TypeScript
//! server's did, and status labels and app search round-trip.
//!
//! The goldens came from the TypeScript `ServerAccess` (`app/Http/ServerAccess.ts`),
//! bundled with esbuild and run under Node 26: `hashPassword("correct horse ﬁ")`,
//! then `signIn("correct horse fi")` with the clock at 1700000000000.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL;
use hmac::{Hmac, Mac as _};
use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::testing::prelude::*;
use patterm_server::access::ServerAccess;
use patterm_server::config::ServerConfig;
use patterm_server::events::DataChanged;
use patterm_server::socket::{Access, Caller, Lane, Operations, Sockets};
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
        listen: vec![[127, 0, 0, 1].into()],
        host_binary: data.path().join("patterm-host"),
        history_home: patterm_server::history::HistoryHome::Isolated(data.path().join("home")),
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
    assert!(access.allows(None));

    write(node_access());
    let access = ServerAccess::load(data.path()).expect("with a password");
    assert!(!access.allows(None));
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
        put("/api/settings/telemetry", json!({ "enabled": true, "apiKey": "not-a-key", "host": "eu" }))
            .await
            .assert_status(422);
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
        use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
        let mut request = format!("ws://127.0.0.1:{port}/api/events")
            .into_client_request()
            .expect("request");
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("origin", origin.parse().expect("origin"));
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
            "project": { "id": id, "name": "repo", "path": repo, "logo": null, "kind": "workspace" },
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
    let registered: Vec<String> = tools.offered().map(str::to_owned).collect();

    let cases: Vec<serde_json::Value> = serde_json::from_str(MCP_GOLDENS).expect("goldens");
    for case in cases {
        let name = case["name"].as_str().expect("case name");
        if let Some(setup) = case["setup"].as_str() {
            server
                .app
                .scope(async || run_sql(setup).await)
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
        let mut golden = registered_only(name, &case["reply"], &registered);
        let mut reply = reply;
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
            assert!(
                message.starts_with(&format!("invalid arguments for {tool}: {field} ")),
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
    }
    mcp.stop();
    running.stop().await;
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

    // Timers: a reminder with the default message.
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
