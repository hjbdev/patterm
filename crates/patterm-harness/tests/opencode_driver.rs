//! The OpenCode driver against a scripted fake daemon and `opencode` CLI.

#![expect(clippy::unwrap_used, reason = "a fake that misbehaves fails its test")]

#[path = "opencode/fake.rs"]
mod fake;
mod support;

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use fake::{CLI_VERSION, Fake, Reply, SOCKET, fake_cli, registration, registration_path};
use patterm_harness::opencode::{
    Admission, BridgeToken, GoalAction, InstalledMcp, MemoryUpdate, OpenCodeDaemon, OpenCodeError,
    OpenCodeEvent, OpenCodeSession, OpenCodeSetting, OpenCodeStatus, Prompt, PromptFile,
    PromptOutcome, QueueAction, QueueDelivery, SessionSpec, TaskStatus, TrackedPrompt,
    TrackedState, bridge_name,
};
use patterm_harness::{Delivery, Event, PermissionReply};
use serde_json::{Value, json};
use support::Scratch;
use tokio::sync::mpsc::UnboundedReceiver;

const SESSION: &str = "ses_root";

fn main() -> ExitCode {
    support::main(
        fake_cli,
        &[
            (
                "launch_installs_the_bridge_then_creates_the_session",
                || Box::pin(launch_installs_the_bridge_then_creates_the_session()),
            ),
            ("launch_stops_when_the_bridge_fails", || {
                Box::pin(launch_stops_when_the_bridge_fails())
            }),
            ("stale_server_is_replaced_only_while_idle", || {
                Box::pin(stale_server_is_replaced_only_while_idle())
            }),
            ("prompt_restores_dropped_tools_before_sending", || {
                Box::pin(prompt_restores_dropped_tools_before_sending())
            }),
            ("lost_prompt_reply_is_reconciled", || {
                Box::pin(lost_prompt_reply_is_reconciled())
            }),
            ("relayed_focus_prompts_are_never_tracked", || {
                Box::pin(relayed_focus_prompts_are_never_tracked())
            }),
            ("prompt_that_left_the_inbox_is_flagged", || {
                Box::pin(prompt_that_left_the_inbox_is_flagged())
            }),
            ("stream_is_shared_and_activity_settles", || {
                Box::pin(stream_is_shared_and_activity_settles())
            }),
            ("replaced_handle_leaves_its_replacement_attached", || {
                Box::pin(replaced_handle_leaves_its_replacement_attached())
            }),
            ("silent_or_dropped_stream_reconnects", || {
                Box::pin(silent_or_dropped_stream_reconnects())
            }),
            ("stale_registration_is_rediscovered", || {
                Box::pin(stale_registration_is_rediscovered())
            }),
            #[cfg(unix)]
            ("summaries_use_the_stateless_daemon_route", || {
                Box::pin(summaries_use_the_stateless_daemon_route())
            }),
            ("cli_stands_in_without_a_daemon", || {
                Box::pin(cli_stands_in_without_a_daemon())
            }),
            ("snapshot_nests_subagents_and_lists_tasks", || {
                Box::pin(snapshot_nests_subagents_and_lists_tasks())
            }),
            (
                "native_agents_merge_listed_children_and_loaded_lineage",
                || Box::pin(native_agents_merge_listed_children_and_loaded_lineage()),
            ),
            ("controls_follow_the_native_session", || {
                Box::pin(controls_follow_the_native_session())
            }),
            ("memory_changes_rebase_past_their_limit", || {
                Box::pin(memory_changes_rebase_past_their_limit())
            }),
            ("bridge_token_is_persistent_and_owner_only", || {
                Box::pin(bridge_token_is_persistent_and_owner_only())
            }),
        ],
    )
}

type Events = UnboundedReceiver<Event<OpenCodeEvent>>;

async fn next(events: &mut Events, matches: impl Fn(&OpenCodeEvent) -> bool) -> OpenCodeEvent {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("event in time")
            .expect("driver open")
            .event;
        if matches(&event) {
            return event;
        }
    }
}

fn status(wanted: OpenCodeStatus) -> impl Fn(&OpenCodeEvent) -> bool {
    move |event| matches!(event, OpenCodeEvent::Status(status) if *status == wanted)
}

fn text(text: &str, message_id: &str) -> Prompt {
    Prompt {
        text: text.into(),
        files: Vec::new(),
        message_id: Some(message_id.into()),
        relayed: false,
        guard: None,
    }
}

fn states(session: &OpenCodeSession) -> Vec<(String, TrackedState)> {
    let tracked = session.tracked().into_iter();
    tracked
        .map(|prompt| (prompt.message_id, prompt.state))
        .collect()
}

fn not_found(id: &str) -> Reply {
    let message = format!("Message not found: {id}");
    Reply::Json(404, json!({ "_tag": "NotFoundError", "message": message }))
}

async fn launch_installs_the_bridge_then_creates_the_session() {
    let fake = Fake::start("opencode-launch").await;
    let turned_off = Arc::new(AtomicBool::new(false));
    let installed = InstalledMcp::default();
    let configured = || {
        let mut config = fake.config();
        let (source, off) = (config.mcp, turned_off.clone());
        config.mcp = Box::new(move || {
            let mut install = source();
            if off.load(Ordering::Relaxed) {
                install.servers.clear();
            }
            install
        });
        config.installed_mcp = installed.clone();
        config
    };
    let client = OpenCodeDaemon::new(configured());
    fake.stub("POST /api/session", json!({ "data": { "id": "ses_new" } }));
    assert_eq!(client.launch(&fake.launch(None)).await.unwrap(), "ses_new");

    let bridge = format!("/api/experimental/mcp/{}", bridge_name(SOCKET));
    let log = fake.log();
    let at = |route: &str| {
        let found = log.iter().position(|called| called == route);
        found.unwrap_or_else(|| panic!("{route} in {log:?}"))
    };
    // Session writes stay behind the required bridge.
    assert!(at(&format!("PUT {bridge}")) < at(&format!("POST {bridge}/connect")));
    assert!(at(&format!("POST {bridge}/connect")) < at("POST /api/session"));

    let context = "PUT /api/experimental/session/ses_new/instructions/entries/patterm";
    assert!(at("POST /api/session") < at(context));
    assert_eq!(fake.sent(context), [json!({ "value": "Be brief." })]);

    // Servers are staged disabled and carry the bridge token, not an agent.
    let token = BridgeToken::persistent(&fake.scratch.0).unwrap();
    let staged = &fake.sent(&format!("PUT {bridge}"))[0]["config"];
    assert_eq!(staged["command"], json!(["patterm-mcp"]));
    assert_eq!(
        (&staged["disabled"], &staged["codemode"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(staged["environment"]["PATTERM_MCP_SOCKET"], SOCKET);
    assert_eq!(
        staged["environment"]["PATTERM_OPENCODE_BRIDGE"],
        token.as_str()
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while fake
            .sent("POST /api/experimental/mcp/docs/connect")
            .is_empty()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let server = &fake.sent("PUT /api/experimental/mcp/docs")[0]["config"];
    assert_eq!(
        (&server["type"], &server["disabled"]),
        (&json!("remote"), &json!(true))
    );
    let created = &fake.sent("POST /api/session")[0];
    assert_eq!(
        created["location"]["directory"],
        fake.scratch.0.display().to_string()
    );
    assert_eq!(
        created["model"],
        json!({ "providerID": "anthropic", "id": "claude", "variant": "high" })
    );
    assert_eq!(created.get("title"), None);

    // A later launch in the directory reuses the installation.
    client.launch(&fake.launch(None)).await.unwrap();
    assert_eq!(fake.sent("PUT /api/experimental/mcp/docs").len(), 1);
    assert_eq!(
        fake.sent("POST /api/experimental/mcp/docs/connect").len(),
        1
    );

    // One turned off since is disconnected, once, even by a later client and
    // after an update that OpenCode refused.
    let disconnect = "POST /api/experimental/mcp/docs/disconnect";
    installed
        .lock()
        .unwrap()
        .values_mut()
        .for_each(String::clear);
    fake.reply(
        "PUT /api/experimental/mcp/docs",
        Reply::Json(500, json!({})),
    );
    let refused = fake.sent("PUT /api/experimental/mcp/docs").len() + 1;
    client.launch(&fake.launch(None)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while fake.sent("PUT /api/experimental/mcp/docs").len() < refused {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(client);
    turned_off.store(true, Ordering::Relaxed);
    let client = OpenCodeDaemon::new(configured());
    client.launch(&fake.launch(None)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while fake.sent(disconnect).is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    client.launch(&fake.launch(None)).await.unwrap();
    assert_eq!(fake.sent(disconnect).len(), 1);

    // A session that lives elsewhere is not resumed here, nor written to.
    let elsewhere = json!({ "data": { "location": { "directory": "/elsewhere" } } });
    fake.stub("GET /api/session/ses_else", elsewhere);
    let error = client
        .launch(&fake.launch(Some("ses_else")))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("does not match"), "{error}");
    assert!(!fake.log().iter().any(|called| called.contains("ses_else/")));

    let (_attached, _events) = client.session(fake.spec("ses_new"));
    let error = client
        .launch(&fake.launch(Some("ses_new")))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("already attached"), "{error}");
}

async fn launch_stops_when_the_bridge_fails() {
    // A stalled optional server cannot hold up either launch in the
    // directory, trigger a duplicate installation or block the first turn.
    for route in [
        "PUT /api/experimental/mcp/docs",
        "POST /api/experimental/mcp/docs/connect",
    ] {
        let fake = Fake::start("opencode-stalled-tools").await;
        let mut config = fake.config();
        let source = config.mcp;
        config.mcp = Box::new(move || {
            let mut install = source();
            install.servers.push((
                "fast".into(),
                json!({"type":"remote","url":"https://fast.invalid/mcp"}),
            ));
            install
        });
        let client = OpenCodeDaemon::new(config);
        if route.starts_with("PUT") {
            fake.daemon
                .lock()
                .unwrap()
                .mcp
                .push(("docs".into(), "pending".into()));
        }
        fake.reply(route, Reply::Stall);
        fake.stub("POST /api/session", json!({ "data": { "id": SESSION } }));
        fake.stub(
            "POST /api/session/ses_root/prompt",
            json!({ "data": { "id": "msg_m1" } }),
        );
        tokio::time::timeout(Duration::from_secs(1), async {
            client.launch(&fake.launch(None)).await.unwrap();
            while fake.sent(route).is_empty()
                || fake
                    .sent("POST /api/experimental/mcp/fast/connect")
                    .is_empty()
            {
                tokio::task::yield_now().await;
            }
            client.launch(&fake.launch(None)).await.unwrap();
        })
        .await
        .unwrap();
        let (session, _events) = client.session(fake.spec(SESSION));
        let sent =
            tokio::time::timeout(Duration::from_secs(4), session.prompt(text("hello", "m1")))
                .await
                .unwrap();
        assert_eq!(sent.unwrap(), PromptOutcome::Admitted("msg_m1".into()));
        fake.stub(
            "POST /api/session/ses_root/prompt",
            json!({ "data": { "id": "msg_m2" } }),
        );
        let sent =
            tokio::time::timeout(Duration::from_secs(1), session.prompt(text("again", "m2")))
                .await
                .unwrap();
        assert_eq!(sent.unwrap(), PromptOutcome::Admitted("msg_m2".into()));
        assert_eq!(fake.sent(route).len(), 1);
    }

    let fake = Fake::start("opencode-bridge").await;
    fake.daemon
        .lock()
        .unwrap()
        .failing
        .insert(bridge_name(SOCKET));
    let error = fake.client().launch(&fake.launch(None)).await.unwrap_err();
    assert_eq!(error.to_string(), "Could not connect");
    assert!(!fake.log().contains(&"POST /api/session".to_owned()));
}

async fn stale_server_is_replaced_only_while_idle() {
    let fake = Fake::start("opencode-version").await;
    fake.register("first", "1.9.0");
    let client = fake.client();
    let restarted = fake.scratch.0.join("restarted");

    // A restart would interrupt the turn another client is running.
    fake.stub(
        "GET /api/session/active",
        json!({ "data": { "ses_other": { "type": "running" } } }),
    );
    let error = client.launch(&fake.launch(None)).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "OpenCode server version mismatch: CLI 2.0.0, server 1.9.0, with 1 OpenCode turn running."
    );
    assert!(matches!(
        error,
        OpenCodeError::VersionMismatch {
            running: Some(1),
            ..
        }
    ));
    assert!(!restarted.exists());
    assert!(!fake.log().iter().any(|called| called.contains("/mcp")));

    fake.stub("GET /api/session/active", json!({ "data": {} }));
    fake.stub("POST /api/session", json!({ "data": { "id": "ses_new" } }));
    assert_eq!(client.launch(&fake.launch(None)).await.unwrap(), "ses_new");
    assert!(restarted.exists());
}

async fn prompt_restores_dropped_tools_before_sending() {
    let fake = Fake::start("opencode-prompt").await;
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));
    let route = "POST /api/session/ses_root/prompt";
    fake.stub(route, json!({ "data": { "id": "msg_m1" } }));
    fake.tools_connected();

    let files = vec![
        PromptFile::Reference {
            path: "/work/a b.txt".into(),
            name: "a b.txt".into(),
            directory: false,
        },
        PromptFile::Reference {
            path: "/work/src".into(),
            name: "src".into(),
            directory: true,
        },
    ];
    let prompt = Prompt {
        files,
        ..text(" hello ", "m1")
    };
    assert_eq!(
        session.prompt(prompt).await.unwrap(),
        PromptOutcome::Admitted("msg_m1".into())
    );
    let sent = &fake.sent(route)[0];
    assert_eq!(sent["text"], "hello");
    assert_eq!(
        (&sent["delivery"], &sent["resume"]),
        (&json!("steer"), &json!(true))
    );
    assert_eq!(sent["id"], "msg_m1");
    assert_eq!(
        sent["files"][0],
        json!({ "uri": "file:///work/a%20b.txt", "name": "a b.txt" })
    );
    assert_eq!(sent["files"][1]["uri"], "file:///work/src/");
    assert_eq!(
        states(&session),
        [("msg_m1".to_owned(), TrackedState::Pending)]
    );
    // Connected tools are left alone.
    assert!(
        !fake
            .log()
            .iter()
            .any(|called| called.starts_with("PUT /api/experimental/mcp"))
    );

    // The guard has the last word on what goes out, if anything.
    let edited = Prompt {
        guard: Some(Box::new(|| Admission::Send("edited".into()))),
        ..text("draft", "m2")
    };
    session.prompt(edited).await.unwrap();
    assert_eq!(fake.sent(route)[1]["text"], "edited");
    let withdrawn = Prompt {
        guard: Some(Box::new(|| Admission::Dropped)),
        ..text("draft", "m3")
    };
    assert_eq!(
        session.prompt(withdrawn).await.unwrap(),
        PromptOutcome::Dropped
    );
    assert_eq!(fake.sent(route).len(), 2);

    // OpenCode dropped the idle directory's services: they are put back.
    fake.daemon.lock().unwrap().mcp.clear();
    session.prompt(text("again", "m4")).await.unwrap();
    assert_eq!(fake.sent("PUT /api/experimental/mcp/docs").len(), 1);
    assert_eq!(fake.sent(route).len(), 3);

    // A failed optional PUT during restore must not block this or later
    // turns, even after warmup finished and the server is still missing.
    fake.daemon.lock().unwrap().mcp.clear();
    fake.reply(
        "PUT /api/experimental/mcp/docs",
        Reply::Json(500, json!({})),
    );
    session.prompt(text("restore", "m5")).await.unwrap();
    session.prompt(text("later", "m6")).await.unwrap();
    assert_eq!(fake.sent("PUT /api/experimental/mcp/docs").len(), 2);
    assert_eq!(fake.sent(route).len(), 5);
    fake.daemon
        .lock()
        .unwrap()
        .mcp
        .push(("docs".into(), "disabled".into()));
    session.prompt(text("still available", "m7")).await.unwrap();
    assert_eq!(fake.sent("PUT /api/experimental/mcp/docs").len(), 2);

    // The authenticated bridge remains mandatory.
    {
        let mut daemon = fake.daemon.lock().unwrap();
        daemon.mcp.clear();
        daemon.failing.insert(bridge_name(SOCKET));
    }
    let error = session.prompt(text("lost", "m8")).await.unwrap_err();
    assert!(
        matches!(
            error,
            OpenCodeError::Command {
                definitive: true,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(fake.sent(route).len(), 6);
}

async fn relayed_focus_prompts_are_never_tracked() {
    let fake = Fake::start("opencode-relayed").await;
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));
    fake.tools_connected();
    let route = "POST /api/session/ses_root/prompt";
    let inbox = "GET /api/session/ses_root/inbox";

    // Focus is relayed: accepted natively, but no mirror is tracked with its
    // scoped text.
    fake.stub(route, json!({ "data": { "id": "msg_focus" } }));
    let focus = Prompt {
        text: "scoped focus body".into(),
        files: Vec::new(),
        message_id: Some("focus".into()),
        relayed: true,
        guard: None,
    };
    assert_eq!(
        session.prompt(focus).await.unwrap(),
        PromptOutcome::Admitted("msg_focus".into())
    );
    assert!(session.tracked().is_empty());

    // The ordinary path still mirrors an acknowledged prompt.
    fake.stub(route, json!({ "data": { "id": "msg_ordinary" } }));
    assert_eq!(
        session
            .prompt(text("ordinary body", "ordinary"))
            .await
            .unwrap(),
        PromptOutcome::Admitted("msg_ordinary".into())
    );
    assert_eq!(
        states(&session),
        [("msg_ordinary".to_owned(), TrackedState::Pending)]
    );
    assert!(
        session
            .tracked()
            .iter()
            .all(|tracked| tracked.text != "scoped focus body")
    );

    // An ambiguous relayed send is still not tracked or reconciled.
    fake.reply(route, Reply::HangUp);
    fake.stub(inbox, json!({ "data": [] }));
    fake.reply(
        "GET /api/session/ses_root/message/msg_focus_uncertain",
        not_found("msg_focus_uncertain"),
    );
    let uncertain = Prompt {
        text: "uncertain focus body".into(),
        files: Vec::new(),
        message_id: Some("focus_uncertain".into()),
        relayed: true,
        guard: None,
    };
    let error = session.prompt(uncertain).await.unwrap_err();
    assert!(
        matches!(error, OpenCodeError::UncertainDelivery(_)),
        "{error:?}"
    );
    assert_eq!(
        states(&session),
        [("msg_ordinary".to_owned(), TrackedState::Pending)]
    );
    assert!(
        session
            .tracked()
            .iter()
            .all(|tracked| tracked.text != "uncertain focus body")
    );
}

async fn lost_prompt_reply_is_reconciled() {
    let fake = Fake::start("opencode-lost").await;
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));
    fake.tools_connected();
    let route = "POST /api/session/ses_root/prompt";
    let inbox = "GET /api/session/ses_root/inbox";

    // The daemon took the prompt and died before answering: the inbox shows
    // it was admitted.
    fake.reply(route, Reply::HangUp);
    fake.stub(
        inbox,
        json!({ "data": [{ "id": "msg_m1", "type": "user" }] }),
    );
    let outcome = session.prompt(text("hello", "m1")).await.unwrap();
    assert_eq!(outcome, PromptOutcome::Admitted("msg_m1".into()));
    assert_eq!(
        states(&session),
        [("msg_m1".to_owned(), TrackedState::Pending)]
    );

    // Found nowhere, it may still be running, so it stays uncertain.
    fake.stub(inbox, json!({ "data": [] }));
    fake.reply(
        "GET /api/session/ses_root/message/msg_m2",
        not_found("msg_m2"),
    );
    let error = session.prompt(text("hello", "m2")).await.unwrap_err();
    assert!(
        matches!(error, OpenCodeError::UncertainDelivery(_)),
        "{error:?}"
    );
    assert_eq!(
        states(&session)[1],
        ("msg_m2".to_owned(), TrackedState::Uncertain)
    );
    assert_eq!(session.reconcile("m2").await, Delivery::Unknown);
    // Once the inbox shows it, it was accepted and is tracked as waiting.
    fake.stub(
        inbox,
        json!({ "data": [{ "id": "msg_m2", "type": "user" }] }),
    );
    assert_eq!(session.reconcile("m2").await, Delivery::Accepted);
    assert_eq!(states(&session)[1].1, TrackedState::Pending);

    // A 4xx answer is OpenCode refusing it.
    let refusal = json!({ "_tag": "ModelError", "message": "No model is configured" });
    fake.reply(route, Reply::Json(400, refusal));
    let error = session.prompt(text("hello", "m3")).await.unwrap_err();
    assert_eq!(error.to_string(), "No model is configured");
    assert!(matches!(
        error,
        OpenCodeError::Command {
            status: Some(400),
            ..
        }
    ));
    assert_eq!(states(&session).len(), 2);
}

async fn prompt_that_left_the_inbox_is_flagged() {
    let fake = Fake::start("opencode-dropped").await;
    let client = fake.client();
    let tracked = |message_id: &str| TrackedPrompt {
        message_id: message_id.into(),
        text: "steer this".into(),
        files: 1,
        state: TrackedState::Pending,
        created_at: SystemTime::now(),
    };
    let spec = SessionSpec {
        tracked: vec![
            tracked("msg_shown"),
            tracked("msg_waiting"),
            tracked("msg_gone"),
        ],
        ..fake.spec(SESSION)
    };
    let (session, mut events) = client.session(spec);
    fake.stub(
        "GET /api/session/ses_root/message",
        json!({ "data": [{ "id": "msg_shown", "type": "user" }] }),
    );
    fake.stub("GET /api/session/ses_root/inbox", json!({ "data": [{ "id": "msg_waiting", "type": "user", "payload": { "text": "steer this" }, "delivery": "steer" }] }));
    fake.reply(
        "GET /api/session/ses_root/message/msg_gone",
        not_found("msg_gone"),
    );

    let snapshot = session.snapshot().await.unwrap();
    let queue: Vec<_> = snapshot
        .queue
        .iter()
        .map(|queued| (queued.id.as_str(), queued.delivery))
        .collect();
    assert_eq!(
        queue,
        [
            ("msg_waiting", QueueDelivery::Steer),
            ("msg_gone", QueueDelivery::Undelivered)
        ]
    );
    assert_eq!(
        (snapshot.queue[1].text.as_str(), snapshot.queue[1].files),
        ("steer this", 1)
    );
    assert_eq!(
        states(&session),
        [
            ("msg_waiting".to_owned(), TrackedState::Pending),
            ("msg_gone".to_owned(), TrackedState::Dropped)
        ]
    );
    next(&mut events, |event| matches!(event, OpenCodeEvent::Tracked)).await;

    // It is no longer in the inbox: steering cannot work, cancelling only
    // dismisses it.
    let error = session
        .update_queued("msg_gone", QueueAction::Steer)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("never reached the agent"),
        "{error}"
    );
    session
        .update_queued("msg_gone", QueueAction::Cancel)
        .await
        .unwrap();
    assert!(
        !fake
            .log()
            .iter()
            .any(|called| called.contains("inbox/msg_gone"))
    );
    // A waiting one is cancelled natively.
    session
        .update_queued("msg_waiting", QueueAction::Cancel)
        .await
        .unwrap();
    assert!(
        fake.log()
            .contains(&"DELETE /api/session/ses_root/inbox/msg_waiting".to_owned())
    );
    assert_eq!(states(&session), []);
}

async fn stream_is_shared_and_activity_settles() {
    let fake = Fake::start("opencode-stream").await;
    let client = fake.client();
    let (first, mut events) = client.session(fake.spec("ses_a"));
    let (second, mut others) = client.session(fake.spec("ses_b"));
    first.subscribe().await.unwrap();
    second.subscribe().await.unwrap();
    next(&mut events, |event| matches!(event, OpenCodeEvent::Stale)).await;
    next(&mut others, |event| matches!(event, OpenCodeEvent::Stale)).await;
    assert_eq!(fake.daemon.lock().unwrap().streams.len(), 1);

    let about = json!({ "sessionID": "ses_a" });
    fake.emit("session.execution.started", about.clone());
    next(&mut events, status(OpenCodeStatus::Working)).await;
    fake.emit(
        "session.text.delta",
        json!({ "sessionID": "ses_a", "assistantMessageID": "msg_1", "delta": "hi" }),
    );
    let delta = next(&mut events, |event| {
        matches!(event, OpenCodeEvent::Native(_))
    })
    .await;
    let OpenCodeEvent::Native(delta) = delta else {
        unreachable!()
    };
    assert_eq!(
        (delta.kind.as_str(), &delta.data["delta"]),
        ("session.text.delta", &json!("hi"))
    );

    // An end followed at once by a successor is a turn boundary, never idle.
    fake.emit("session.execution.succeeded", about.clone());
    fake.emit("session.execution.started", about.clone());
    let mut seen = Vec::new();
    while !matches!(seen.last(), Some(OpenCodeEvent::TurnBoundary)) {
        seen.push(next(&mut events, |_| true).await);
    }
    assert!(!seen.iter().any(status(OpenCodeStatus::Idle)), "{seen:?}");
    fake.emit("session.execution.succeeded", about);
    next(&mut events, status(OpenCodeStatus::Idle)).await;

    // A subagent's request pauses its parent, found by asking the daemon
    // whose child it is, and the reply goes to the subagent.
    fake.stub(
        "GET /api/session/ses_child",
        json!({ "data": { "id": "ses_child", "parentID": "ses_a" } }),
    );
    let request = json!({ "id": "per_1", "sessionID": "ses_child", "action": "edit" });
    fake.stub(
        "GET /api/permission/request",
        json!({ "data": [request.clone()] }),
    );
    fake.emit("permission.asked", request);
    next(&mut events, status(OpenCodeStatus::Permission)).await;
    let snapshot = first.snapshot().await.unwrap();
    assert_eq!(snapshot.status, Some(OpenCodeStatus::Permission));
    let asked = &snapshot.permissions[0];
    assert_eq!(
        (asked.id.as_str(), asked.session_id.as_str(), asked.subagent),
        ("per_1", "ses_child", true)
    );
    first
        .answer_permission("per_1", PermissionReply::Reject(Some("no".into())))
        .await
        .unwrap();
    assert_eq!(
        fake.sent("POST /api/session/ses_child/permission/per_1/reply"),
        [json!({ "decision": "reject", "message": "no" })]
    );
    fake.emit(
        "permission.replied",
        json!({ "sessionID": "ses_child", "requestID": "per_1" }),
    );
    next(&mut events, status(OpenCodeStatus::Idle)).await;

    // None of it was the other session's business.
    assert!(others.try_recv().is_err());
    let error = second
        .answer_permission("per_1", PermissionReply::Once)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("does not belong"), "{error}");
}

// Attaching a native session again replaces the first handle, which then
// neither acts for the session nor takes its replacement with it.
async fn replaced_handle_leaves_its_replacement_attached() {
    let fake = Fake::start("opencode-replaced").await;
    let client = fake.client();
    let (old, _) = client.session(fake.spec(SESSION));
    old.subscribe().await.unwrap();
    let (replacement, mut events) = client.session(fake.spec(SESSION));
    replacement.subscribe().await.unwrap();
    next(&mut events, |event| matches!(event, OpenCodeEvent::Stale)).await;

    let refused = old.update_queued("msg_1", QueueAction::Steer).await;
    assert!(matches!(refused, Err(OpenCodeError::Refused(_))));
    // Native-only calls are refused too, and never reach the daemon: an
    // interrupt would stop the replacement's turn.
    let refused = old.interrupt(false).await;
    assert!(matches!(refused, Err(OpenCodeError::Refused(_))));
    assert!(
        fake.sent(&format!("POST /api/session/{SESSION}/interrupt"))
            .is_empty()
    );
    old.unsubscribe();
    drop(old);

    replacement
        .update_queued("msg_1", QueueAction::Steer)
        .await
        .unwrap();
    let inbox = format!("PATCH /api/session/{SESSION}/inbox/msg_1");
    assert_eq!(fake.sent(&inbox), [json!({ "delivery": "steer" })]);
    fake.emit("session.execution.started", json!({ "sessionID": SESSION }));
    next(&mut events, status(OpenCodeStatus::Working)).await;
}

async fn silent_or_dropped_stream_reconnects() {
    let fake = Fake::start("opencode-reconnect").await;
    let mut config = fake.config();
    config.stream_idle = Duration::from_millis(200);
    let client = OpenCodeDaemon::new(config);
    let (session, mut events) = client.session(fake.spec(SESSION));
    session.subscribe().await.unwrap();
    next(&mut events, |event| matches!(event, OpenCodeEvent::Stale)).await;
    let before = session.snapshot().await.unwrap().controls_revision;

    // No heartbeat for longer than the idle limit: the connection is dead.
    next(&mut events, |event| {
        matches!(event, OpenCodeEvent::Reconnecting)
    })
    .await;
    next(&mut events, |event| matches!(event, OpenCodeEvent::Stale)).await;
    // The daemon behind the new stream may be another, so controls refresh.
    assert_ne!(session.snapshot().await.unwrap().controls_revision, before);

    fake.daemon.lock().unwrap().streams.clear();
    next(&mut events, |event| {
        matches!(event, OpenCodeEvent::Reconnecting)
    })
    .await;
    next(&mut events, |event| matches!(event, OpenCodeEvent::Stale)).await;
    fake.emit("session.execution.started", json!({ "sessionID": SESSION }));
    next(&mut events, status(OpenCodeStatus::Working)).await;

    // The last subscriber leaving closes the connection.
    session.unsubscribe();
    tokio::time::sleep(Duration::from_millis(100)).await;
    fake.emit(
        "session.execution.succeeded",
        json!({ "sessionID": SESSION }),
    );
    assert!(fake.daemon.lock().unwrap().streams.is_empty());
}

async fn stale_registration_is_rediscovered() {
    let fake = Fake::start("opencode-stale").await;
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));
    fake.stub(
        "GET /api/session/ses_root",
        json!({ "data": { "title": " Fix the build " } }),
    );
    assert_eq!(
        session.title().await.unwrap().as_deref(),
        Some("Fix the build")
    );

    // The daemon restarted under a new credential: the old one is refused
    // before the request runs, so it is read again and the request retried.
    fake.register("second", CLI_VERSION);
    assert_eq!(
        session.title().await.unwrap().as_deref(),
        Some("Fix the build")
    );
    assert!(fake.cli_calls().is_empty());

    // A registration that names some other process is not trusted, so
    // only the CLI is left to ask.
    fake.register("third", CLI_VERSION);
    let mut registration = registration(&fake.scratch.0);
    registration["pid"] = json!(1);
    std::fs::write(registration_path(&fake.scratch.0), registration.to_string()).unwrap();
    assert_eq!(session.title().await.unwrap(), None);
    assert_eq!(
        fake.cli_calls(),
        [json!(["api", "GET", "/api/session/ses_root"])]
    );
}

#[cfg(unix)]
async fn summaries_use_the_stateless_daemon_route() {
    use patterm_harness::auto_summary::{
        SUMMARY_SYSTEM_PROMPT, SummaryContext, SummaryError, SummaryMode, SummaryRequest,
        SummaryRunner,
    };
    use patterm_protocol::auto_summaries::{AutoSummarySettings, SummaryModels, SummaryProvider};
    use std::future::pending;

    let fake = Fake::start("opencode-summary").await;
    let client = fake.client();
    let runner = SummaryRunner::new(&Default::default());
    let settings = AutoSummarySettings {
        provider: SummaryProvider::Opencode,
        models: SummaryModels {
            opencode: "openai/synthetic-model".into(),
            ..SummaryModels::default()
        },
        ..AutoSummarySettings::default()
    };
    let context = SummaryContext::default();
    let executable = fake.scratch.0.join("discovered-cli");
    let request = || SummaryRequest {
        executable: Some(&executable),
        settings: &settings,
        context: &context,
        text: "synthetic input",
        mode: SummaryMode::Summary,
        opencode: Some(&client),
    };
    fake.stub(
        "POST /api/generate",
        json!({"data":{"text":"{\"summary\":\"patterm okay\"}"}}),
    );
    let result = runner.run(request(), pending()).await.unwrap();
    assert_eq!(result.result.expect("summary").summary, "patterm okay");
    assert_eq!(fake.log(), ["GET /api/info", "POST /api/generate"]);
    assert_eq!(
        fake.sent("POST /api/generate"),
        [json!({
            "model": {"providerID":"openai","id":"synthetic-model"},
            "prompt": format!("{SUMMARY_SYSTEM_PROMPT}\n\n{{\"terminal_output\":\"synthetic input\"}}")
        })]
    );
    fake.reply(
        "POST /api/generate",
        Reply::Json(500, json!({"error":"synthetic diagnostic"})),
    );
    let Err(error) = runner.run(request(), pending()).await else {
        panic!("the daemon error must fail the summary");
    };
    assert_eq!(
        error.to_string(),
        "Summary failed. Update OpenCode and check its OpenAI login and model access."
    );
    fake.reply("POST /api/generate", Reply::Json(404, Value::Null));
    assert!(matches!(
        runner.run(request(), pending()).await,
        Err(SummaryError::OpenCodeUnavailable)
    ));
    assert!(fake.cli_calls().is_empty());

    // The decoded text is capped at 16 KiB even when the envelope itself is
    // small enough for the generic response bound.
    let route = "POST /api/generate";
    let at_limit = "x".repeat(16 * 1024);
    fake.stub(route, json!({"data": {"text": at_limit}}));
    assert_eq!(
        client
            .generate("openai", "synthetic-model", "synthetic prompt")
            .await
            .unwrap()
            .as_deref(),
        Some(at_limit.as_str())
    );
    let over = "x".repeat(16 * 1024 + 1);
    fake.stub(route, json!({"data": {"text": over}}));
    assert_eq!(
        client
            .generate("openai", "synthetic-model", "synthetic prompt")
            .await
            .unwrap_err()
            .to_string(),
        "Summary output exceeded the limit."
    );

    // Escaping makes the envelope larger than the text; a payload within the
    // decoded cap still arrives intact.
    let escaped = "\n\"\\".repeat(16 * 1024 / 3);
    assert!(escaped.len() < 16 * 1024);
    fake.stub(route, json!({"data": {"text": escaped}}));
    assert_eq!(
        client
            .generate("openai", "synthetic-model", "synthetic prompt")
            .await
            .unwrap()
            .as_deref(),
        Some(escaped.as_str())
    );

    // A small text inside a runaway envelope fails at the envelope bound.
    let padding = "p".repeat(7 * 16 * 1024);
    fake.stub(route, json!({"data": {"text": "ok"}, "padding": padding}));
    assert_eq!(
        client
            .generate("openai", "synthetic-model", "synthetic prompt")
            .await
            .unwrap_err()
            .to_string(),
        "Summary output exceeded the limit."
    );

    // Cancellation after the daemon admits the request still ends the run;
    // dropping the future drops the connection.
    fake.reply(route, Reply::Stall);
    let admitted = fake
        .log()
        .iter()
        .filter(|called| called.as_str() == route)
        .count();
    let cancelled = async {
        loop {
            let calls = fake
                .log()
                .iter()
                .filter(|called| called.as_str() == route)
                .count();
            if calls > admitted {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    assert!(matches!(
        runner.run(request(), cancelled).await,
        Err(SummaryError::Cancelled)
    ));
}

async fn cli_stands_in_without_a_daemon() {
    let fake = Fake::start("opencode-cli").await;
    std::fs::remove_file(registration_path(&fake.scratch.0)).unwrap();
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));

    session.interrupt(true).await.unwrap();
    assert_eq!(
        fake.cli_calls(),
        [json!([
            "api",
            "POST",
            "/api/session/ses_root/interrupt?resume=true"
        ])]
    );
    assert!(fake.log().is_empty());

    // A body would be readable in the process list, so one is never handed
    // to the CLI: the request fails without having run.
    let memory = MemoryUpdate {
        changes: "private".into(),
        full: true,
        snapshot: Box::new(String::new),
    };
    let error = session.update_memory(memory).await.unwrap_err();
    assert!(
        matches!(
            error,
            OpenCodeError::Command {
                definitive: true,
                ..
            }
        ),
        "{error:?}"
    );
    assert!(error.to_string().contains("was not found"), "{error}");
    assert_eq!(fake.cli_calls().len(), 1);

    // A failure shows OpenCode's own message and status, never the output:
    // it can echo the request.
    let failure = "{\"_tag\":\"NotFoundError\",\"message\":\"Session not found\"}\nHTTP 404 for --data secret";
    std::fs::write(fake.scratch.0.join("cli-fails"), failure).unwrap();
    let error = session.interrupt(false).await.unwrap_err();
    assert_eq!(error.to_string(), "Session not found");
    assert!(matches!(
        error,
        OpenCodeError::Command {
            status: Some(404),
            definitive: false,
            ..
        }
    ));
    assert!(!format!("{error:?}").contains("secret"));
}

async fn snapshot_nests_subagents_and_lists_tasks() {
    let fake = Fake::start("opencode-snapshot").await;
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));
    let tool = json!({
        "type": "tool", "id": "call_1", "name": "task",
        "state": {
            "status": "running",
            "input": { "description": "Explore the repo", "agent": "explore" },
            "metadata": { "sessionID": "ses_child" },
        },
    });
    let reply = json!({
        "id": "msg_2", "type": "assistant", "content": [{ "type": "text", "text": "On it" }, tool],
        "tokens": { "input": 100, "cache": { "read": 20, "write": 5 } },
        "model": { "providerID": "anthropic", "id": "claude" },
        "time": { "created": 1_700_000_000_000_u64 },
    });
    // Newest first, as the daemon lists them.
    fake.stub("GET /api/session/ses_root/message", json!({ "data": [reply, { "id": "msg_1", "type": "user" }], "cursor": { "next": "older" } }));
    fake.stub("GET /api/session/ses_child/message", json!({ "data": [{ "id": "msg_c2", "type": "assistant", "content": [{ "type": "text", "text": "Found it" }] }, { "id": "msg_c1", "type": "user" }] }));
    fake.stub("GET /api/session/active", json!({ "data": { "ses_root": { "type": "running" }, "ses_child": { "type": "running" } } }));
    fake.stub("GET /api/session/ses_root", json!({ "data": { "tokens": { "input": 1000, "output": 50, "reasoning": 5, "cache": { "read": 10, "write": 0 } }, "cost": 0.5 } }));
    fake.stub("GET /api/model", json!({ "data": [{ "providerID": "anthropic", "id": "claude", "limit": { "context": 200_000 } }] }));
    fake.stub(
        "GET /api/session/ses_root/form",
        json!({ "data": [{ "id": "frm_1", "sessionID": "ses_root" }] }),
    );

    let snapshot = session.snapshot().await.unwrap();
    let ids = |rows: &[Value]| rows.iter().map(|row| row["id"].clone()).collect::<Vec<_>>();
    assert_eq!(ids(&snapshot.rows), ["msg_1", "msg_2"]);
    assert_eq!(
        (snapshot.truncated, snapshot.cursor.as_deref()),
        (false, Some("older"))
    );
    // A form with no permission beside it is a question, and wins over work.
    assert_eq!(snapshot.status, Some(OpenCodeStatus::Question));
    let nested = &snapshot.subagents[0];
    assert_eq!(
        (
            nested.subagent.session_id.as_str(),
            nested.subagent.message_id.as_str(),
            nested.subagent.tool_call_id.as_str()
        ),
        ("ses_child", "msg_2", "call_1")
    );
    assert_eq!(ids(&nested.rows), ["msg_c1", "msg_c2"]);
    let task = &snapshot.tasks[0];
    assert_eq!(
        (task.id.as_str(), task.label.as_str(), task.kind.as_str()),
        ("ses_child", "Explore the repo", "explore")
    );
    assert_eq!((task.status, task.stoppable), (TaskStatus::Running, true));
    assert!(task.native);
    assert!(task.parent_native_id.is_none());
    assert_eq!(task.tool_ids, vec!["msg_2-1".to_owned()]);
    assert!(task.readable);
    let usage = &snapshot.usage;
    assert_eq!(
        (usage.context_tokens, usage.context_window),
        (Some(125), Some(200_000))
    );
    assert_eq!(
        (usage.input_tokens, usage.output_tokens, usage.cost_usd),
        (Some(1010), Some(55), Some(0.5))
    );
    assert!(usage.last_model_activity_at.is_some());

    let mut projection = patterm_harness::opencode::OpenCodeProjection::new(SESSION, None);
    projection.seed(&snapshot);
    let view = projection.snapshot(snapshot);
    assert_eq!(view.history_cursor.as_deref(), Some("older"));
    let child = view
        .messages
        .iter()
        .find(|row| row.id == "msg_c2-0")
        .unwrap();
    assert_eq!(child.parent_id.as_deref(), Some("msg_2-1"));
    assert_eq!(child.text, "Found it");
    let view_task = &view.tasks[0];
    assert_eq!(view_task.detail, None);
    assert!(view_task.stoppable);
    assert_eq!(
        view_task.native_agent,
        Some(patterm_harness::projection::NativeAgent {
            parent_native_id: None,
            tool_ids: vec!["msg_2-1".into()],
            readable: true,
        })
    );

    // A subagent is stopped on its own session, and only this session's.
    session.stop_task("ses_child").await.unwrap();
    assert!(
        fake.log()
            .contains(&"POST /api/session/ses_child/interrupt".to_owned())
    );
    assert!(session.stop_task("ses_other").await.is_err());
}

async fn native_agents_merge_listed_children_and_loaded_lineage() {
    let fake = Fake::start("opencode-native-agents").await;
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));
    let now = 1_700_000_000_000_u64;
    let old = 1_600_000_000_000_u64;
    let tool = |id: &str, description: &str, child: &str| {
        json!({
            "type": "tool", "id": id, "name": "subagent",
            "state": {
                "status": "completed",
                "input": { "description": description, "agent": "explore" },
                "metadata": { "sessionID": child },
            },
        })
    };
    let first = json!({
        "id": "msg_2", "type": "assistant",
        "content": [
            { "type": "text", "text": "Delegating" },
            tool("call_review", "Review\n  the diff", "ses_tool"),
        ],
        "time": { "created": now + 1_000 },
    });
    let second = json!({
        "id": "msg_3", "type": "assistant",
        "content": [tool("call_follow", "Review the diff follow-up", "ses_tool")],
        "time": { "created": now + 2_000 },
    });
    let shell = json!({
        "id": "msg_4", "type": "assistant",
        "content": [{
            "type": "tool", "id": "call_shell", "name": "shell",
            "state": {
                "status": "running",
                "input": { "command": "sleep 1", "background": true },
                "metadata": { "shellID": "sh_bg" },
            },
        }],
        "time": { "created": now + 3_000 },
    });
    let user = json!({
        "id": "msg_1", "type": "user",
        "content": [{ "type": "text", "text": "Go" }],
        "time": { "created": now },
    });
    fake.stub(
        "GET /api/session/ses_root/message",
        json!({ "data": [shell, second, first, user], "cursor": {} }),
    );
    let grand_tool = json!({
        "id": "msg_c2", "type": "assistant",
        "content": [
            { "type": "text", "text": "Looking" },
            {
                "type": "tool", "id": "call_grand", "name": "subagent",
                "state": {
                    "status": "completed",
                    "input": { "description": "Find\n  files", "agent": "general" },
                    "metadata": { "sessionID": "ses_grand" },
                },
            },
        ],
        "time": { "created": now + 2_500 },
    });
    fake.stub(
        "GET /api/session/ses_tool/message",
        json!({
            "data": [
                grand_tool,
                { "id": "msg_c1", "type": "user", "content": [{ "type": "text", "text": "Review" }] },
            ],
            "cursor": {},
        }),
    );
    fake.stub(
        "GET /api/session",
        json!({
            "data": [
                {
                    "id": "ses_tool", "parentID": "ses_root", "title": "Review the diff",
                    "agent": "explore", "outcome": "succeeded",
                    "time": { "created": now + 500, "updated": now + 2_000 },
                },
                {
                    "id": "ses_cmd", "parentID": "ses_root", "title": "Command\n audit",
                    "agent": "general", "outcome": "succeeded",
                    "time": { "created": now + 1_500, "updated": now + 2_500 },
                },
                {
                    "id": "ses_grand", "parentID": "ses_tool", "title": "Find files",
                    "agent": "general", "outcome": "succeeded",
                    "time": { "created": now + 1_800, "updated": now + 3_000 },
                },
                {
                    "id": "ses_codemode", "parentID": "ses_root",
                    "title": "Raw prompt first line should not be a label",
                    "agent": "general", "outcome": "succeeded",
                    "metadata": { "codemodeAgent": { "childID": "ses_codemode" } },
                    "time": { "created": now + 1_600, "updated": now + 2_600 },
                },
                {
                    "id": "ses_old", "parentID": "ses_root", "title": "Old child",
                    "agent": "general", "outcome": "succeeded",
                    "time": { "created": old, "updated": old },
                },
                {
                    "id": "ses_foreign", "parentID": "ses_elsewhere", "title": "Foreign",
                    "agent": "general", "outcome": "succeeded",
                    "time": { "created": now + 100, "updated": now + 100 },
                },
            ],
            "cursor": {},
        }),
    );
    fake.stub(
        "GET /api/session/active",
        json!({ "data": {
            "ses_root": { "type": "running" },
            "ses_tool": { "type": "running" },
            "ses_grand": { "type": "running" },
        } }),
    );
    fake.stub(
        "GET /api/shell",
        json!({ "data": [{ "id": "sh_bg", "status": "running", "metadata": { "sessionID": "ses_root" } }] }),
    );
    fake.stub(
        "GET /api/session/ses_grand",
        json!({ "data": { "id": "ses_grand", "parentID": "ses_tool" } }),
    );
    fake.stub(
        "GET /api/session/ses_grand/message",
        json!({ "data": [{
            "id": "msg_g", "type": "assistant",
            "content": [{ "type": "text", "text": "Grand done" }],
            "time": { "created": now + 3_500 },
        }], "cursor": {} }),
    );

    let snapshot = session.snapshot().await.unwrap();
    {
        let task = |id: &str| {
            snapshot
                .tasks
                .iter()
                .find(|task| task.id.as_str() == id)
                .unwrap_or_else(|| panic!("missing task {id}"))
        };
        let tool_task = task("ses_tool");
        assert_eq!(
            (
                tool_task.label.as_str(),
                tool_task.kind.as_str(),
                tool_task.status,
                tool_task.stoppable,
            ),
            ("Review the diff", "explore", TaskStatus::Running, true)
        );
        assert_eq!(
            (
                tool_task.native,
                tool_task.parent_native_id.as_deref(),
                tool_task.tool_ids.clone(),
                tool_task.readable,
            ),
            (
                true,
                None,
                vec!["msg_2-1".to_owned(), "msg_3-0".to_owned()],
                true,
            )
        );
        let cmd_task = task("ses_cmd");
        assert_eq!(
            (
                cmd_task.label.as_str(),
                cmd_task.kind.as_str(),
                cmd_task.status,
                cmd_task.stoppable,
            ),
            ("Command audit", "general", TaskStatus::Completed, false)
        );
        assert_eq!(
            (
                cmd_task.native,
                cmd_task.parent_native_id.as_deref(),
                cmd_task.tool_ids.clone(),
                cmd_task.readable,
            ),
            (true, None, Vec::<String>::new(), true)
        );
        let grand_task = task("ses_grand");
        assert_eq!(
            (
                grand_task.label.as_str(),
                grand_task.kind.as_str(),
                grand_task.status,
                grand_task.stoppable,
            ),
            ("Find files", "general", TaskStatus::Running, false)
        );
        assert_eq!(
            (
                grand_task.native,
                grand_task.parent_native_id.as_deref(),
                grand_task.tool_ids.clone(),
                grand_task.readable,
            ),
            (true, Some("ses_tool"), vec!["msg_c2-1".to_owned()], true,)
        );
        let codemode_task = task("ses_codemode");
        assert_eq!(
            (codemode_task.label.as_str(), codemode_task.kind.as_str()),
            ("general", "general")
        );
        assert_eq!(
            (
                codemode_task.native,
                codemode_task.parent_native_id.as_deref(),
                codemode_task.tool_ids.len(),
                codemode_task.readable,
            ),
            (true, None, 0, true)
        );
        let shell_task = task("sh_bg");
        assert_eq!(
            (
                shell_task.native,
                shell_task.parent_native_id.as_deref(),
                shell_task.tool_ids.len(),
                shell_task.readable,
                shell_task.stoppable,
                shell_task.status,
            ),
            (false, None, 0, false, false, TaskStatus::Running)
        );
        assert!(
            snapshot
                .tasks
                .iter()
                .all(|task| task.id.as_str() != "ses_old")
        );
        assert!(
            snapshot
                .tasks
                .iter()
                .all(|task| task.id.as_str() != "ses_foreign")
        );
    }

    // A deeper child is readable through verified lineage, but not directly stoppable.
    let output = session.task_output("ses_grand", None).await.unwrap();
    let patterm_harness::opencode::TaskOutput::Messages { rows, .. } = output else {
        panic!("expected grandchild messages");
    };
    assert_eq!(rows[0]["id"].as_str(), Some("msg_g"));
    let error = session.stop_task("ses_grand").await.unwrap_err();
    assert!(error.to_string().contains("does not belong"), "{error}");
    // A direct child found only through the session list can still be interrupted.
    session.stop_task("ses_cmd").await.unwrap();
    assert!(
        fake.log()
            .contains(&"POST /api/session/ses_cmd/interrupt".to_owned())
    );

    let mut projection = patterm_harness::opencode::OpenCodeProjection::new(SESSION, None);
    projection.seed(&snapshot);
    let view = projection.snapshot(snapshot);
    let view_task = |id: &str| {
        view.tasks
            .iter()
            .find(|task| task.id.as_str() == id)
            .unwrap_or_else(|| panic!("missing view task {id}"))
    };
    assert!(view_task("ses_tool").detail.is_none());
    assert_eq!(
        view_task("ses_tool").native_agent,
        Some(patterm_harness::projection::NativeAgent {
            parent_native_id: None,
            tool_ids: vec!["msg_2-1".into(), "msg_3-0".into()],
            readable: true,
        })
    );
    assert_eq!(
        view_task("ses_grand").native_agent,
        Some(patterm_harness::projection::NativeAgent {
            parent_native_id: Some("ses_tool".into()),
            tool_ids: vec!["msg_c2-1".into()],
            readable: true,
        })
    );
    assert_eq!(
        view_task("ses_cmd")
            .native_agent
            .as_ref()
            .unwrap()
            .tool_ids
            .len(),
        0
    );
    assert!(view_task("sh_bg").native_agent.is_none());
    // Child rows from the loaded transcript still nest for older clients; the
    // grandchild's own transcript is not copied into the root snapshot.
    let nested = view
        .messages
        .iter()
        .find(|row| row.id == "msg_c2-1")
        .expect("child transcript rows remain available to older clients");
    assert_eq!(nested.parent_id.as_deref(), Some("msg_3-0"));
    assert!(
        view.messages
            .iter()
            .all(|row| row.parent_id.as_deref() != Some("msg_c2-1"))
    );
}

async fn controls_follow_the_native_session() {
    let fake = Fake::start("opencode-controls").await;
    let client = fake.client();
    let spec = SessionSpec {
        model: Some("openai/gpt".into()),
        reasoning: Some("low".into()),
        ..fake.spec(SESSION)
    };
    let (session, _events) = client.session(spec);
    let models = json!({ "data": [
        { "providerID": "anthropic", "id": "claude", "name": "Claude", "variants": [{ "id": "high" }, { "id": "max", "name": "Maximum" }] },
        { "providerID": "openai", "id": "gpt" },
        { "providerID": "openai", "id": "old", "enabled": false },
    ] });
    fake.stub("GET /api/model", models);
    fake.stub(
        "GET /api/provider",
        json!({ "data": [{ "id": "anthropic", "name": "Anthropic" }] }),
    );
    fake.stub("GET /api/agent", json!({ "data": [{ "id": "build", "name": "Build" }, { "id": "explore", "mode": "subagent" }] }));
    fake.stub("GET /api/command", json!({ "data": [{ "name": "goal" }, { "name": "review", "description": "Review changes" }] }));

    // Until the native session reports a model, the launch's stands.
    let controls = session.controls().await.unwrap();
    assert_eq!(
        (controls.model.as_str(), controls.variant.as_str()),
        ("openai/gpt", "low")
    );
    let listed: Vec<_> = controls
        .models
        .iter()
        .map(|model| {
            (
                model.value.as_str(),
                model.label.as_str(),
                model.provider.as_str(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("anthropic/claude", "Claude", "Anthropic"),
            ("openai/gpt", "openai/gpt", "openai")
        ]
    );
    assert_eq!(controls.agent.as_deref(), Some("build"));
    assert_eq!(controls.agents.len(), 1);
    assert!(controls.goals);
    let commands: Vec<_> = controls
        .commands
        .iter()
        .map(|command| command.name.as_str())
        .collect();
    assert_eq!(
        commands,
        [
            "compact", "undo", "redo", "rename", "shell", "goal", "review"
        ]
    );

    // The native session is authoritative once it does.
    fake.stub("GET /api/session/ses_root", json!({ "data": { "model": { "providerID": "anthropic", "id": "claude", "variant": "high" } } }));
    let live = session.controls().await.unwrap();
    assert_eq!(
        (live.model.as_str(), live.variant.as_str()),
        ("anthropic/claude", "high")
    );
    let variants: Vec<_> = live
        .variants
        .iter()
        .map(|variant| (variant.value.as_str(), variant.label.as_str()))
        .collect();
    assert_eq!(variants, [("high", "High"), ("max", "Maximum")]);
    assert_ne!(live.revision, controls.revision);

    session
        .configure(OpenCodeSetting::Variant("max".into()))
        .await
        .unwrap();
    session
        .configure(OpenCodeSetting::Variant("default".into()))
        .await
        .unwrap();
    assert_eq!(
        fake.sent("POST /api/session/ses_root/model"),
        [
            json!({ "model": { "providerID": "anthropic", "id": "claude", "variant": "max" } }),
            json!({ "model": { "providerID": "anthropic", "id": "claude" } }),
        ]
    );
    assert!(
        session
            .configure(OpenCodeSetting::Variant("silly".into()))
            .await
            .is_err()
    );
    assert!(
        session
            .configure(OpenCodeSetting::Model("claude".into()))
            .await
            .is_err()
    );

    // Built-ins are session calls; anything else is the daemon's command.
    session.command("rename", " Build fix ").await.unwrap();
    assert_eq!(
        fake.sent("PATCH /api/session/ses_root"),
        [json!({ "title": "Build fix" })]
    );
    fake.stub(
        "GET /api/session/active",
        json!({ "data": { "ses_root": { "type": "running" } } }),
    );
    let error = session.command("undo", "").await.unwrap_err();
    assert!(
        error.to_string().contains("Stop the running turn"),
        "{error}"
    );
    fake.tools_connected();
    session
        .goal(GoalAction::Set("ship it".into()))
        .await
        .unwrap();
    session.goal(GoalAction::Pause).await.unwrap();
    assert_eq!(
        fake.sent("POST /api/session/ses_root/command"),
        [
            json!({ "name": "goal", "text": "ship it", "delivery": "queue" }),
            json!({ "name": "goal", "text": "pause", "delivery": "queue" }),
        ]
    );
    // As for prompts, a 4xx answer cannot have run.
    let refusal = json!({ "_tag": "BusyError", "message": "Nothing to compact" });
    fake.reply(
        "POST /api/session/ses_root/compact",
        Reply::Json(409, refusal),
    );
    let error = session.compact().await.unwrap_err();
    assert!(matches!(
        error,
        OpenCodeError::Command {
            definitive: true,
            status: Some(409),
            ..
        }
    ));
}

async fn memory_changes_rebase_past_their_limit() {
    let fake = Fake::start("opencode-memory").await;
    let client = fake.client();
    let (session, _events) = client.session(fake.spec(SESSION));
    let update = |changes: &str| MemoryUpdate {
        changes: changes.into(),
        full: false,
        snapshot: Box::new(|| "everything".into()),
    };
    let entries = "/api/experimental/session/ses_root/instructions/entries";
    let changes = format!("PUT {entries}/patterm-memory-changes");

    session.update_memory(update("first")).await.unwrap();
    session.update_memory(update("second")).await.unwrap();
    session.update_memory(update("")).await.unwrap();
    assert_eq!(
        fake.sent(&changes),
        [
            json!({ "value": "first" }),
            json!({ "value": "first\n\nsecond" })
        ]
    );

    // Past the limit the whole memory replaces the baseline and the changes
    // start over.
    session
        .update_memory(update(&"x".repeat(2048)))
        .await
        .unwrap();
    assert_eq!(
        fake.sent(&format!("PUT {entries}/patterm-memory")),
        [json!({ "value": "everything" })]
    );
    assert_eq!(
        fake.sent(&format!("DELETE {entries}/patterm-memory-changes"))
            .len(),
        1
    );
    session.update_memory(update("third")).await.unwrap();
    assert_eq!(fake.sent(&changes)[2], json!({ "value": "third" }));
}

async fn bridge_token_is_persistent_and_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("opencode-token");
    let path = scratch.0.join("opencode-bridge-token");
    let token = BridgeToken::persistent(&scratch.0).unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // Bridge clients the daemon already runs keep working after a restart.
    assert!(
        BridgeToken::persistent(&scratch.0)
            .unwrap()
            .matches(token.as_str())
    );
    assert!(!token.matches("another"));

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    let error = BridgeToken::persistent(&scratch.0).err().unwrap();
    assert_eq!(
        error.to_string(),
        "OpenCode bridge token must be an owner-only file"
    );

    std::fs::remove_file(&path).unwrap();
    std::fs::write(scratch.0.join("elsewhere"), token.as_str()).unwrap();
    std::os::unix::fs::symlink(scratch.0.join("elsewhere"), &path).unwrap();
    assert!(matches!(
        BridgeToken::persistent(&scratch.0),
        Err(OpenCodeError::Token(_))
    ));
}
