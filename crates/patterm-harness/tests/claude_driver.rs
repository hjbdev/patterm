//! The Claude driver against a scripted fake `claude -p`.

#![expect(clippy::unwrap_used, reason = "a fake that misbehaves fails its test")]

mod support;

use std::io::{BufRead as _, Write as _};
use std::process::ExitCode;
use std::time::Duration;

use patterm_harness::claude::{
    ClaudeDriver, ClaudeError, ClaudeEvent, ClaudeLaunch, ClaudeRemote, ClaudeSetting,
    ClaudeStatus, UserContent,
};
use patterm_harness::{Event, PermissionReply};
use serde_json::{Value, json};
use support::Scratch;
use tokio::sync::mpsc::UnboundedReceiver;
use uuid::Uuid;

const EXIT_AT_ONCE: &str = "FAKE_CLAUDE_EXIT_AT_ONCE";
const CONTEXT: &str = "Private context canary.";

fn main() -> ExitCode {
    support::main(
        fake,
        &[
            ("result_settles_its_own_prompt", || {
                Box::pin(result_settles_its_own_prompt())
            }),
            ("uuidless_result_never_settles_a_prompt", || {
                Box::pin(uuidless_result_never_settles_a_prompt())
            }),
            (
                "permission_round_trip",
                || Box::pin(permission_round_trip()),
            ),
            ("unhandled_requests_get_replies", || {
                Box::pin(unhandled_requests_get_replies())
            }),
            ("interrupt_settles_as_interrupted", || {
                Box::pin(interrupt_settles_as_interrupted())
            }),
            ("failed_start_removes_the_context", || {
                Box::pin(failed_start_removes_the_context())
            }),
            ("stop_then_prompt_is_refused", || {
                Box::pin(stop_then_prompt_is_refused())
            }),
            ("exit_then_prompt_resumes", || {
                Box::pin(exit_then_prompt_resumes())
            }),
            (
                "remote_sandbox_strict_mcp_permissions_and_fail_closed",
                || Box::pin(remote_sandbox_strict_mcp_permissions_and_fail_closed()),
            ),
            ("native_agents_carry_lineage", || {
                Box::pin(native_agents_carry_lineage())
            }),
            (
                "auto_approval_managed_forces_manual_and_toggles_live",
                || Box::pin(auto_approval_managed_forces_manual_and_toggles_live()),
            ),
        ],
    )
}

type Events = UnboundedReceiver<Event<ClaudeEvent>>;

fn start(scratch: &Scratch) -> (ClaudeDriver, Events) {
    ClaudeDriver::start(launch(scratch)).unwrap()
}

fn launch(scratch: &Scratch) -> ClaudeLaunch {
    ClaudeLaunch {
        executable: support::executable(),
        cwd: scratch.0.clone(),
        env: vec![(support::FAKE.into(), "claude".into())],
        session_id: Uuid::new_v4(),
        resume: false,
        mcp_config: scratch.0.join("mcp.json"),
        context: CONTEXT.into(),
        context_file: scratch.0.join("context.md"),
        settings: None,
        model: None,
        effort: None,
        auto_approval_managed: false,
        capture: None,
        remote: None,
    }
}

async fn next(events: &mut Events, matches: impl Fn(&ClaudeEvent) -> bool) -> ClaudeEvent {
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap_or_else(|_| panic!("event in time; seen={seen:?}"))
            .expect("driver open")
            .event;
        if matches(&event) {
            return event;
        }
        seen.push(event);
    }
}

fn says(event: &ClaudeEvent, text: &str) -> bool {
    matches!(event, ClaudeEvent::Native(frame) if format!("{frame:?}").contains(text))
}

fn prompt(driver: &ClaudeDriver, text: &str) -> Uuid {
    let uuid = Uuid::new_v4();
    driver
        .prompt(uuid, vec![UserContent::Text { text: text.into() }])
        .unwrap();
    uuid
}

async fn result_settles_its_own_prompt() {
    let scratch = Scratch::new("claude-prompt");
    let (driver, mut events) = start(&scratch);
    let uuid = prompt(&driver, "hello");
    let ended = next(&mut events, |event| {
        matches!(event, ClaudeEvent::TurnEnded { .. })
    })
    .await;
    let ClaudeEvent::TurnEnded {
        prompt,
        interrupted,
        error,
    } = ended
    else {
        unreachable!()
    };
    assert_eq!(prompt, Some(uuid.to_string()));
    assert!(!interrupted && error.is_none());
    next(&mut events, |event| {
        matches!(event, ClaudeEvent::Status(ClaudeStatus::Idle))
    })
    .await;
    // The context reaches Claude through an owner-only file, never argv.
    let argv = std::fs::read_to_string(scratch.0.join("argv.json")).unwrap();
    assert!(!argv.contains(CONTEXT), "{argv}");
    assert!(argv.contains("--append-system-prompt-file"), "{argv}");
    let file = scratch.0.join("context.md");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), CONTEXT);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    driver.stop();
    assert!(!file.exists());
}

async fn uuidless_result_never_settles_a_prompt() {
    let scratch = Scratch::new("claude-wake");
    let (driver, mut events) = start(&scratch);
    // The fake answers with a result that names no prompt, as a resume or
    // a background wake does.
    let uuid = prompt(&driver, "uuidless");
    next(&mut events, |event| says(event, "Result")).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(driver.snapshot().status, ClaudeStatus::Working);
    let finish = prompt(&driver, "finish");
    let mut settled = Vec::new();
    while settled.len() < 2 {
        if let ClaudeEvent::TurnEnded {
            prompt: Some(prompt),
            ..
        } = next(&mut events, |event| {
            matches!(event, ClaudeEvent::TurnEnded { .. })
        })
        .await
        {
            settled.push(prompt);
        }
    }
    assert_eq!(settled, [uuid.to_string(), finish.to_string()]);
    driver.stop();
}

async fn permission_round_trip() {
    let scratch = Scratch::new("claude-permission");
    let (driver, mut events) = start(&scratch);
    let uuid = prompt(&driver, "ask");
    let ClaudeEvent::Opened(pending) =
        next(&mut events, |event| matches!(event, ClaudeEvent::Opened(_))).await
    else {
        unreachable!()
    };
    assert_eq!(pending.request_id(), "perm-1");
    assert_eq!(driver.snapshot().status, ClaudeStatus::Permission);
    driver
        .answer_permission("perm-1", PermissionReply::Once)
        .unwrap();
    next(&mut events, |event| says(event, "answered allow")).await;
    let ended = next(&mut events, |event| {
        matches!(event, ClaudeEvent::TurnEnded { .. })
    })
    .await;
    assert!(
        matches!(ended, ClaudeEvent::TurnEnded { prompt: Some(prompt), .. } if prompt == uuid.to_string())
    );
    assert!(driver.snapshot().pending.is_empty());
    driver.stop();
}

async fn unhandled_requests_get_replies() {
    let scratch = Scratch::new("claude-unhandled");
    let (driver, mut events) = start(&scratch);
    prompt(&driver, "probe");
    // The fake reports the replies it got back.
    next(&mut events, |event| {
        says(event, "hook-1:error dialog-1:cancelled")
    })
    .await;
    assert!(driver.snapshot().pending.is_empty());
    driver.stop();
}

async fn interrupt_settles_as_interrupted() {
    let scratch = Scratch::new("claude-interrupt");
    let (driver, mut events) = start(&scratch);
    prompt(&driver, "hold");
    next(&mut events, |event| says(event, "holding")).await;
    driver.interrupt().unwrap();
    let ended = next(&mut events, |event| {
        matches!(event, ClaudeEvent::TurnEnded { .. })
    })
    .await;
    // Claude's interrupt result names no prompt; the idle that follows
    // settles it.
    assert!(
        matches!(
            ended,
            ClaudeEvent::TurnEnded {
                interrupted: true,
                error: None,
                ..
            }
        ),
        "{ended:?}"
    );
    next(&mut events, |event| {
        matches!(event, ClaudeEvent::Status(ClaudeStatus::Idle))
    })
    .await;
    driver.stop();
}

async fn failed_start_removes_the_context() {
    // The context file is written before the spawn, so a CLI that cannot
    // start must not leave it behind.
    let scratch = Scratch::new("claude-missing");
    let mut missing = launch(&scratch);
    missing.executable = scratch.0.join("no-such-claude");
    let file = missing.context_file.clone();
    assert!(ClaudeDriver::start(missing).is_err());
    assert!(!file.exists());

    // A CLI that exits at once fails the start if its exit is reaped before
    // the first write, and otherwise leaves a driver whose drop cleans up;
    // the reaper's worker decides which. Neither may leave the file.
    for _ in 0..5 {
        let scratch = Scratch::new("claude-exit");
        let mut launch = launch(&scratch);
        launch.env.push((EXIT_AT_ONCE.into(), "1".into()));
        let file = launch.context_file.clone();
        if let Ok((driver, mut events)) = ClaudeDriver::start(launch) {
            next(&mut events, |event| {
                matches!(event, ClaudeEvent::Exited { .. })
            })
            .await;
            drop(driver);
        }
        assert!(!file.exists());
    }
}

async fn stop_then_prompt_is_refused() {
    let scratch = Scratch::new("claude-stopped");
    let (driver, _events) = start(&scratch);
    driver.stop();
    let late = || {
        let content = vec![UserContent::Text {
            text: "hello".into(),
        }];
        driver.prompt(Uuid::new_v4(), content)
    };
    assert!(matches!(late(), Err(ClaudeError::NotRunning)));
    tokio::time::timeout(Duration::from_secs(5), async {
        while driver.snapshot().running {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Claude exits");
    assert!(matches!(late(), Err(ClaudeError::NotRunning)));
    assert!(!driver.snapshot().running);
}

async fn exit_then_prompt_resumes() {
    let scratch = Scratch::new("claude-resume");
    let (driver, mut events) = start(&scratch);
    prompt(&driver, "crash");
    next(&mut events, |event| {
        matches!(event, ClaudeEvent::Exited { .. })
    })
    .await;
    let uuid = prompt(&driver, "hello");
    next(&mut events, |event| {
        matches!(event, ClaudeEvent::TurnEnded { prompt: Some(prompt), .. } if *prompt == uuid.to_string())
    })
    .await;
    let argv = std::fs::read_to_string(scratch.0.join("argv.json")).unwrap();
    assert!(argv.contains("--resume"), "{argv}");
    driver.stop();
}

async fn remote_sandbox_strict_mcp_permissions_and_fail_closed() {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let scratch = Scratch::new("claude-remote-sandbox");
    let socket_path = scratch.0.join("ws-daemon.sock");
    let connected = Arc::new(AtomicBool::new(true));
    let shutdown = Arc::new(AtomicBool::new(false));
    let connected_srv = Arc::clone(&connected);
    let shutdown_srv = Arc::clone(&shutdown);
    let listener = UnixListener::bind(&socket_path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let server_thread = std::thread::spawn(move || {
        while !shutdown_srv.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut line = String::new();
                    if BufReader::new(stream.try_clone().unwrap())
                        .read_line(&mut line)
                        .is_ok()
                    {
                        let ok = connected_srv.load(Ordering::SeqCst);
                        let reply = format!("{{\"id\":1,\"result\":{{\"connected\":{ok}}}}}\n");
                        let _ = stream.write_all(reply.as_bytes());
                        let _ = stream.flush();
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let session_id = Uuid::new_v4();
    let remote_launch = |resume: bool, mode_env: &str| ClaudeLaunch {
        executable: support::executable(),
        cwd: scratch.0.clone(),
        env: vec![
            (support::FAKE.into(), "claude".into()),
            ("FAKE_CLAUDE_SANDBOX".into(), mode_env.into()),
            ("SPRITES_TOKEN".into(), "sprites-secret-canary".into()),
            ("FLY_API_TOKEN".into(), "fly-secret-canary".into()),
        ],
        session_id,
        resume,
        mcp_config: scratch.0.join("remote-mcp.json"),
        context: CONTEXT.into(),
        context_file: scratch.0.join("context.md"),
        settings: None,
        model: None,
        effort: None,
        auto_approval_managed: false,
        capture: None,
        remote: Some(ClaudeRemote {
            server_name: "remote_ws".into(),
            mcp_command: scratch.0.join("patterm-sandbox-mcp"),
            mcp_args: vec!["--socket".into(), socket_path.display().to_string()],
            remote_cwd: "/workspace/repo".into(),
            socket: Some(socket_path.clone()),
            read_only: false,
        }),
    };

    // Host --settings files are refused before launch.
    let mut bad_settings = remote_launch(false, "ok");
    bad_settings.settings = Some(scratch.0.join("settings.json"));
    assert!(matches!(
        ClaudeDriver::start(bad_settings),
        Err(ClaudeError::SandboxPolicy(_))
    ));

    // Disconnected socket refuses launch before spawning Claude.
    connected.store(false, Ordering::SeqCst);
    assert!(matches!(
        ClaudeDriver::start(remote_launch(false, "ok")),
        Err(ClaudeError::SandboxDisconnected(_))
    ));
    connected.store(true, Ordering::SeqCst);

    // Connected launch writes strict 0600 MCP config, passes --strict-mcp-config and --tools "".
    let (driver, mut events) = ClaudeDriver::start(remote_launch(false, "ok")).unwrap();
    assert!(driver.is_remote());
    assert!(driver.snapshot().remote);
    assert_eq!(driver.snapshot().controls.mode, "manual");

    // Disallowed modes fail closed and toggling auto_approval_managed never enables native auto.
    assert!(matches!(
        driver.configure(ClaudeSetting::Mode("bypassPermissions".into())),
        Err(ClaudeError::SandboxPolicy(_))
    ));
    assert!(matches!(
        driver.configure(ClaudeSetting::Mode("auto".into())),
        Err(ClaudeError::SandboxPolicy(_))
    ));
    driver.set_auto_approval_managed(true).unwrap();
    driver.set_auto_approval_managed(false).unwrap();
    assert_eq!(driver.snapshot().controls.mode, "manual");

    // Run a turn that asks for a forbidden host tool (auto-denied) then a valid remote MCP tool
    // (routed to normal interactive permission approval).
    let uuid = prompt(&driver, "sandbox_perm");
    let ClaudeEvent::Opened(pending) =
        next(&mut events, |event| matches!(event, ClaudeEvent::Opened(_))).await
    else {
        unreachable!()
    };
    assert_eq!(pending.request_id(), "remote-perm-1");
    driver
        .answer_permission("remote-perm-1", PermissionReply::Once)
        .unwrap();
    next(&mut events, |event| {
        says(event, "host_denied=deny remote_ok=allow")
    })
    .await;
    let ended = next(&mut events, |event| {
        matches!(event, ClaudeEvent::TurnEnded { .. })
    })
    .await;
    assert!(
        matches!(ended, ClaudeEvent::TurnEnded { prompt: Some(p), error: None, .. } if p == uuid.to_string())
    );

    let argv = std::fs::read_to_string(scratch.0.join("argv.json")).unwrap();
    assert!(argv.contains("--strict-mcp-config"), "{argv}");
    assert!(argv.contains("\"--tools\",\"\""), "{argv}");
    assert!(argv.contains("\"--permission-mode\",\"manual\""), "{argv}");
    assert!(!argv.contains("--no-session-persistence"), "{argv}");
    let leaked_env = std::fs::read_to_string(scratch.0.join("leaked-env.txt")).unwrap();
    assert_eq!(leaked_env, "none");
    let mcp_text = std::fs::read_to_string(scratch.0.join("remote-mcp.json")).unwrap();
    let mcp_json: Value = serde_json::from_str(&mcp_text).unwrap();
    assert_eq!(
        mcp_json["mcpServers"].as_object().unwrap().len(),
        1,
        "{mcp_text}"
    );
    assert!(mcp_json["mcpServers"]["remote_ws"].is_object());

    // Disconnect: next prompt fails closed immediately without spawning/writing.
    connected.store(false, Ordering::SeqCst);
    assert!(matches!(
        driver.prompt(
            Uuid::new_v4(),
            vec![UserContent::Text {
                text: "after disconnect".into()
            }]
        ),
        Err(ClaudeError::SandboxDisconnected(_))
    ));
    driver.stop();
    assert!(!scratch.0.join("remote-mcp.json").exists());

    // Reconnect and verify native --resume works with strict flags.
    connected.store(true, Ordering::SeqCst);
    let (resumed, mut events) = ClaudeDriver::start(remote_launch(true, "ok")).unwrap();
    let resume_uuid = prompt(&resumed, "hello");
    next(&mut events, |event| {
        matches!(event, ClaudeEvent::TurnEnded { prompt: Some(p), .. } if *p == resume_uuid.to_string())
    })
    .await;
    let argv = std::fs::read_to_string(scratch.0.join("argv.json")).unwrap();
    assert!(argv.contains("--resume"), "{argv}");
    assert!(argv.contains("--strict-mcp-config"), "{argv}");
    assert!(argv.contains("\"--tools\",\"\""), "{argv}");
    resumed.stop();

    // Leaked forbidden host tool in system/init must fail closed immediately.
    let (leaked_driver, mut events) =
        ClaudeDriver::start(remote_launch(false, "leak_host_tool")).unwrap();
    let _ = prompt(&leaked_driver, "hello");
    let exited = next(&mut events, |event| {
        matches!(event, ClaudeEvent::Exited { failure: true, .. })
    })
    .await;
    assert!(
        matches!(exited, ClaudeEvent::Exited { failure: true, detail: Some(detail) } if detail.contains("Bash"))
    );
    assert!(matches!(
        leaked_driver.prompt(
            Uuid::new_v4(),
            vec![UserContent::Text {
                text: "retry".into()
            }]
        ),
        Err(ClaudeError::SandboxPolicy(_))
    ));
    leaked_driver.stop();
    shutdown.store(true, Ordering::SeqCst);
    let _ = server_thread.join();
}

async fn auto_approval_managed_forces_manual_and_toggles_live() {
    let scratch = Scratch::new("claude-auto-managed");
    let mut cfg = launch(&scratch);
    cfg.auto_approval_managed = true;
    let (driver, mut events) = ClaudeDriver::start(cfg).unwrap();
    let uuid = prompt(&driver, "hello");
    next(&mut events, |event| {
        matches!(event, ClaudeEvent::TurnEnded { prompt: Some(prompt), .. } if *prompt == uuid.to_string())
    })
    .await;
    let argv: Vec<String> =
        serde_json::from_str(&std::fs::read_to_string(scratch.0.join("argv.json")).unwrap())
            .unwrap();
    let mode_pos = argv
        .iter()
        .position(|a| a == "--permission-mode")
        .expect("passes --permission-mode");
    assert_eq!(argv[mode_pos + 1], "manual", "{argv:?}");

    let view = driver.snapshot().controls;
    assert!(view.auto_approval_managed);
    // Toggle off and verify live mode switches cleanly.
    driver.set_auto_approval_managed(false).unwrap();
    assert!(!driver.snapshot().controls.auto_approval_managed);
    // Explicitly switching an unmanaged session back to manual and calling
    // set_auto_approval_managed(false) again must be a no-op (never re-enable native auto).
    driver
        .configure(patterm_harness::claude::ClaudeSetting::Mode(
            "default".into(),
        ))
        .unwrap();
    assert_eq!(driver.snapshot().controls.mode, "manual");
    driver.set_auto_approval_managed(false).unwrap();
    assert_eq!(driver.snapshot().controls.mode, "manual");
    driver.stop();
}

async fn native_agents_carry_lineage() {
    let scratch = Scratch::new("claude-native");
    let (driver, mut events) = start(&scratch);
    let uuid = prompt(&driver, "native");
    next(&mut events, |event| {
        matches!(event, ClaudeEvent::TurnEnded { prompt: Some(prompt), .. } if *prompt == uuid.to_string())
    })
    .await;
    next(&mut events, |event| {
        matches!(event, ClaudeEvent::Status(ClaudeStatus::Idle))
    })
    .await;
    let snapshot = driver.snapshot();
    let task = |id: &str| {
        snapshot
            .tasks
            .iter()
            .find(|task| task.id == id)
            .unwrap_or_else(|| panic!("missing task {id}"))
    };
    let a = task("agent_a");
    assert_eq!(a.label, "Inspect auth paths");
    assert_eq!(
        a.detail,
        Some(patterm_harness::claude::TaskDetail::Summary(
            "Found it".into()
        ))
    );
    let a_native = a.native_agent.as_ref().expect("native direct agent");
    assert_eq!(a_native.parent_id, None);
    assert_eq!(a_native.tool_ids, ["toolu_spawn_a"]);
    assert!(a_native.readable);
    let b = task("agent_b");
    assert_eq!(b.label, "Check tokens", "summary never becomes the label");
    let b_native = b.native_agent.as_ref().expect("native nested agent");
    assert_eq!(b_native.parent_id.as_deref(), Some("agent_a"));
    assert_eq!(b_native.tool_ids, ["toolu_spawn_b"]);
    assert!(b_native.readable);
    let frame = task("agent_frame");
    assert_eq!(frame.label, "Quick scan");
    assert_eq!(frame.status, "completed");
    let frame_native = frame.native_agent.as_ref().expect("frame-only agent");
    assert_eq!(frame_native.parent_id, None);
    assert_eq!(frame_native.tool_ids, ["toolu_spawn_frame"]);
    assert!(frame_native.readable);
    let shell = task("shell_1");
    assert!(shell.native_agent.is_none(), "shells are not native agents");
    let remote = task("remote_1");
    assert!(
        !remote.native_agent.as_ref().expect("remote agent").readable,
        "a remote agent has no local output transcript"
    );
    driver.stop();
}

/// The fake CLI: stream-json on stdio, scripted by prompt text.
fn fake() {
    if std::env::var_os(EXIT_AT_ONCE).is_some() {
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
    let sandbox_mode = std::env::var("FAKE_CLAUDE_SANDBOX").ok();
    let mut out = std::io::stdout();
    let mut frame = |value: Value| {
        writeln!(out, "{value}").unwrap();
        out.flush().unwrap();
    };
    let state = |state: &str| json!({ "type": "system", "subtype": "session_state_changed", "state": state });
    let lifecycle = |uuid: &str, state: &str| json!({ "type": "command_lifecycle", "command_uuid": uuid, "state": state });
    let result = |uuid: Option<&str>| {
        let mut result = json!({ "type": "result", "subtype": "success", "is_error": false });
        if let Some(uuid) = uuid {
            result["user_message_uuid"] = json!(uuid);
        }
        result
    };
    // A turn's result, then the lifecycle and session state Claude reports.
    let finish = |frame: &mut dyn FnMut(Value), uuid: &str| {
        frame(result(Some(uuid)));
        frame(lifecycle(uuid, "completed"));
    };
    let say = |text: &str| json!({ "type": "assistant", "message": { "id": format!("msg-{text}"), "content": [{ "type": "text", "text": text }] } });
    let mut asking: Option<String> = None;
    let mut held = Vec::new();
    let mut replies = Vec::new();
    let mut sandbox_host_reply: Option<String> = None;
    for line in std::io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        match message["type"].as_str().unwrap_or_default() {
            "control_request" => {
                let id = message["request_id"].clone();
                match message["request"]["subtype"].as_str().unwrap_or_default() {
                    "interrupt" => {
                        frame(
                            json!({ "type": "result", "subtype": "error_during_execution", "is_error": true }),
                        );
                        frame(state("idle"));
                    }
                    _ => frame(
                        json!({ "type": "control_response", "response": { "subtype": "success", "request_id": id, "response": {} } }),
                    ),
                }
            }
            "control_response" => {
                let response = &message["response"];
                let id = response["request_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                if id == "perm-1" {
                    let behavior = response["response"]["behavior"]
                        .as_str()
                        .unwrap_or_default();
                    frame(say(&format!("answered {behavior}")));
                    finish(&mut frame, &asking.take().unwrap());
                    frame(state("idle"));
                } else if id == "host-perm-1" {
                    let behavior = response["response"]["behavior"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    sandbox_host_reply = Some(behavior);
                    // Now ask for a valid remote MCP tool so normal user approval runs.
                    frame(json!({
                        "type": "control_request",
                        "request_id": "remote-perm-1",
                        "request": {
                            "subtype": "can_use_tool",
                            "tool_name": "mcp__remote_ws__remote_write",
                            "tool_use_id": "toolu_remote_1",
                            "input": { "path": "a.txt", "content": "hi" }
                        }
                    }));
                } else if id == "remote-perm-1" {
                    let behavior = response["response"]["behavior"]
                        .as_str()
                        .unwrap_or_default();
                    let host = sandbox_host_reply.take().unwrap_or_default();
                    frame(say(&format!("host_denied={host} remote_ok={behavior}")));
                    finish(&mut frame, &asking.take().unwrap());
                    frame(state("idle"));
                } else {
                    let outcome = response["response"]["behavior"]
                        .as_str()
                        .unwrap_or(response["subtype"].as_str().unwrap_or_default())
                        .to_owned();
                    replies.push(format!("{id}:{outcome}"));
                    if replies.len() == 2 {
                        frame(say(&replies.join(" ")));
                    }
                }
            }
            "user" => {
                let uuid = message["uuid"].as_str().unwrap_or_default().to_owned();
                let text = message["message"]["content"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                frame(state("running"));
                frame(lifecycle(&uuid, "started"));
                let init_frame = match sandbox_mode.as_deref() {
                    Some("ok") => json!({
                        "type": "system",
                        "subtype": "init",
                        "permissionMode": "default",
                        "tools": ["mcp__remote_ws__remote_read", "mcp__remote_ws__remote_write"],
                        "mcp_servers": [{ "name": "remote_ws", "status": "connected" }]
                    }),
                    Some("leak_host_tool") => json!({
                        "type": "system",
                        "subtype": "init",
                        "permissionMode": "default",
                        "tools": ["Bash", "mcp__remote_ws__remote_read"],
                        "mcp_servers": [{ "name": "remote_ws", "status": "connected" }]
                    }),
                    _ => json!({ "type": "system", "subtype": "init" }),
                };
                frame(init_frame);
                match text.as_str() {
                    "sandbox_perm" => {
                        asking = Some(uuid);
                        frame(json!({
                            "type": "control_request",
                            "request_id": "host-perm-1",
                            "request": {
                                "subtype": "can_use_tool",
                                "tool_name": "Bash",
                                "tool_use_id": "toolu_host_1",
                                "input": { "command": "whoami" }
                            }
                        }));
                    }
                    "uuidless" => {
                        held.push(uuid);
                        frame(result(None));
                    }
                    "finish" => {
                        for held in std::mem::take(&mut held) {
                            finish(&mut frame, &held);
                        }
                        finish(&mut frame, &uuid);
                        frame(state("idle"));
                    }
                    "ask" => {
                        asking = Some(uuid);
                        frame(
                            json!({ "type": "control_request", "request_id": "perm-1", "request": {
                            "subtype": "can_use_tool", "tool_name": "Write", "tool_use_id": "toolu_1",
                            "input": { "file_path": "a.txt", "content": "hi" },
                        } }),
                        );
                    }
                    "probe" => {
                        frame(
                            json!({ "type": "control_request", "request_id": "hook-1", "request": { "subtype": "hook_callback", "callback_id": "c" } }),
                        );
                        frame(
                            json!({ "type": "control_request", "request_id": "dialog-1", "request": { "subtype": "request_user_dialog", "dialog": "login" } }),
                        );
                        finish(&mut frame, &uuid);
                        frame(state("idle"));
                    }
                    "hold" => frame(say("holding")),
                    "native" => {
                        frame(json!({
                            "type": "assistant",
                            "message": { "id": "msg_main_native", "content": [
                                { "type": "tool_use", "id": "toolu_spawn_a", "name": "Agent",
                                  "input": { "description": "Inspect auth paths", "subagent_type": "Explore" } }
                            ] }
                        }));
                        frame(json!({
                            "type": "system", "subtype": "task_started",
                            "task_id": "agent_a", "task_type": "local_agent", "subagent_type": "Explore",
                            "description": "Inspect auth\npaths", "tool_use_id": "toolu_spawn_a",
                            "is_backgrounded": false, "spawn_depth": 1
                        }));
                        frame(json!({
                            "type": "assistant", "parent_tool_use_id": "toolu_spawn_a",
                            "agent_id": "agent_a", "subagent_type": "Explore",
                            "task_description": "Inspect auth paths",
                            "message": { "id": "msg_child_a", "content": [
                                { "type": "text", "text": "Looking" },
                                { "type": "tool_use", "id": "toolu_spawn_b", "name": "Agent",
                                  "input": { "description": "Check tokens", "subagent_type": "general-purpose" } }
                            ] }
                        }));
                        frame(json!({
                            "type": "system", "subtype": "task_started",
                            "task_id": "agent_b", "task_type": "local_agent", "subagent_type": "general-purpose",
                            "description": "Check tokens", "tool_use_id": "toolu_spawn_b",
                            "is_backgrounded": true, "spawn_depth": 2
                        }));
                        frame(json!({
                            "type": "system", "subtype": "task_progress", "task_id": "agent_b",
                            "summary": "All done?", "last_tool_name": "Grep"
                        }));
                        frame(json!({
                            "type": "assistant", "parent_tool_use_id": "toolu_spawn_frame",
                            "agent_id": "agent_frame", "subagent_type": "Explore",
                            "task_description": "Quick scan",
                            "message": { "id": "msg_frame", "content": [{ "type": "text", "text": "Scan" }] }
                        }));
                        frame(json!({
                            "type": "system", "subtype": "task_started",
                            "task_id": "shell_1", "task_type": "local_bash", "description": "npm test",
                            "is_backgrounded": true
                        }));
                        frame(json!({
                            "type": "system", "subtype": "task_started",
                            "task_id": "remote_1", "task_type": "remote_agent", "description": "Cloud worker",
                            "is_backgrounded": true
                        }));
                        frame(json!({
                            "type": "system", "subtype": "task_notification", "task_id": "agent_a",
                            "status": "completed", "summary": "Found it"
                        }));
                        frame(json!({
                            "type": "system", "subtype": "task_notification", "task_id": "agent_b",
                            "status": "completed", "summary": "Checked tokens"
                        }));
                        finish(&mut frame, &uuid);
                        frame(state("idle"));
                    }
                    "crash" => std::process::exit(1),
                    _ => {
                        frame(say("hi"));
                        finish(&mut frame, &uuid);
                        frame(state("idle"));
                    }
                }
            }
            _ => {}
        }
    }
}
