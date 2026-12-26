//! The Codex driver against a scripted fake app-server on a Unix socket.

#![cfg(unix)]
#![expect(clippy::unwrap_used, reason = "a fake that misbehaves fails its test")]

mod support;

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use patterm_harness::codex::{
    CodexDriver, CodexError, CodexEvent, CodexLaunch, CodexPrompt, CodexSettings, CodexStatus,
    RemoteConfig, RequestKind, identity_file,
};
use patterm_harness::{Admission, Delivery, Event, PermissionReply};
use serde_json::{Value, json};
use support::Scratch;
use tokio::sync::mpsc::UnboundedReceiver;

const IDENTITY: &str = "fake-identity-canary";

fn main() -> ExitCode {
    support::main(
        fake::run,
        &[
            ("snapshot_reads", || Box::pin(snapshot_reads())),
            ("starts_and_keeps_identity_off_argv", || {
                Box::pin(starts_and_keeps_identity_off_argv())
            }),
            ("refuses_identity_in_config", || {
                Box::pin(refuses_identity_in_config())
            }),
            ("unmaterialised_resume_starts_fresh", || {
                Box::pin(unmaterialised_resume_starts_fresh())
            }),
            ("guard_has_the_last_word", || {
                Box::pin(guard_has_the_last_word())
            }),
            ("prompt_runs_a_turn", || Box::pin(prompt_runs_a_turn())),
            ("completed_turn_is_not_revived", || {
                Box::pin(completed_turn_is_not_revived())
            }),
            ("interrupt_waits_for_turn_started", || {
                Box::pin(interrupt_waits_for_turn_started())
            }),
            (
                "approval_answer_shape",
                || Box::pin(approval_answer_shape()),
            ),
            ("turn_end_closes_unanswered_requests", || {
                Box::pin(turn_end_closes_unanswered_requests())
            }),
            ("unknown_requests_are_declined", || {
                Box::pin(unknown_requests_are_declined())
            }),
            ("subagent_keeps_agent_working", || {
                Box::pin(subagent_keeps_agent_working())
            }),
            ("native_subagent_ownership", || {
                Box::pin(native_subagent_ownership())
            }),
            ("realtime_bridges_offer_answer_and_notifications", || {
                Box::pin(realtime_bridges_offer_answer_and_notifications())
            }),
            ("realtime_dropped_start_releases_the_waiter", || {
                Box::pin(realtime_dropped_start_releases_the_waiter())
            }),
            ("stop_does_not_wait_for_a_command", || {
                Box::pin(stop_does_not_wait_for_a_command())
            }),
            ("realtime_socket_start_error_releases_the_waiter", || {
                Box::pin(realtime_socket_start_error_releases_the_waiter())
            }),
            ("remote_sandbox_launch_turn_resume_and_disconnect", || {
                Box::pin(remote_sandbox_launch_turn_resume_and_disconnect())
            }),
            (
                "auto_approval_managed_sets_user_reviewer_and_toggles_live",
                || Box::pin(auto_approval_managed_sets_user_reviewer_and_toggles_live()),
            ),
        ],
    )
}

type Events = UnboundedReceiver<Event<CodexEvent>>;

async fn start(scratch: &Scratch) -> (CodexDriver, Events) {
    CodexDriver::start(launch(scratch)).await.unwrap()
}

fn launch(scratch: &Scratch) -> CodexLaunch {
    let runtime = scratch.0.join("run");
    CodexLaunch {
        executable: support::executable(),
        cwd: scratch.0.clone(),
        // The identity file's path reaches the MCP server through the
        // environment, named by env_vars.
        env: vec![
            (support::FAKE.into(), "codex".into()),
            (
                "PATTERM_MCP_IDENTITY_FILE".into(),
                identity_file(&runtime).display().to_string(),
            ),
        ],
        config: vec!["mcp_servers.patterm.env_vars=[\"PATTERM_MCP_IDENTITY_FILE\"]".into()],
        runtime_dir: runtime,
        identity: Some(IDENTITY.into()),
        resume_id: None,
        context: "Be brief.".into(),
        settings: CodexSettings::default(),
        capture: None,
        remote: None,
    }
}

async fn next(events: &mut Events, matches: impl Fn(&CodexEvent) -> bool) -> CodexEvent {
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

fn notification<'a>(event: &'a CodexEvent, name: &str) -> Option<&'a Value> {
    match event {
        CodexEvent::Notification { method, params } if method == name => Some(params),
        _ => None,
    }
}

async fn turn_completed(events: &mut Events) -> Value {
    let event = next(events, |event| {
        notification(event, "turn/completed").is_some()
    })
    .await;
    notification(&event, "turn/completed").unwrap().clone()
}

fn prompt(text: &str) -> CodexPrompt {
    CodexPrompt {
        text: text.into(),
        ..CodexPrompt::default()
    }
}

async fn realtime_bridges_offer_answer_and_notifications() {
    use patterm_protocol::harness_host::{
        RealtimeInitialItem, RealtimeStart, RealtimeTransport, RealtimeVoiceOptions,
    };

    let scratch = Scratch::new("codex-realtime");
    let (driver, mut events) = start(&scratch).await;
    let answer = driver
        .realtime_start(RealtimeStart {
            transport: RealtimeTransport::Webrtc {
                sdp: "offer-sdp".into(),
            },
            voice: Some("cove".into()),
            options: Some(RealtimeVoiceOptions {
                prompt: Some("synthetic prompt".into()),
                ..RealtimeVoiceOptions::default()
            }),
            initial_items: vec![RealtimeInitialItem {
                role: "developer".into(),
                text: "synthetic brief".into(),
            }],
        })
        .await
        .unwrap();
    assert_eq!(answer["sdp"], "answer-sdp");
    driver.realtime_append_text("synthetic text").await.unwrap();
    let event = next(&mut events, |event| {
        notification(event, "thread/realtime/transcript/done").is_some()
    })
    .await;
    assert_eq!(
        notification(&event, "thread/realtime/transcript/done").unwrap()["text"],
        "synthetic text"
    );
    driver.realtime_stop().await.unwrap();
    let websocket = driver
        .realtime_start(RealtimeStart {
            transport: RealtimeTransport::Websocket,
            voice: None,
            options: None,
            initial_items: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(websocket["threadId"], "thread-1");
    driver
        .realtime_append_audio(patterm_protocol::harness_host::RealtimeAudioChunk {
            data: "c3ludGhldGlj".into(),
            sample_rate: 16_000,
            num_channels: 1,
            samples_per_channel: Some(4),
            item_id: None,
        })
        .await
        .unwrap();
    let event = next(&mut events, |event| {
        notification(event, "thread/realtime/outputAudio/delta").is_some()
    })
    .await;
    assert_eq!(
        notification(&event, "thread/realtime/outputAudio/delta").unwrap()["audio"]["data"],
        "c3ludGhldGlj"
    );
    driver.realtime_stop().await.unwrap();
    driver.stop().await;
}

async fn realtime_dropped_start_releases_the_waiter() {
    use patterm_protocol::harness_host::{RealtimeStart, RealtimeTransport};

    let scratch = Scratch::new("codex-realtime-drop");
    let (driver, _events) = start(&scratch).await;
    let dropped = tokio::time::timeout(
        Duration::from_millis(150),
        driver.realtime_start(RealtimeStart {
            transport: RealtimeTransport::Webrtc {
                sdp: "no-answer".into(),
            },
            voice: None,
            options: None,
            initial_items: Vec::new(),
        }),
    )
    .await;
    assert!(dropped.is_err(), "the unanswered start should be dropped");
    let answer = driver
        .realtime_start(RealtimeStart {
            transport: RealtimeTransport::Webrtc {
                sdp: "retry-sdp".into(),
            },
            voice: None,
            options: None,
            initial_items: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(answer["sdp"], "answer-sdp");
    driver.realtime_stop().await.unwrap();
    driver.stop().await;
}

async fn stop_does_not_wait_for_a_command() {
    use patterm_protocol::harness_host::{RealtimeStart, RealtimeTransport};

    let scratch = Scratch::new("codex-stop-busy");
    let (driver, _events) = start(&scratch).await;
    let waiting = driver.realtime_start(RealtimeStart {
        transport: RealtimeTransport::Webrtc {
            sdp: "no-answer".into(),
        },
        voice: None,
        options: None,
        initial_items: Vec::new(),
    });
    tokio::pin!(waiting);
    let early = tokio::time::timeout(Duration::from_millis(150), &mut waiting).await;
    assert!(early.is_err(), "the command is still under way");
    driver.stop().await;
    assert_eq!(driver.snapshot().status, CodexStatus::Exited);
}

async fn realtime_socket_start_error_releases_the_waiter() {
    use patterm_protocol::harness_host::{RealtimeStart, RealtimeTransport};

    let scratch = Scratch::new("codex-realtime-error");
    let (driver, _events) = start(&scratch).await;
    let error = driver
        .realtime_start(RealtimeStart {
            transport: RealtimeTransport::Websocket,
            voice: Some("fail".into()),
            options: None,
            initial_items: Vec::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "synthetic startup failed");
    let answer = driver
        .realtime_start(RealtimeStart {
            transport: RealtimeTransport::Websocket,
            voice: None,
            options: None,
            initial_items: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(answer["threadId"], "thread-1");
    driver.realtime_stop().await.unwrap();
    driver.stop().await;
}

// Use the real driver and projection against the fake Unix socket. Assert
// RPC counts, so the regression check is independent of machine speed.
async fn snapshot_reads() {
    use patterm_harness::codex::CodexProjection;
    use patterm_harness::projection::{Message, MessageKind, Role, Tool};
    use std::time::Instant;

    let scratch = Scratch::new("snapshot");
    let measure = std::env::var_os("PATTERM_BENCH_SWITCH").is_some();
    let mut config = launch(&scratch);
    if measure {
        config.env.push(("PATTERM_BENCH_SWITCH".into(), "1".into()));
    }
    let (driver, _events) = CodexDriver::start(config).await.unwrap();
    let mut projection = CodexProjection::new(driver.thread_id(), None);
    use patterm_harness::codex::CodexSetting;
    driver.configure(CodexSetting::Model("gpt-6.3-astra".into()));
    projection.refresh(&driver).await;
    let effort = projection
        .controls()
        .selectors
        .iter()
        .find(|s| s.id == "effort")
        .unwrap();
    assert_eq!(effort.options.last().unwrap().label, "Persistent");
    driver.configure(CodexSetting::Effort("persistent".into()));
    projection.refresh(&driver).await;
    let effort = projection
        .controls()
        .selectors
        .iter()
        .find(|s| s.id == "effort")
        .unwrap();
    assert_eq!(effort.value, "persistent");
    let counter = scratch.0.join("terminal-reads");
    std::fs::write(&counter, "0").unwrap();
    let mut reads = Vec::new();
    for (name, rows) in [("short", 10), ("long", 200), ("shell", 200)] {
        for n in projection.transcript().messages().len()..rows {
            let message = Message::new(
                format!("row-{n}"),
                Role::Assistant,
                MessageKind::Text,
                "x".repeat(512),
            );
            projection.transcript().upsert(message, false, false);
        }
        if name == "shell" {
            let mut command = Message::new("cmd", Role::Assistant, MessageKind::Tool, "");
            command.tool = Some(Tool {
                state: Some(json!("inProgress")),
                input: Some(json!({"command": "build"})),
                ..Tool::new("commandExecution")
            });
            projection.transcript().upsert(command, false, false);
        }
        let mut times = Vec::new();
        for _ in 0..if measure { 21 } else { 2 } {
            let start = Instant::now();
            projection.refresh(&driver).await;
            let refreshed = start.elapsed();
            let snapshot = projection.snapshot(&driver.snapshot());
            let projected = start.elapsed();
            let bytes = serde_json::to_vec(&snapshot).unwrap();
            times.push((
                start.elapsed(),
                refreshed,
                projected - refreshed,
                bytes.len(),
            ));
            assert_eq!(snapshot.messages.len(), rows);
            if name == "shell" {
                assert_eq!(projection.terminal("cmd"), Some("pid"));
                let shell = snapshot.tasks.iter().find(|task| task.id == "cmd").unwrap();
                assert!(shell.stoppable);
                assert!(shell.native_agent.is_none());
            }
        }
        let count: usize = std::fs::read_to_string(&counter).unwrap().parse().unwrap();
        reads.push(count);
        if measure {
            let cold = times.remove(0);
            times.sort_unstable();
            println!(
                "{name}: first={:?} warm p50={:?} (refresh={:?} project={:?} bytes={}) p95={:?} max={:?} cumulative_reads={count}",
                cold.0, times[9].0, times[9].1, times[9].2, times[9].3, times[18].0, times[19].0
            );
        }
    }
    driver.stop().await;
    assert_eq!(&reads[..2], &[0, 0]);
    assert!(reads[2] > 0);
}

async fn auto_approval_managed_sets_user_reviewer_and_toggles_live() {
    let scratch = Scratch::new("codex-auto-managed");
    let mut cfg = launch(&scratch);
    cfg.settings.auto_approval_managed = true;
    let (driver, _events) = CodexDriver::start(cfg).await.unwrap();
    let argv: Vec<String> =
        serde_json::from_str(&std::fs::read_to_string(scratch.0.join("argv.json")).unwrap())
            .unwrap();
    assert!(
        argv.iter().any(|a| a == "approval_policy=\"on-request\""),
        "managed Codex launch forces on-request approval_policy: {argv:?}"
    );
    assert!(
        argv.iter().any(|a| a == "approvals_reviewer=\"user\""),
        "managed Codex launch forces user approvals_reviewer: {argv:?}"
    );
    assert!(driver.snapshot().settings.auto_approval_managed);
    driver.configure(patterm_harness::codex::CodexSetting::AutoApprovalManaged(
        false,
    ));
    assert!(!driver.snapshot().settings.auto_approval_managed);
    driver.stop().await;
}

async fn starts_and_keeps_identity_off_argv() {
    let scratch = Scratch::new("codex-start");
    let (driver, mut events) = start(&scratch).await;
    assert_eq!(driver.thread_id(), "thread-1");
    let file = identity_file(&scratch.0.join("run"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), IDENTITY);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let argv = std::fs::read_to_string(scratch.0.join("argv.json")).unwrap();
    assert!(!argv.contains(IDENTITY), "{argv}");
    assert!(argv.contains("PATTERM_MCP_IDENTITY_FILE"), "{argv}");
    // The goal is read once at start.
    let goal = next(&mut events, |event| matches!(event, CodexEvent::Goal(_))).await;
    assert!(matches!(goal, CodexEvent::Goal(Some(goal)) if goal.objective == "ship it"));
    driver.stop().await;
    assert!(!file.exists());
}

async fn refuses_identity_in_config() {
    let scratch = Scratch::new("codex-leak");
    let mut launch = launch(&scratch);
    launch
        .config
        .push(format!("mcp_servers.x.env.TOKEN=\"{IDENTITY}\""));
    let error = CodexDriver::start(launch).await.err().unwrap();
    assert!(matches!(error, CodexError::IdentityInArgv));

    // Any other credential set inline is refused before app-server runs.
    let mut launch = self::launch(&scratch);
    launch
        .config
        .push("mcp_servers.vendor.env.API_TOKEN=\"credential-canary\"".into());
    let error = CodexDriver::start(launch).await.err().unwrap();
    assert!(
        matches!(error, CodexError::InlineMcpSecret(key) if key == "mcp_servers.vendor.env.API_TOKEN")
    );
    assert!(!scratch.0.join("argv.json").exists());
}

async fn unmaterialised_resume_starts_fresh() {
    let scratch = Scratch::new("codex-unmaterialised");
    let mut launch = launch(&scratch);
    launch.resume_id = Some("thread-absent".into());
    let error = CodexDriver::start(launch).await.err().unwrap();
    assert!(matches!(error, CodexError::Unmaterialised));

    // The same words with another code are a refusal, not an empty thread.
    let scratch = Scratch::new("codex-resume-refused");
    let mut launch = self::launch(&scratch);
    launch.resume_id = Some("thread-refused".into());
    let error = CodexDriver::start(launch).await.err().unwrap();
    assert!(matches!(error, CodexError::Start(_)));
}

async fn guard_has_the_last_word() {
    let scratch = Scratch::new("codex-guard");
    let (driver, mut events) = start(&scratch).await;
    // Withdrawn while it waited: nothing is sent.
    let withdrawn = driver
        .prompt(CodexPrompt {
            text: "hello".into(),
            guard: Some(Box::new(|| Admission::Dropped)),
            ..CodexPrompt::default()
        })
        .await;
    assert!(matches!(withdrawn, Err(CodexError::Withdrawn)));
    assert_eq!(driver.snapshot().status, CodexStatus::Idle);
    // Edited while it waited: the current text goes.
    driver
        .prompt(CodexPrompt {
            text: "stale".into(),
            guard: Some(Box::new(|| Admission::Send("approve".into()))),
            ..CodexPrompt::default()
        })
        .await
        .unwrap();
    next(&mut events, |event| matches!(event, CodexEvent::Opened(_))).await;
}

async fn prompt_runs_a_turn() {
    let scratch = Scratch::new("codex-prompt");
    let (driver, mut events) = start(&scratch).await;
    use patterm_harness::codex::CodexSetting;
    driver.configure(CodexSetting::Model("gpt-6.3-astra".into()));
    driver.configure(CodexSetting::Effort("persistent".into()));
    let turn = driver
        .prompt(CodexPrompt {
            text: "hello".into(),
            client_message_id: Some("client-1".into()),
            ..CodexPrompt::default()
        })
        .await
        .unwrap();
    // An accepted turn is working at once, before its turn/started.
    assert_eq!(driver.snapshot().status, CodexStatus::Working);
    assert_eq!(turn_completed(&mut events).await["turn"]["id"], turn);
    next(&mut events, |event| {
        matches!(
            event,
            CodexEvent::Status {
                status: CodexStatus::Idle,
                ..
            }
        )
    })
    .await;
    let snapshot = driver.snapshot();
    assert_eq!(snapshot.usage.context_tokens, Some(1200));
    assert_eq!(snapshot.active_turn, None);
    assert_eq!(
        driver.delivery("client-1").await.unwrap(),
        Delivery::Accepted
    );
    assert_eq!(
        driver.delivery("client-2").await.unwrap(),
        Delivery::Unknown
    );
}

async fn completed_turn_is_not_revived() {
    let scratch = Scratch::new("codex-race");
    let (driver, _events) = start(&scratch).await;
    // The fake finishes the turn before it answers turn/start.
    driver.prompt(prompt("race")).await.unwrap();
    let snapshot = driver.snapshot();
    assert_eq!(snapshot.active_turn, None);
    assert_eq!(snapshot.status, CodexStatus::Idle);
}

async fn interrupt_waits_for_turn_started() {
    let scratch = Scratch::new("codex-interrupt");
    let (driver, mut events) = start(&scratch).await;
    // The fake announces this turn late, and refuses an interrupt sent
    // before it does, as Codex does.
    driver.prompt(prompt("late start")).await.unwrap();
    driver.interrupt().await.unwrap();
    assert_eq!(
        turn_completed(&mut events).await["turn"]["status"],
        "interrupted"
    );
    let status = next(&mut events, |event| {
        matches!(event, CodexEvent::Status { .. })
    })
    .await;
    assert_eq!(
        status,
        CodexEvent::Status {
            status: CodexStatus::Idle,
            detail: Some("Interrupted".into())
        }
    );
}

async fn approval_answer_shape() {
    let scratch = Scratch::new("codex-approval");
    let (driver, mut events) = start(&scratch).await;
    driver.prompt(prompt("approve")).await.unwrap();
    let CodexEvent::Opened(request) =
        next(&mut events, |event| matches!(event, CodexEvent::Opened(_))).await
    else {
        unreachable!()
    };
    assert_eq!(request.kind, RequestKind::Approval);
    assert_eq!(request.id, "900");
    assert_eq!(driver.snapshot().status, CodexStatus::Permission);
    driver
        .answer_permission(&request.id, &PermissionReply::Always)
        .unwrap();
    let answered = next(&mut events, |event| {
        notification(event, "fake/answered").is_some()
    })
    .await;
    assert_eq!(
        notification(&answered, "fake/answered").unwrap()["result"],
        json!({ "decision": "acceptForSession" })
    );
    turn_completed(&mut events).await;
    assert!(driver.snapshot().pending.is_empty());
    assert!(matches!(
        driver.answer_permission(&request.id, &PermissionReply::Once),
        Err(CodexError::NotPending)
    ));
}

async fn turn_end_closes_unanswered_requests() {
    let scratch = Scratch::new("codex-abandon");
    let (driver, mut events) = start(&scratch).await;
    driver.prompt(prompt("abandon")).await.unwrap();
    next(&mut events, |event| matches!(event, CodexEvent::Opened(_))).await;
    // Closed follows the turn/completed that settled it.
    turn_completed(&mut events).await;
    let closed = next(&mut events, |event| {
        matches!(event, CodexEvent::Closed { .. })
    })
    .await;
    assert_eq!(
        closed,
        CodexEvent::Closed {
            request_id: "901".into()
        }
    );
    let snapshot = driver.snapshot();
    assert!(snapshot.pending.is_empty());
    assert_eq!(snapshot.status, CodexStatus::Idle);
}

async fn unknown_requests_are_declined() {
    let scratch = Scratch::new("codex-unknown");
    let (driver, mut events) = start(&scratch).await;
    driver.prompt(prompt("unknown request")).await.unwrap();
    let declined = next(&mut events, |event| {
        notification(event, "fake/declined").is_some()
    })
    .await;
    assert_eq!(
        notification(&declined, "fake/declined").unwrap()["code"],
        -32601
    );
    assert!(driver.snapshot().pending.is_empty());
}

async fn subagent_keeps_agent_working() {
    let scratch = Scratch::new("codex-subagent");
    let (driver, mut events) = start(&scratch).await;
    driver.prompt(prompt("subagent")).await.unwrap();
    // The agent's own turn ends while its subagent still runs: the end is
    // announced, and the agent stays working.
    turn_completed(&mut events).await;
    let status = next(&mut events, |event| {
        matches!(event, CodexEvent::Status { .. })
    })
    .await;
    assert!(matches!(
        status,
        CodexEvent::Status {
            status: CodexStatus::Working,
            ..
        }
    ));
    let subagents = driver.snapshot().subagents;
    assert_eq!(subagents.len(), 1);
    assert_eq!(subagents[0].thread_id, "child-1");
    next(&mut events, |event| {
        matches!(
            event,
            CodexEvent::Status {
                status: CodexStatus::Idle,
                ..
            }
        )
    })
    .await;
    assert_eq!(
        driver.snapshot().subagents[0].last_turn.as_deref(),
        Some("completed")
    );
}

async fn native_subagent_ownership() {
    use patterm_harness::codex::CodexProjection;
    use patterm_harness::projection::TaskOutput;
    use patterm_harness::projection::TaskStatus;

    let scratch = Scratch::new("codex-native-agents");
    let (driver, mut events) = start(&scratch).await;
    let mut projection = CodexProjection::new(driver.thread_id(), None);
    driver.prompt(prompt("native agents")).await.unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("event in time")
            .expect("driver open");
        let snapshot = driver.snapshot();
        let root_done = notification(&event.event, "turn/completed")
            .is_some_and(|params| params["threadId"] == "thread-1");
        projection.apply(&event, &snapshot);
        if root_done {
            break;
        }
    }
    let driver_snapshot = driver.snapshot();
    let view = projection.snapshot(&driver_snapshot);
    let task = |id: &str| view.tasks.iter().find(|task| task.id == id).unwrap();

    let child_a = task("child_a");
    let child_a_agent = child_a.native_agent.as_ref().unwrap();
    assert_eq!(child_a.label, "scout");
    assert_eq!(child_a_agent.parent_native_id, None);
    assert_eq!(child_a_agent.tool_ids, ["spawn_a"]);
    assert!(child_a_agent.readable);
    assert_eq!(child_a.status, TaskStatus::Running);
    assert!(child_a.stoppable);

    let child_b = task("child_b");
    let grand = task("grand");
    let grand_agent = grand.native_agent.as_ref().unwrap();
    assert_eq!(grand_agent.parent_native_id.as_deref(), Some("child_a"));
    assert_eq!(grand_agent.tool_ids, ["spawn_g"]);
    assert!(!grand_agent.readable);
    assert_eq!(
        child_b.native_agent.as_ref().unwrap().parent_native_id,
        None
    );
    assert_eq!(child_b.native_agent.as_ref().unwrap().tool_ids, ["spawn_b"]);
    assert!(child_b.native_agent.as_ref().unwrap().readable);
    assert!(child_b.stoppable);
    assert_ne!(child_b.label, grand.label);
    for native in [child_a, child_b, grand, task("child_c"), task("child_d")] {
        assert!(!native.label.contains("PROMPT"), "{}", native.label);
    }

    let child_c = task("child_c");
    assert_eq!(child_c.label, "reviewer");
    assert_eq!(
        child_c.native_agent.as_ref().unwrap().tool_ids,
        ["act_start"]
    );
    assert!(child_c.native_agent.as_ref().unwrap().readable);
    assert_eq!(child_c.status, TaskStatus::Completed);

    let child_d = task("child_d");
    assert_eq!(child_d.label, "lonely");
    assert!(child_d.native_agent.as_ref().unwrap().tool_ids.is_empty());
    assert!(child_d.native_agent.as_ref().unwrap().readable);
    assert_eq!(child_d.status, TaskStatus::Completed);
    assert!(view.tasks.iter().all(|task| task.id != "spawn_fail"));

    let parent_prompt = view
        .messages
        .iter()
        .find(|message| message.id == "spawn_a")
        .and_then(|message| message.tool.as_ref())
        .and_then(|tool| tool.input.as_ref())
        .and_then(|input| input["description"].as_str());
    assert_eq!(parent_prompt, Some("PROMPT_A_SECRET"));
    let nested_prompt = view
        .messages
        .iter()
        .find(|message| message.id == "child_a:spawn_g")
        .and_then(|message| message.tool.as_ref())
        .and_then(|tool| tool.input.as_ref())
        .and_then(|input| input["description"].as_str());
    assert_eq!(nested_prompt, Some("GRAND_PROMPT"));

    for top in view
        .messages
        .iter()
        .filter(|message| message.parent_id.is_none())
    {
        assert!(
            !["alpha", "beta", "gamma", "hidden_child"].contains(&top.text.as_str()),
            "child text leaked to the parent: {top:?}"
        );
    }
    assert!(view.messages.iter().any(|message| {
        message.id == "answer"
            && message.parent_id.is_none()
            && message.text == "Parent final answer"
    }));
    let row = |id: &str| {
        view.messages
            .iter()
            .find(|message| message.id == id)
            .unwrap()
    };
    assert_eq!(
        row("child_a:shared_id").parent_id.as_deref(),
        Some("spawn_a")
    );
    assert_eq!(row("child_a:shared_id").text, "alpha");
    assert_eq!(
        row("child_b:shared_id").parent_id.as_deref(),
        Some("spawn_b")
    );
    assert_eq!(row("child_b:shared_id").text, "beta");
    assert_eq!(
        row("grand:shared_id").parent_id.as_deref(),
        Some("child_a:spawn_g")
    );
    assert_eq!(row("grand:shared_id").text, "gamma");
    assert_eq!(row("child_c:msg_c").parent_id.as_deref(), Some("act_start"));
    assert!(
        view.messages
            .iter()
            .all(|message| !message.text.contains("hidden_child"))
    );

    let mut resumed = driver.snapshot();
    let idle = resumed
        .subagents
        .iter_mut()
        .find(|t| t.thread_id == "child_d")
        .unwrap();
    idle.status = Some(CodexStatus::Idle);
    idle.active_turn = None;
    idle.last_turn = None;
    let active = resumed
        .subagents
        .iter_mut()
        .find(|t| t.thread_id == "child_c")
        .unwrap();
    active.status = Some(CodexStatus::Working);
    active.active_turn = Some("next-turn".into());
    let updated = projection.snapshot(&resumed);
    assert!(
        updated
            .tasks
            .iter()
            .any(|t| t.id == "child_d" && t.status == TaskStatus::Completed)
    );
    assert!(
        updated
            .tasks
            .iter()
            .any(|t| t.id == "child_c" && t.status == TaskStatus::Running && t.stoppable)
    );

    let subagents = driver_snapshot.subagents;
    let subagent = |id: &str| {
        subagents
            .iter()
            .find(|thread| thread.thread_id == id)
            .unwrap()
    };
    assert_eq!(subagent("child_a").parent_native_id, None);
    assert_eq!(subagent("child_b").parent_native_id, None);
    assert_eq!(
        subagent("grand").parent_native_id.as_deref(),
        Some("child_a")
    );
    assert!(subagents.iter().all(|thread| thread.thread_id != "foreign"));

    let output = projection
        .task_output(&driver, "child_a", None, None)
        .await
        .unwrap();
    let TaskOutput::Messages { messages, .. } = output else {
        panic!("child output is a message page");
    };
    assert_eq!(
        messages
            .iter()
            .map(|message| (message.id.as_str(), message.text.as_str()))
            .collect::<Vec<_>>(),
        [("shared_id", "alpha")]
    );
    assert!(matches!(
        projection.task_output(&driver, "grand", None, None).await,
        Err(CodexError::NotSubagent)
    ));
    assert!(matches!(
        projection
            .task_output(&driver, "thread-other", None, None)
            .await,
        Err(CodexError::NotSubagent)
    ));

    assert!(matches!(
        driver.interrupt_subagent("foreign").await,
        Err(CodexError::NotSubagent)
    ));
    assert!(matches!(
        driver.interrupt_subagent("grand").await,
        Err(CodexError::SubagentIdle)
    ));
    driver.interrupt_subagent("child_a").await.unwrap();
    next(&mut events, |event| {
        notification(event, "turn/completed").is_some_and(|params| params["threadId"] == "child_a")
    })
    .await;
    let stopped = driver.snapshot();
    let view = projection.snapshot(&stopped);
    let stopped_a = view.tasks.iter().find(|task| task.id == "child_a").unwrap();
    let running_b = view.tasks.iter().find(|task| task.id == "child_b").unwrap();
    assert_eq!(stopped_a.status, TaskStatus::Stopped);
    assert_eq!(running_b.status, TaskStatus::Running);
    assert!(running_b.stoppable);
    driver.stop().await;
}

async fn remote_sandbox_launch_turn_resume_and_disconnect() {
    let scratch = Scratch::new("codex-remote-sandbox");
    let bearer = "sandbox-bearer-token-canary";
    let status_file = scratch.0.join("env-status.txt");
    std::fs::write(&status_file, "ready").unwrap();

    let remote_launch = |resume_id: Option<&str>, user_mcp: Option<&str>| {
        let runtime = scratch.0.join("run");
        let mut env = vec![
            (support::FAKE.into(), "codex".into()),
            ("SPRITES_TOKEN".into(), "sprites-secret-canary".into()),
            ("FLY_API_TOKEN".into(), "fly-secret-canary".into()),
            (
                "FAKE_ENV_STATUS_FILE".into(),
                status_file.display().to_string(),
            ),
        ];
        if let Some(mcp) = user_mcp {
            env.push(("FAKE_USER_MCP".into(), mcp.into()));
        }
        CodexLaunch {
            executable: support::executable(),
            cwd: scratch.0.clone(),
            env,
            config: Vec::new(),
            runtime_dir: runtime,
            identity: None,
            resume_id: resume_id.map(str::to_owned),
            context: "Remote Sprites workspace.".into(),
            settings: CodexSettings {
                model: Some("gpt-5.4".into()),
                ..CodexSettings::default()
            },
            capture: None,
            remote: Some(RemoteConfig {
                environment_id: "sprite-env-1".into(),
                exec_server_url: "ws://127.0.0.1:41234".into(),
                auth_bearer_token: bearer.into(),
                remote_cwd: "/workspace/repo".into(),
                connect_timeout_ms: Some(20_000),
            }),
        }
    };

    // User-configured host MCP server in config/read is automatically disabled
    // via app-server restart with `-c mcp_servers.<name>.enabled=false`.
    let (driver, mut events) = CodexDriver::start(remote_launch(None, Some("user_host_mcp")))
        .await
        .unwrap();
    assert!(driver.is_remote());
    assert!(driver.snapshot().remote);

    // Bearer token must never appear in argv; SPRITES_TOKEN/FLY_API_TOKEN must be stripped;
    // host plugins and user MCP server must be disabled.
    let argv = std::fs::read_to_string(scratch.0.join("argv.json")).unwrap();
    assert!(!argv.contains(bearer), "{argv}");
    assert!(
        argv.contains("sandbox_mode=\\\"workspace-write\\\""),
        "{argv}"
    );
    assert!(argv.contains("\"--disable\",\"plugins\""), "{argv}");
    assert!(argv.contains("\"--disable\",\"remote_plugin\""), "{argv}");
    assert!(argv.contains("\"--disable\",\"apps\""), "{argv}");
    assert!(argv.contains("\"--disable\",\"hooks\""), "{argv}");
    assert!(
        argv.contains("mcp_servers.user_host_mcp.enabled=false"),
        "{argv}"
    );
    // Restart after detecting user host MCP uses a distinct generation socket path.
    assert!(argv.contains("/sock3") || argv.contains("/sock2"), "{argv}");
    let leaked_env = std::fs::read_to_string(scratch.0.join("leaked-env.txt")).unwrap();
    assert_eq!(leaked_env, "none");

    // Host /shell and local host images fail closed.
    assert!(matches!(
        driver.shell("ls").await,
        Err(CodexError::SandboxPolicy(_))
    ));
    assert!(matches!(
        driver
            .prompt(CodexPrompt {
                text: "look".into(),
                images: vec![scratch.0.join("host.png")],
                ..CodexPrompt::default()
            })
            .await,
        Err(CodexError::SandboxPolicy(_))
    ));

    // Normal remote turn succeeds while environment/status == ready.
    let turn = driver.prompt(prompt("remote hello")).await.unwrap();
    assert_eq!(turn_completed(&mut events).await["turn"]["id"], turn);

    // An approval targeting a non-remote environment (e.g. "local") is
    // auto-declined without surfacing to the user, while a remote-scoped
    // approval still routes normally for interactive user confirmation.
    let turn = driver
        .prompt(prompt("remote local-env-approval"))
        .await
        .unwrap();
    let event = next(&mut events, |event| {
        notification(event, "fake/answered").is_some()
    })
    .await;
    let answered = notification(&event, "fake/answered").unwrap();
    assert_eq!(answered["result"]["decision"], "decline");
    assert!(driver.snapshot().pending.is_empty());
    assert_eq!(turn_completed(&mut events).await["turn"]["id"], turn);

    let turn = driver
        .prompt(prompt("remote sprite-env-approval"))
        .await
        .unwrap();
    let CodexEvent::Opened(opened) =
        next(&mut events, |event| matches!(event, CodexEvent::Opened(_))).await
    else {
        unreachable!();
    };
    assert_eq!(opened.params["environmentId"], "sprite-env-1");
    driver
        .answer_permission(&opened.id, &PermissionReply::Once)
        .unwrap();
    let event = next(&mut events, |event| {
        notification(event, "fake/answered").is_some()
    })
    .await;
    let answered = notification(&event, "fake/answered").unwrap();
    assert_eq!(answered["result"]["decision"], "accept");
    assert_eq!(turn_completed(&mut events).await["turn"]["id"], turn);

    // Simulate remote exec-server disconnect: next turn must fail closed without local fallback.
    std::fs::write(&status_file, "disconnected").unwrap();
    let err = driver
        .prompt(prompt("after disconnect"))
        .await
        .expect_err("disconnected remote must fail closed");
    assert!(matches!(err, CodexError::SandboxDisconnected(_)), "{err:?}");
    driver.stop().await;

    // Starting while disconnected fails closed before opening any thread.
    let err = CodexDriver::start(remote_launch(None, None))
        .await
        .err()
        .expect("start while disconnected must fail");
    assert!(matches!(err, CodexError::SandboxDisconnected(_)), "{err:?}");

    // Dotted user MCP server name that cannot be disabled via CLI `-c` fails closed.
    std::fs::write(&status_file, "ready").unwrap();
    let err = CodexDriver::start(remote_launch(None, Some("my.dotted.mcp")))
        .await
        .err()
        .expect("undisableable dotted host MCP must fail closed");
    assert!(matches!(err, CodexError::SandboxPolicy(_)), "{err:?}");

    // Reconnect and verify native resume replaces [local, sprite] via
    // thread/settings/update and confirms sole remote environment via thread/read.
    let (resumed, mut events) = CodexDriver::start(remote_launch(Some("thread-remote-ok"), None))
        .await
        .unwrap();
    assert_eq!(resumed.thread_id(), "thread-remote-ok");
    let turn = resumed.prompt(prompt("resumed hello")).await.unwrap();
    assert_eq!(turn_completed(&mut events).await["turn"]["id"], turn);
    resumed.stop().await;

    // If resume's thread/read fails to confirm sole remote environments, start fails closed.
    let err = CodexDriver::start(remote_launch(Some("thread-remote-unconfirmed"), None))
        .await
        .err()
        .expect("unconfirmed remote resume must fail closed");
    assert!(matches!(err, CodexError::SandboxPolicy(_)), "{err:?}");

    // Early mcpServer/startupStatus/updated during thread/start must fail
    // start() immediately with SandboxPolicy naming the server, never leaking
    // Ok() + "Codex app-server is not running" on the next RPC.
    let mut early_mcp_launch = remote_launch(None, None);
    early_mcp_launch
        .env
        .push(("FAKE_EARLY_MCP".into(), "leaked_host_mcp".into()));
    let err = CodexDriver::start(early_mcp_launch)
        .await
        .err()
        .expect("early host MCP startup must fail start() immediately");
    assert!(
        matches!(&err, CodexError::SandboxPolicy(msg) if msg.contains("leaked_host_mcp")),
        "{err:?}"
    );

    // Early exit before initialize preserves safe stderr detail (and redacts bearer token).
    let stderr_file = scratch.0.join("early-exit-stderr.txt");
    std::fs::write(
        &stderr_file,
        format!("fatal startup diagnostic token={bearer}"),
    )
    .unwrap();
    let mut exit_launch = remote_launch(None, None);
    exit_launch.env.push((
        "FAKE_EXIT_STDERR_FILE".into(),
        stderr_file.display().to_string(),
    ));
    let err = CodexDriver::start(exit_launch)
        .await
        .err()
        .expect("early exit must fail start()");
    let msg = err.to_string();
    assert!(msg.contains("fatal startup diagnostic"), "{msg}");
    assert!(!msg.contains(bearer), "{msg}");
}

/// The fake app-server.
mod fake {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use futures_util::{SinkExt as _, StreamExt as _};
    use serde_json::{Value, json};
    use tokio::sync::mpsc;
    use tokio_tungstenite::tungstenite::Message;

    use super::Path;

    type Out = mpsc::UnboundedSender<Value>;

    pub fn run() {
        if let Ok(path) = std::env::var("FAKE_EXIT_STDERR_FILE") {
            let msg = std::fs::read_to_string(path).unwrap_or_default();
            eprintln!("{msg}");
            std::process::exit(1);
        }
        let args: Vec<String> = std::env::args().skip(1).collect();
        std::fs::write("argv.json", serde_json::to_string(&args).unwrap()).unwrap();
        let leaked = ["SPRITES_TOKEN", "FLY_API_TOKEN", "PATTERM_SPRITES_TOKEN"]
            .into_iter()
            .filter(|name| std::env::var_os(name).is_some())
            .collect::<Vec<_>>();
        std::fs::write(
            "leaked-env.txt",
            if leaked.is_empty() {
                "none".to_owned()
            } else {
                leaked.join(",")
            },
        )
        .unwrap();
        let listen = args
            .iter()
            .position(|arg| arg == "--listen")
            .and_then(|index| args.get(index + 1))
            .and_then(|value| value.strip_prefix("unix://"))
            .unwrap()
            .to_owned();
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(serve(Path::new(&listen)));
    }

    async fn serve(socket: &Path) {
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        let (stream, _) = listener.accept().await.unwrap();
        let socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let (mut sink, mut stream) = socket.split();
        let (out, mut lines) = mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            while let Some(value) = lines.recv().await {
                if sink
                    .send(Message::Text(value.to_string().into()))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        });
        let state = Arc::new(Mutex::new(Fake::default()));
        while let Some(Ok(message)) = stream.next().await {
            if let Message::Text(text) = message {
                let message: Value = serde_json::from_str(&text).unwrap();
                handle(&state, &out, message);
            }
        }
    }

    #[derive(Default)]
    struct Fake {
        terminal_reads: usize,
        turns: u32,
        client_ids: Vec<String>,
        // Turns announced late, and whether they have started yet.
        late: HashMap<String, bool>,
        added_envs: HashMap<String, String>,
        thread_envs: HashMap<String, Value>,
    }

    fn notify(out: &Out, method: &str, params: Value) {
        let _ = out.send(json!({ "method": method, "params": params }));
    }

    fn started(out: &Out, thread: &str, turn: &str) {
        notify(
            out,
            "turn/started",
            json!({ "threadId": thread, "turn": { "id": turn } }),
        );
    }

    fn completed(out: &Out, thread: &str, turn: &str, status: &str) {
        notify(
            out,
            "turn/completed",
            json!({ "threadId": thread, "turn": { "id": turn, "status": status } }),
        );
    }

    fn handle(state: &Arc<Mutex<Fake>>, out: &Out, message: Value) {
        let id = message["id"].clone();
        let reply = |result: Value| {
            let _ = out.send(json!({ "id": id, "result": result }));
        };
        let Some(method) = message["method"].as_str() else {
            // A response to one of the fake's requests.
            if id == 902 {
                notify(
                    out,
                    "fake/declined",
                    json!({ "code": message["error"]["code"] }),
                );
            } else {
                notify(out, "fake/answered", json!({ "result": message["result"] }));
                if id == 900 {
                    completed(out, "thread-1", "turn-approve", "completed");
                } else if id == 903 {
                    completed(out, "thread-1", "turn-remote-local-approval", "completed");
                } else if id == 904 {
                    completed(out, "thread-1", "turn-remote-sprite-approval", "completed");
                }
            }
            return;
        };
        let params = &message["params"];
        match method {
            "initialize" | "thread/inject_items" => reply(json!({})),
            "environment/add" => {
                let env_id = params["environmentId"].as_str().unwrap().to_owned();
                assert!(
                    params["authBearerToken"]
                        .as_str()
                        .is_some_and(|token| !token.is_empty()),
                    "environment/add must carry authBearerToken"
                );
                state
                    .lock()
                    .unwrap()
                    .added_envs
                    .insert(env_id, params["execServerUrl"].as_str().unwrap().to_owned());
                reply(json!({}));
            }
            "environment/info" => {
                let env_id = params["environmentId"].as_str().unwrap();
                assert!(state.lock().unwrap().added_envs.contains_key(env_id));
                reply(json!({ "environmentId": env_id, "os": "linux" }));
            }
            "environment/status" => {
                let status = std::env::var("FAKE_ENV_STATUS_FILE")
                    .ok()
                    .and_then(|path| std::fs::read_to_string(path).ok())
                    .map(|text| text.trim().to_owned())
                    .unwrap_or_else(|| "ready".to_owned());
                reply(json!({ "status": status }));
            }
            "thread/start" => {
                if let Ok(name) = std::env::var("FAKE_EARLY_MCP") {
                    notify(
                        out,
                        "mcpServer/startupStatus/updated",
                        json!({
                            "threadId": "thread-1",
                            "name": name,
                            "status": "starting"
                        }),
                    );
                }
                let mut thread = json!({ "id": "thread-1" });
                if let Some(envs) = params.get("environments") {
                    assert_eq!(params["ephemeral"], false);
                    assert_eq!(params["sandbox"], "workspace-write");
                    assert_eq!(params["model"], "gpt-5.4");
                    thread["environments"] = envs.clone();
                    state
                        .lock()
                        .unwrap()
                        .thread_envs
                        .insert("thread-1".into(), envs.clone());
                }
                reply(json!({ "thread": thread, "sandbox": { "type": "workspaceWrite" } }));
            }
            "thread/resume" => {
                let thread = params["threadId"].as_str().unwrap();
                let message = format!("no rollout found for thread id {thread}");
                match thread {
                    "thread-absent" => {
                        let _ = out.send(json!({
                            "id": id,
                            "error": { "code": -32600, "message": message },
                        }));
                    }
                    "thread-refused" => {
                        let _ = out.send(json!({
                            "id": id,
                            "error": { "code": -32000, "message": message },
                        }));
                    }
                    "thread-remote-unconfirmed" => {
                        let leaked = json!([
                            { "environmentId": "local", "cwd": "/tmp" },
                            { "environmentId": "sprite-env-1", "cwd": "/tmp" }
                        ]);
                        state
                            .lock()
                            .unwrap()
                            .thread_envs
                            .insert(thread.to_owned(), leaked.clone());
                        reply(json!({ "thread": { "id": thread, "environments": leaked } }));
                    }
                    _ => {
                        // Mirror Codex 0.179.0: thread/resume returns [local, sprite]
                        // until thread/settings/update replaces sticky environments.
                        let initial = json!([
                            { "environmentId": "local", "cwd": "/tmp" },
                            { "environmentId": "sprite-env-1", "cwd": "/tmp" }
                        ]);
                        state
                            .lock()
                            .unwrap()
                            .thread_envs
                            .insert(thread.to_owned(), initial.clone());
                        reply(json!({
                            "thread": { "id": thread, "environments": initial },
                            "sandbox": { "type": "workspaceWrite" }
                        }));
                    }
                }
            }
            "thread/settings/update" => {
                let thread = params["threadId"].as_str().unwrap();
                assert_eq!(params["sandboxPolicy"]["type"], "workspaceWrite");
                assert_eq!(
                    params["sandboxPolicy"]["writableRoots"],
                    json!(["/workspace/repo", "/workspace/repo/.git"])
                );
                assert_eq!(params["sandboxPolicy"]["networkAccess"], false);
                if thread != "thread-remote-unconfirmed"
                    && let Some(envs) = params.get("environments")
                {
                    state
                        .lock()
                        .unwrap()
                        .thread_envs
                        .insert(thread.to_owned(), envs.clone());
                }
                reply(json!({}));
            }
            "thread/read" => {
                let thread = params["threadId"].as_str().unwrap_or_default();
                let parent = match thread {
                    "child_a" | "child_b" | "child_c" => Some("thread-1"),
                    "grand" => Some("child_a"),
                    "thread-other" => Some("other-parent"),
                    _ => None,
                };
                let mut body = json!({ "id": thread, "parentThreadId": parent });
                if let Some(envs) = state.lock().unwrap().thread_envs.get(thread).cloned() {
                    body["environments"] = envs;
                }
                reply(json!({ "thread": body }));
            }
            "thread/goal/get" => {
                reply(json!({ "goal": { "objective": "ship it", "status": "active" } }))
            }
            "config/read" => {
                let mut config = json!({});
                if let Ok(name) = std::env::var("FAKE_USER_MCP") {
                    let disable_flag = format!("mcp_servers.{name}.enabled=false");
                    let disabled = std::env::args().any(|arg| arg == disable_flag);
                    config["mcp_servers"] = json!({
                        name: { "command": "/bin/true", "enabled": !disabled }
                    });
                }
                reply(json!({ "config": config }));
            }
            "model/list" => reply(json!({"data": [{
                "id": "astra", "model": "gpt-6.3-astra",
                "supportedReasoningEfforts": [{"reasoningEffort":"high"}, {"reasoningEffort":"ultra"}]
            }]})),
            "thread/backgroundTerminals/list" => {
                let mut fake = state.lock().unwrap();
                fake.terminal_reads += 1;
                std::fs::write("terminal-reads", fake.terminal_reads.to_string()).unwrap();
                if std::env::var_os("PATTERM_BENCH_SWITCH").is_some() {
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
                reply(json!({"data": [{"itemId":"cmd", "processId":"pid"}]}));
            }
            "thread/items/list" => {
                if params["threadId"] == "child_a" {
                    reply(json!({
                        "data": [{
                            "item": {
                                "type": "agentMessage",
                                "id": "shared_id",
                                "text": "alpha"
                            }
                        }],
                        "nextCursor": null
                    }));
                    return;
                }
                let ids = state.lock().unwrap().client_ids.clone();
                let data: Vec<Value> = ids
                    .iter()
                    .map(|id| json!({ "item": { "type": "userMessage", "clientId": id } }))
                    .collect();
                reply(json!({ "data": data, "nextCursor": null }));
            }
            "thread/realtime/start" => {
                assert_eq!(params["outputModality"], "audio");
                assert_eq!(params["version"], "v3");
                let websocket = params["transport"]["type"] == "websocket";
                let sdp = params["transport"]["sdp"].as_str().unwrap_or_default();
                if sdp == "offer-sdp" {
                    assert_eq!(params["voice"], "cove");
                    assert_eq!(params["initialItems"][0]["role"], "developer");
                    assert_eq!(params["initialItems"][0]["text"], "synthetic brief");
                }
                reply(json!({}));
                if params["voice"] == "fail" {
                    notify(
                        out,
                        "thread/realtime/error",
                        json!({ "threadId": "thread-1", "message": "{\"error\":{\"message\":\"synthetic startup failed\"}}" }),
                    );
                } else {
                    // v0.169 announces the call before WebRTC's SDP answer.
                    notify(
                        out,
                        "thread/realtime/started",
                        json!({ "threadId": "thread-1", "version": "v3" }),
                    );
                    if !websocket && sdp != "no-answer" {
                        notify(
                            out,
                            "thread/realtime/sdp",
                            json!({ "threadId": "thread-1", "sdp": "answer-sdp" }),
                        );
                    }
                }
            }
            "thread/realtime/appendAudio" => {
                let data = params["audio"]["data"].as_str().unwrap_or_default();
                reply(json!({}));
                notify(
                    out,
                    "thread/realtime/outputAudio/delta",
                    json!({ "threadId": "thread-1", "audio": {
                        "data": data, "sampleRate": 16000, "numChannels": 1,
                        "samplesPerChannel": 4
                    }}),
                );
            }
            "thread/realtime/stop" => {
                reply(json!({}));
                notify(
                    out,
                    "thread/realtime/closed",
                    json!({ "threadId": "thread-1", "reason": "synthetic stop" }),
                );
            }
            "thread/realtime/appendText" => {
                let text = params["text"].as_str().unwrap_or_default();
                reply(json!({}));
                notify(
                    out,
                    "thread/realtime/transcript/done",
                    json!({ "threadId": "thread-1", "text": text }),
                );
            }
            "turn/interrupt" => {
                let turn = params["turnId"].as_str().unwrap().to_owned();
                if state.lock().unwrap().late.get(&turn) == Some(&false) {
                    let _ = out.send(json!({ "id": id, "error": { "code": -32600, "message": "no active turn to interrupt" } }));
                    return;
                }
                reply(json!({}));
                let target = params["threadId"].as_str().unwrap_or("thread-1");
                completed(out, target, &turn, "interrupted");
            }
            "turn/start" => {
                if params["clientUserMessageId"] == "client-1" {
                    assert_eq!(params["model"], "gpt-6.3-astra");
                    assert_eq!(params["effort"], "persistent");
                }
                let thread_id = params["threadId"].as_str().unwrap_or("thread-1").to_owned();
                let text = params["input"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                if text == "remote hello" || text == "resumed hello" {
                    assert_eq!(params["environments"][0]["environmentId"], "sprite-env-1");
                    assert_eq!(params["environments"][0]["cwd"], "/workspace/repo");
                    assert_eq!(params["model"], "gpt-5.4");
                    assert_eq!(params["approvalPolicy"], "on-request");
                    assert_eq!(params["sandboxPolicy"]["type"], "workspaceWrite");
                    assert_eq!(
                        params["sandboxPolicy"]["writableRoots"],
                        json!(["/workspace/repo", "/workspace/repo/.git"])
                    );
                    assert_eq!(params["sandboxPolicy"]["networkAccess"], false);
                }
                let turn = {
                    let mut fake = state.lock().unwrap();
                    fake.turns += 1;
                    if let Some(client) = params["clientUserMessageId"].as_str() {
                        fake.client_ids.push(client.to_owned());
                    }
                    if text == "approve" || text == "abandon" {
                        format!("turn-{text}")
                    } else if text == "remote local-env-approval" {
                        "turn-remote-local-approval".into()
                    } else if text == "remote sprite-env-approval" {
                        "turn-remote-sprite-approval".into()
                    } else {
                        format!("turn-{}", fake.turns)
                    }
                };
                turn_start(state, out, &thread_id, &text, &turn, &id);
            }
            _ => {
                let _ = out.send(json!({ "id": id, "error": { "code": -32601, "message": format!("unknown {method}") } }));
            }
        }
    }

    fn turn_start(
        state: &Arc<Mutex<Fake>>,
        out: &Out,
        thread: &str,
        text: &str,
        turn: &str,
        id: &Value,
    ) {
        let reply = || {
            let _ = out.send(json!({ "id": id, "result": { "turn": { "id": turn } } }));
        };
        let thread = thread.to_owned();
        match text {
            "race" => {
                started(out, &thread, turn);
                completed(out, &thread, turn, "completed");
                reply();
            }
            "late start" => {
                state.lock().unwrap().late.insert(turn.to_owned(), false);
                reply();
                let (state, out, thread, turn) =
                    (state.clone(), out.clone(), thread, turn.to_owned());
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    state.lock().unwrap().late.insert(turn.clone(), true);
                    started(&out, &thread, &turn);
                });
            }
            "remote local-env-approval" | "remote sprite-env-approval" => {
                reply();
                started(out, &thread, turn);
                let (request, env_id) = if text == "remote local-env-approval" {
                    (903, "local")
                } else {
                    (904, "sprite-env-1")
                };
                let _ = out.send(json!({
                    "id": request,
                    "method": "item/commandExecution/requestApproval",
                    "params": {
                        "threadId": thread,
                        "environmentId": env_id,
                        "command": "git commit -m test",
                    }
                }));
            }
            "approve" | "abandon" | "unknown request" => {
                reply();
                started(out, &thread, turn);
                let (request, method) = match text {
                    "approve" => (900, "item/commandExecution/requestApproval"),
                    "abandon" => (901, "item/fileChange/requestApproval"),
                    _ => (902, "account/chatgptAuthTokens/refresh"),
                };
                let _ = out.send(json!({ "id": request, "method": method, "params": { "threadId": thread, "command": "ls" } }));
                if text == "abandon" {
                    completed(out, &thread, turn, "completed");
                }
            }
            "native agents" => {
                reply();
                started(out, &thread, turn);
                let spawn_started = |id: &str, prompt: &str| {
                    json!({
                        "type": "collabAgentToolCall",
                        "id": id,
                        "tool": "spawnAgent",
                        "status": "inProgress",
                        "senderThreadId": thread,
                        "receiverThreadIds": [],
                        "prompt": prompt,
                        "model": "gpt-test",
                        "reasoningEffort": null,
                        "agentsStates": {}
                    })
                };
                let spawn_done = |id: &str, prompt: &str, receiver: &str| {
                    json!({
                        "type": "collabAgentToolCall",
                        "id": id,
                        "tool": "spawnAgent",
                        "status": "completed",
                        "senderThreadId": thread,
                        "receiverThreadIds": [receiver],
                        "prompt": prompt,
                        "model": "gpt-test",
                        "reasoningEffort": null,
                        "agentsStates": {
                            receiver: { "status": "running", "message": null }
                        }
                    })
                };
                notify(
                    out,
                    "item/started",
                    json!({
                        "threadId": thread,
                        "turnId": turn,
                        "item": spawn_started("spawn_a", "PROMPT_A_SECRET")
                    }),
                );
                notify(
                    out,
                    "item/started",
                    json!({
                        "threadId": thread,
                        "turnId": turn,
                        "item": spawn_started("spawn_b", "PROMPT_B_SECRET")
                    }),
                );
                // The grandchild is announced before its own parent arrives.
                notify(
                    out,
                    "thread/started",
                    json!({ "thread": { "id": "grand", "parentThreadId": "child_a" } }),
                );
                notify(
                    out,
                    "thread/started",
                    json!({
                        "thread": {
                            "id": "child_a",
                            "parentThreadId": thread,
                            "agentNickname": "scout"
                        }
                    }),
                );
                notify(
                    out,
                    "thread/started",
                    json!({ "thread": { "id": "child_b", "parentThreadId": thread } }),
                );
                notify(
                    out,
                    "item/started",
                    json!({
                        "threadId": "child_a",
                        "turnId": "turn_child_a",
                        "item": { "type": "agentMessage", "id": "shared_id", "text": "" }
                    }),
                );
                notify(
                    out,
                    "item/agentMessage/delta",
                    json!({
                        "threadId": "child_a",
                        "turnId": "turn_child_a",
                        "itemId": "shared_id",
                        "delta": "alpha"
                    }),
                );
                notify(
                    out,
                    "item/started",
                    json!({
                        "threadId": "child_b",
                        "turnId": "turn_child_b",
                        "item": { "type": "agentMessage", "id": "shared_id", "text": "beta" }
                    }),
                );
                notify(
                    out,
                    "item/completed",
                    json!({
                        "threadId": "child_b",
                        "turnId": "turn_child_b",
                        "item": { "type": "agentMessage", "id": "shared_id", "text": "beta" }
                    }),
                );
                let grand_spawn_start = json!({
                    "type": "collabAgentToolCall",
                    "id": "spawn_g",
                    "tool": "spawnAgent",
                    "status": "inProgress",
                    "senderThreadId": "child_a",
                    "receiverThreadIds": [],
                    "prompt": "GRAND_PROMPT",
                    "model": "gpt-test",
                    "reasoningEffort": null,
                    "agentsStates": {}
                });
                notify(
                    out,
                    "item/started",
                    json!({
                        "threadId": "child_a",
                        "turnId": "turn_child_a",
                        "item": grand_spawn_start
                    }),
                );
                notify(
                    out,
                    "item/completed",
                    json!({
                        "threadId": "child_a",
                        "turnId": "turn_child_a",
                        "item": {
                            "type": "collabAgentToolCall",
                            "id": "spawn_g",
                            "tool": "spawnAgent",
                            "status": "completed",
                            "senderThreadId": "child_a",
                            "receiverThreadIds": ["grand"],
                            "prompt": "GRAND_PROMPT",
                            "model": "gpt-test",
                            "reasoningEffort": null,
                            "agentsStates": {
                                "grand": { "status": "completed", "message": "done" }
                            }
                        }
                    }),
                );
                notify(
                    out,
                    "item/completed",
                    json!({
                        "threadId": "grand",
                        "turnId": "turn_grand",
                        "item": { "type": "agentMessage", "id": "shared_id", "text": "gamma" }
                    }),
                );
                // B's spawn completes before A's, and neither is a guess.
                notify(
                    out,
                    "item/completed",
                    json!({
                        "threadId": thread,
                        "turnId": turn,
                        "item": spawn_done("spawn_b", "PROMPT_B_SECRET", "child_b")
                    }),
                );
                notify(
                    out,
                    "item/completed",
                    json!({
                        "threadId": thread,
                        "turnId": turn,
                        "item": spawn_done("spawn_a", "PROMPT_A_SECRET", "child_a")
                    }),
                );
                let activity = |id: &str, kind: &str, path: &str| {
                    json!({
                        "type": "subAgentActivity",
                        "id": id,
                        "kind": kind,
                        "agentThreadId": "child_c",
                        "agentPath": path
                    })
                };
                notify(
                    out,
                    "item/started",
                    json!({
                        "threadId": thread,
                        "turnId": turn,
                        "item": activity("act_start", "started", "/root/reviewer")
                    }),
                );
                notify(
                    out,
                    "item/completed",
                    json!({
                        "threadId": thread,
                        "turnId": turn,
                        "item": activity("act_done", "completed", "/root/reviewer")
                    }),
                );
                notify(
                    out,
                    "item/started",
                    json!({
                        "threadId": "child_c",
                        "turnId": "turn_child_c",
                        "item": { "type": "agentMessage", "id": "msg_c", "text": "" }
                    }),
                );
                notify(
                    out,
                    "item/agentMessage/delta",
                    json!({
                        "threadId": "child_c",
                        "turnId": "turn_child_c",
                        "itemId": "msg_c",
                        "delta": "delta"
                    }),
                );
                // Activity without a started row has no spawn anchor, so its
                // output stays out of the parent.
                notify(
                    out,
                    "item/completed",
                    json!({
                        "threadId": thread,
                        "turnId": turn,
                        "item": {
                            "type": "subAgentActivity",
                            "id": "act_only",
                            "kind": "completed",
                            "agentThreadId": "child_d",
                            "agentPath": "/root/lonely"
                        }
                    }),
                );
                notify(
                    out,
                    "item/completed",
                    json!({
                        "threadId": "child_d",
                        "turnId": "turn_child_d",
                        "item": { "type": "agentMessage", "id": "msg_d", "text": "hidden_child" }
                    }),
                );
                notify(
                    out,
                    "item/completed",
                    json!({
                        "threadId": thread,
                        "turnId": turn,
                        "item": {
                            "type": "collabAgentToolCall",
                            "id": "spawn_fail",
                            "tool": "spawnAgent",
                            "status": "failed",
                            "senderThreadId": thread,
                            "receiverThreadIds": [],
                            "prompt": "PROMPT_FAIL",
                            "model": "gpt-test",
                            "reasoningEffort": null,
                            "agentsStates": {}
                        }
                    }),
                );
                started(out, "child_a", "turn_child_a");
                started(out, "child_b", "turn_child_b");
                notify(
                    out,
                    "item/completed",
                    json!({
                        "threadId": thread,
                        "turnId": turn,
                        "item": { "type": "agentMessage", "id": "answer", "text": "Parent final answer" }
                    }),
                );
                completed(out, &thread, turn, "completed");
            }
            "subagent" => {
                reply();
                started(out, &thread, turn);
                notify(
                    out,
                    "thread/started",
                    json!({ "thread": { "id": "child-1", "parentThreadId": thread } }),
                );
                started(out, "child-1", "child-turn");
                completed(out, &thread, turn, "completed");
                let out = out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    completed(&out, "child-1", "child-turn", "completed");
                });
            }
            "compact" => {
                reply();
                started(out, &thread, turn);
                notify(out, "thread/compacted", json!({ "threadId": thread }));
                completed(out, &thread, turn, "completed");
            }
            _ => {
                reply();
                // Announced a moment after the reply, as a model call takes.
                let (out, thread, turn) = (out.clone(), thread, turn.to_owned());
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    started(&out, &thread, &turn);
                    notify(
                        &out,
                        "item/completed",
                        json!({ "threadId": thread, "item": { "type": "agentMessage", "text": "hi" } }),
                    );
                    notify(
                        &out,
                        "thread/tokenUsage/updated",
                        json!({ "threadId": thread, "tokenUsage": { "last": { "totalTokens": 1200 }, "total": { "inputTokens": 1000, "outputTokens": 200 } } }),
                    );
                    completed(&out, &thread, &turn, "completed");
                });
            }
        }
    }
}
