//! The Antigravity driver against a scripted fake `agy acp`.

#![expect(clippy::unwrap_used, reason = "a fake that misbehaves fails its test")]

mod support;

use std::io::{BufRead as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use agent_client_protocol_schema::v1::{ContentBlock, TextContent};
use patterm_harness::acp::{
    AcpDriver, AcpEvent, AcpLaunch, AcpNotice, AcpSetting, AcpStatus, McpPolicy,
};
use patterm_harness::{Event, PermissionReply};
use serde_json::{Value, json};
use support::Scratch;
use tokio::sync::mpsc::UnboundedReceiver;
use uuid::Uuid;

const SESSION: &str = "0b6f9a2e-5c1d-4e8f-9a3b-7c2d1e0f4a5b";
const BRAIN: &str = "FAKE_AGY_BRAIN";

fn main() -> ExitCode {
    support::main(
        fake,
        &[
            ("start_applies_controls", || {
                Box::pin(start_applies_controls())
            }),
            ("prompt_admitted_by_receipt", || {
                Box::pin(prompt_admitted_by_receipt())
            }),
            (
                "permission_round_trip",
                || Box::pin(permission_round_trip()),
            ),
            ("interrupt_cancels_the_turn", || {
                Box::pin(interrupt_cancels_the_turn())
            }),
            ("resume_reapplies_saved_controls", || {
                Box::pin(resume_reapplies_saved_controls())
            }),
            ("resume_restores_ask_and_missing_policy", || {
                Box::pin(resume_restores_ask_and_missing_policy())
            }),
            ("resume_fails_closed_for_unreadable_settings", || {
                Box::pin(resume_fails_closed_for_unreadable_settings())
            }),
            ("resume_migrates_legacy_per_session_settings", || {
                Box::pin(resume_migrates_legacy_per_session_settings())
            }),
            (
                "auto_approval_managed_forces_default_and_disables_mcp_auto_allow",
                || Box::pin(auto_approval_managed_forces_default_and_disables_mcp_auto_allow()),
            ),
        ],
    )
}

type Events = UnboundedReceiver<Event<AcpEvent>>;

fn launch(scratch: &Scratch, resume_id: Option<&str>) -> AcpLaunch {
    let brain = scratch.0.join("brain");
    std::fs::create_dir_all(&brain).unwrap();
    AcpLaunch {
        executable: support::executable(),
        cwd: scratch.0.clone(),
        env: vec![
            (support::FAKE.into(), "agy".into()),
            (BRAIN.into(), brain.display().to_string()),
        ],
        resume_id: resume_id.map(str::to_owned),
        context: "Be brief.".into(),
        model: Some("fast".into()),
        reasoning: Some("low".into()),
        restore_saved_settings: resume_id.is_some(),
        mcp_servers: Vec::new(),
        settings_directory: scratch.0.join("settings"),
        brain,
        auto_approval_managed: false,
        capture: None,
    }
}

async fn start(launch: AcpLaunch) -> (AcpDriver, Events) {
    let (driver, mut events) = AcpDriver::start(launch).unwrap();
    next(&mut events, |event| {
        matches!(event, AcpEvent::Status(AcpStatus::Idle))
    })
    .await;
    (driver, events)
}

async fn next(events: &mut Events, matches: impl Fn(&AcpEvent) -> bool) -> AcpEvent {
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

fn says(event: &AcpEvent, text: &str) -> bool {
    matches!(event, AcpEvent::Native(update) if format!("{update:?}").contains(text))
}

async fn prompt(driver: &AcpDriver, text: &str) {
    let block = ContentBlock::Text(TextContent::new(text));
    driver
        .prompt(Uuid::new_v4(), text.into(), vec![block])
        .await
        .unwrap();
}

// The configuration calls the fake received, in order.
fn calls(scratch: &Scratch) -> Vec<Value> {
    std::fs::read_to_string(scratch.0.join("calls.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn start_applies_controls() {
    let scratch = Scratch::new("acp-start");
    let (driver, _events) = start(launch(&scratch, None)).await;
    let calls = calls(&scratch);
    assert_eq!(calls[0]["method"], "session/new");
    let set: Vec<_> = calls[1..]
        .iter()
        .map(|call| (call["configId"].clone(), call["value"].clone()))
        .collect();
    assert!(set.contains(&(json!("model"), json!("fast"))), "{set:?}");
    assert!(
        set.contains(&(json!("thought_level"), json!("low"))),
        "{set:?}"
    );
    assert!(set.contains(&(json!("mode"), json!("auto"))), "{set:?}");
    assert_eq!(driver.snapshot().session_id.as_deref(), Some(SESSION));
    driver
        .configure(patterm_harness::acp::AcpSetting::Option {
            id: "thought_level".into(),
            value: "xhigh".into(),
        })
        .await
        .unwrap();
    let mut projection = patterm_harness::acp::projection::AcpProjection::new(None, vec![]);
    let snapshot = projection.snapshot(&driver.snapshot());
    let level = snapshot
        .controls
        .selectors
        .iter()
        .find(|s| s.id == "thought_level")
        .unwrap();
    assert_eq!(level.value, "xhigh");
    assert_eq!(level.options.last().unwrap().label, "XHigh");
    driver.stop().await;
}

async fn prompt_admitted_by_receipt() {
    let scratch = Scratch::new("acp-prompt");
    let (driver, mut events) = start(launch(&scratch, None)).await;
    // prompt() returns once agy's transcript shows the input.
    prompt(&driver, "hello").await;
    next(&mut events, |event| says(event, "hi there")).await;
    next(&mut events, |event| {
        matches!(event, AcpEvent::Status(AcpStatus::Idle))
    })
    .await;
    driver.stop().await;
}

async fn permission_round_trip() {
    let scratch = Scratch::new("acp-permission");
    let (driver, mut events) = start(launch(&scratch, None)).await;
    prompt(&driver, "ask").await;
    let AcpEvent::Opened(pending) =
        next(&mut events, |event| matches!(event, AcpEvent::Opened(_))).await
    else {
        unreachable!()
    };
    assert_eq!(driver.snapshot().status, AcpStatus::Permission);
    driver
        .answer_permission(pending.request_id(), &PermissionReply::Once)
        .unwrap();
    next(&mut events, |event| says(event, "chose allow-once")).await;
    next(&mut events, |event| {
        matches!(event, AcpEvent::Status(AcpStatus::Idle))
    })
    .await;
    driver.stop().await;
}

async fn interrupt_cancels_the_turn() {
    let scratch = Scratch::new("acp-interrupt");
    let (driver, mut events) = start(launch(&scratch, None)).await;
    prompt(&driver, "hold").await;
    next(&mut events, |event| says(event, "holding")).await;
    driver.interrupt().unwrap();
    next(&mut events, |event| {
        matches!(event, AcpEvent::Status(AcpStatus::Idle))
    })
    .await;
    driver.stop().await;
}

async fn resume_reapplies_saved_controls() {
    let scratch = Scratch::new("acp-resume");
    let (driver, _events) = start(launch(&scratch, None)).await;
    driver.stop().await;
    std::fs::remove_file(scratch.0.join("calls.jsonl")).unwrap();
    // `session/load` resets model and reasoning, so the saved ones go back.
    let mut resumed = launch(&scratch, Some(SESSION));
    resumed.model = None;
    resumed.reasoning = None;
    let (driver, _events) = start(resumed).await;
    let calls = calls(&scratch);
    assert_eq!(calls[0]["method"], "session/load");
    let set: Vec<_> = calls[1..]
        .iter()
        .map(|call| (call["configId"].clone(), call["value"].clone()))
        .collect();
    assert!(set.contains(&(json!("model"), json!("fast"))), "{set:?}");
    assert!(
        set.contains(&(json!("thought_level"), json!("low"))),
        "{set:?}"
    );
    driver.stop().await;

    // Older hosts saved the display name returned by agy. The next load
    // should restore the offered ID and keep it for subsequent restarts.
    let path = std::fs::read_dir(scratch.0.join("settings"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    saved["reasoning"] = json!("extra");
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    for _ in 0..2 {
        let mut resumed = launch(&scratch, Some(SESSION));
        resumed.model = None;
        resumed.reasoning = None;
        let (driver, _events) = start(resumed).await;
        let snapshot = driver.snapshot();
        let level = snapshot
            .controls
            .config_options
            .iter()
            .find(|o| o["id"] == "thought_level")
            .unwrap();
        assert_eq!(level["currentValue"], "xhigh");
        driver.stop().await;
        let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["reasoning"], "xhigh");
    }
}

async fn resume_restores_ask_and_missing_policy() {
    let scratch = Scratch::new("acp-policy-ask");
    let settings = scratch.0.join("harness/acp/settings");
    let mut fresh = launch(&scratch, None);
    fresh.settings_directory = settings.clone();
    let (driver, _events) = start(fresh).await;
    driver
        .configure(AcpSetting::McpPolicy(McpPolicy::Ask))
        .await
        .unwrap();
    assert_eq!(driver.snapshot().controls.mcp_policy, McpPolicy::Ask);
    driver.stop().await;

    let mut resumed = launch(&scratch, Some(SESSION));
    resumed.settings_directory = settings;
    resumed.model = None;
    resumed.reasoning = None;
    let (driver, _events) = start(resumed).await;
    assert_eq!(driver.snapshot().controls.mcp_policy, McpPolicy::Ask);
    driver.stop().await;

    // A conversation with no saved file keeps the default allow policy.
    let missing = Scratch::new("acp-policy-missing");
    let mut resumed = launch(&missing, Some(SESSION));
    resumed.settings_directory = missing.0.join("harness/acp/settings");
    resumed.model = None;
    resumed.reasoning = None;
    let (driver, mut events) = AcpDriver::start(resumed).unwrap();
    let mut unreadable = false;
    loop {
        let event = next(&mut events, |_| true).await;
        if matches!(&event, AcpEvent::Notice(AcpNotice::SettingsUnreadable(_))) {
            unreadable = true;
        }
        if matches!(event, AcpEvent::Status(AcpStatus::Idle)) {
            break;
        }
    }
    assert!(!unreadable);
    assert_eq!(driver.snapshot().controls.mcp_policy, McpPolicy::Allow);
    driver.stop().await;
}

async fn resume_fails_closed_for_unreadable_settings() {
    let scratch = Scratch::new("acp-policy-unreadable");
    let settings = scratch.0.join("harness/acp/settings");
    let mut fresh = launch(&scratch, None);
    fresh.settings_directory = settings.clone();
    let (driver, _events) = start(fresh).await;
    driver.stop().await;
    let path = std::fs::read_dir(&settings)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(&path, b"not json").unwrap();

    let mut resumed = launch(&scratch, Some(SESSION));
    resumed.settings_directory = settings;
    resumed.model = None;
    resumed.reasoning = None;
    let (driver, mut events) = AcpDriver::start(resumed).unwrap();
    let mut unreadable = false;
    loop {
        let event = next(&mut events, |_| true).await;
        if matches!(&event, AcpEvent::Notice(AcpNotice::SettingsUnreadable(_))) {
            unreadable = true;
        }
        if matches!(event, AcpEvent::Status(AcpStatus::Idle)) {
            break;
        }
    }
    assert!(unreadable);
    assert_eq!(driver.snapshot().controls.mcp_policy, McpPolicy::Ask);
    driver.stop().await;
}

async fn resume_migrates_legacy_per_session_settings() {
    let scratch = Scratch::new("acp-policy-legacy");
    let legacy = scratch.0.join("agents/session_old/settings");
    let stable = scratch.0.join("harness/acp/settings");
    let mut fresh = launch(&scratch, None);
    fresh.settings_directory = legacy.clone();
    let (driver, _events) = start(fresh).await;
    driver
        .configure(AcpSetting::McpPolicy(McpPolicy::Ask))
        .await
        .unwrap();
    driver.stop().await;

    let mut resumed = launch(&scratch, Some(SESSION));
    resumed.settings_directory = stable.clone();
    resumed.model = None;
    resumed.reasoning = None;
    let (driver, _events) = start(resumed).await;
    assert_eq!(driver.snapshot().controls.mcp_policy, McpPolicy::Ask);
    driver.stop().await;
    assert_eq!(std::fs::read_dir(&stable).unwrap().count(), 1);

    // A stale legacy Ask must not override the stable saved policy.
    let stable_path = std::fs::read_dir(&stable)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(&stable_path, br#"{"mcpPolicy":"allow"}"#).unwrap();
    let legacy_path = std::fs::read_dir(&legacy)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(&legacy_path, br#"{"mcpPolicy":"ask"}"#).unwrap();
    let mut resumed = launch(&scratch, Some(SESSION));
    resumed.settings_directory = stable;
    resumed.model = None;
    resumed.reasoning = None;
    let (driver, _events) = start(resumed).await;
    assert_eq!(driver.snapshot().controls.mcp_policy, McpPolicy::Allow);
    driver.stop().await;
}

async fn auto_approval_managed_forces_default_and_disables_mcp_auto_allow() {
    let scratch = Scratch::new("acp-auto-managed");
    let mut cfg = launch(&scratch, None);
    cfg.auto_approval_managed = true;
    let (driver, mut events) = start(cfg).await;
    let mode_of = |d: &AcpDriver| {
        d.snapshot()
            .controls
            .config_options
            .iter()
            .find(|o| o["id"] == "mode")
            .and_then(|o| o["currentValue"].as_str())
            .map(str::to_owned)
    };
    assert!(driver.snapshot().controls.auto_approval_managed);
    assert_eq!(
        mode_of(&driver).as_deref(),
        Some("default"),
        "managed ACP session forces default mode"
    );
    // Toggle off restores unmanaged state without corrupting saved policy, and waits for native confirmation.
    assert!(driver.set_auto_approval_managed(false).await.unwrap());
    assert!(!driver.snapshot().controls.auto_approval_managed);
    assert_eq!(driver.snapshot().controls.mcp_policy, McpPolicy::Allow);
    // Toggle back on confirms native `default` mode synchronously against the fake ACP daemon.
    assert!(driver.set_auto_approval_managed(true).await.unwrap());
    assert_eq!(mode_of(&driver).as_deref(), Some("default"));

    // Busy turn: On -> Off(deferred) keeps auto_approval_managed=true until native restore,
    // and reversing back Off -> On before turn end cancels the deferred disable immediately.
    prompt(&driver, "hold").await;
    next(&mut events, |event| says(event, "holding")).await;
    assert!(
        !driver.set_auto_approval_managed(false).await.unwrap(),
        "disabling while busy must defer until turn ends"
    );
    assert!(
        driver.snapshot().controls.auto_approval_managed,
        "deferred disable must not clear auto_approval_managed before native restore"
    );
    assert!(
        driver.set_auto_approval_managed(true).await.unwrap(),
        "reversing a deferred toggle back to confirmed state must cancel pending immediately"
    );
    driver.interrupt().unwrap();
    next(&mut events, |event| {
        matches!(event, AcpEvent::Status(AcpStatus::Idle))
    })
    .await;
    assert!(driver.snapshot().controls.auto_approval_managed);
    assert_eq!(
        mode_of(&driver).as_deref(),
        Some("default"),
        "cancelled deferred disable must not restore native auto after turn ends"
    );

    // Busy turn: On -> Off(deferred) stays managed while busy and only transitions to Idle
    // after the deferred native restore confirms `mode = auto` and `auto_approval_managed = false`.
    prompt(&driver, "hold").await;
    next(&mut events, |event| says(event, "holding")).await;
    assert!(!driver.set_auto_approval_managed(false).await.unwrap());
    assert!(driver.snapshot().controls.auto_approval_managed);
    driver.interrupt().unwrap();
    next(&mut events, |event| {
        matches!(event, AcpEvent::Status(AcpStatus::Idle))
    })
    .await;
    assert!(
        !driver.snapshot().controls.auto_approval_managed,
        "deferred disable must be confirmed before Idle is emitted"
    );
    assert_eq!(mode_of(&driver).as_deref(), Some("auto"));

    driver.stop().await;
}

/// The fake agent: ACP JSON-RPC on stdio, scripted by prompt text. It
/// writes the transcript rows agy writes, which confirm a prompt arrived.
fn fake() {
    let transcript: PathBuf = PathBuf::from(std::env::var(BRAIN).unwrap())
        .join(SESSION)
        .join(".system_generated/logs");
    std::fs::create_dir_all(&transcript).unwrap();
    let transcript = transcript.join("transcript_full.jsonl");
    let mut out = std::io::stdout();
    let mut send = |value: Value| {
        writeln!(out, "{value}").unwrap();
        out.flush().unwrap();
    };
    let record = |value: &Value| {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("calls.jsonl")
            .unwrap();
        writeln!(file, "{value}").unwrap();
    };
    let say = |text: &str| {
        json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": SESSION,
            "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } } } })
    };
    let mut options = json!([
        { "id": "model", "name": "Model", "type": "select", "currentValue": "slow",
          "options": [{ "value": "slow", "name": "Slow" }, { "value": "fast", "name": "Fast" }] },
        { "id": "thought_level", "name": "Thinking", "type": "select", "currentValue": "high",
          "options": [{ "value": "low", "name": "Low" }, { "value": "high", "name": "High" },
                      { "value": "xhigh", "name": "Extra" }] },
        { "id": "mode", "name": "Mode", "type": "select", "currentValue": "default",
          "options": [{ "value": "default", "name": "Default" }, { "value": "auto", "name": "Auto" }] },
    ]);
    // The prompt waiting for an answer or a cancel, by its request id.
    let mut open: Option<Value> = None;
    for line in std::io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let id = message["id"].clone();
        let params = &message["params"];
        let reply = |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
        match message["method"].as_str() {
            Some("initialize") => send(reply(json!({
                "protocolVersion": 1,
                "agentCapabilities": { "loadSession": true, "_meta": { "antigravity": { "systemPrompt": { "append": true } } } },
            }))),
            Some(method @ ("session/new" | "session/load")) => {
                record(&json!({ "method": method }));
                send(reply(
                    json!({ "sessionId": SESSION, "configOptions": options }),
                ));
            }
            Some("session/set_config_option") => {
                record(params);
                for option in options.as_array_mut().unwrap() {
                    if option["id"] == params["configId"] {
                        option["currentValue"] = if params["value"] == "xhigh" {
                            json!("extra")
                        } else {
                            params["value"].clone()
                        };
                    }
                }
                send(reply(json!({ "configOptions": options })));
            }
            Some("session/prompt") => {
                let text = params["prompt"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                // agy stamps rows to the second; a time ahead of the send
                // is always new to the receipt.
                let row = json!({ "source": "USER_EXPLICIT", "type": "USER_INPUT",
                    "created_at": "2099-01-01T00:00:00Z", "content": format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>") });
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&transcript)
                    .unwrap();
                writeln!(file, "{row}").unwrap();
                match text.as_str() {
                    "ask" => {
                        open = Some(id.clone());
                        send(
                            json!({ "jsonrpc": "2.0", "id": 50, "method": "session/request_permission", "params": {
                            "sessionId": SESSION,
                            "toolCall": { "toolCallId": "tool-1", "title": "Write a.txt", "kind": "edit", "status": "pending" },
                            "options": [
                                { "optionId": "allow-once", "name": "Allow", "kind": "allow_once" },
                                { "optionId": "reject-once", "name": "Reject", "kind": "reject_once" },
                            ],
                        } }),
                        );
                    }
                    "hold" => {
                        open = Some(id.clone());
                        send(say("holding"));
                    }
                    _ => {
                        send(say("hi there"));
                        send(reply(json!({ "stopReason": "end_turn" })));
                    }
                }
            }
            Some("session/cancel") => {
                if let Some(id) = open.take() {
                    send(
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "cancelled" } }),
                    );
                }
            }
            Some(_) => send(
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "unknown" } }),
            ),
            // The answer to the permission request.
            None => {
                let choice = message["result"]["outcome"]["optionId"]
                    .as_str()
                    .unwrap_or("none");
                send(say(&format!("chose {choice}")));
                if let Some(id) = open.take() {
                    send(
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn" } }),
                    );
                }
            }
        }
    }
}
