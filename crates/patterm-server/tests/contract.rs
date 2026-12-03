//! Contract tests: sign-in stays byte-compatible with the TypeScript server,
//! settings round-trip as the client expects, and the `/api/events` socket
//! keeps its lanes, control gate and bounds. Projects, folder listing and the
//! workbench round-trip as the client expects, and the server refuses work
//! past its request bounds.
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
