//! Decode tests over hand-written ACP frames and agy's private file formats.

#![expect(
    clippy::unwrap_used,
    reason = "a fixture that fails to decode fails its test"
)]

use std::path::{Path, PathBuf};

use agent_client_protocol_schema::v1::{SessionNotification, SessionUpdate};
use base64::Engine as _;
use serde_json::{Value, json};

use super::protocol::{Elicitation, Frame, Message, permission_request};
use super::receipt::{Receipt, inbox_input, parse_timestamp};
use super::subagents::{TaskStatus, Tracker, WorkflowAgent, WorkflowLog};
use super::{
    AcpControls, AcpStatus, AcpTask, AcpUsage, McpPolicy, configured_mcp_server, option_values,
    raw_output_text,
};

fn frames() -> Vec<Frame> {
    include_str!("../../tests/fixtures/acp_frames.jsonl")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| Frame::parse(line).unwrap())
        .collect()
}

#[test]
fn frames_sort_by_json_rpc_shape() {
    let frames = frames();
    let updates: Vec<SessionNotification> = frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::Notification { method, params } if method == "session/update" => {
                Some(serde_json::from_value(params.clone()).unwrap())
            }
            _ => None,
        })
        .collect();
    assert_eq!(updates.len(), 12);
    // agy names its tools outside the spec's title, and the schema keeps it.
    let SessionUpdate::ToolCall(call) = &updates[3].update else {
        panic!("{:?}", updates[3].update)
    };
    assert_eq!(call.name.as_deref(), Some("run_command"));
    assert_eq!(
        call.raw_input,
        Some(json!({ "CommandLine": "ls", "Cwd": "." }))
    );
    assert!(matches!(
        updates[11].update,
        SessionUpdate::SessionInfoUpdate(_)
    ));

    let Frame::Request { id, method, params } = &frames[14] else {
        panic!()
    };
    assert_eq!(
        (id, method.as_str()),
        (&json!(7), "session/request_permission")
    );
    let permission = permission_request(params).unwrap();
    assert_eq!(
        permission.tool_call.fields.name.as_deref(),
        Some("mcp_patterm_todo_list")
    );
    assert_eq!(permission.options[0].option_id.0.as_ref(), "allow");

    let Frame::Request { params, .. } = &frames[15] else {
        panic!()
    };
    let form: Elicitation = serde_json::from_value(params.clone()).unwrap();
    assert_eq!(form.tool_call_id.as_deref(), Some("tc-4"));
    assert_eq!(form.mode.as_deref(), Some("form"));

    assert!(matches!(&frames[16], Frame::Request { method, .. } if method == "fs/read_text_file"));
    let Frame::Response {
        outcome: Ok(result),
        ..
    } = &frames[17]
    else {
        panic!()
    };
    assert_eq!(result["stopReason"], "end_turn");
    assert_eq!(
        frames[18],
        Frame::Response {
            id: json!(4),
            outcome: Err("Model not available".into())
        }
    );
}

#[test]
fn replies_encode_exactly() {
    let id = json!(9);
    let encode = |message: Message<'_>| serde_json::to_value(message).unwrap();
    assert_eq!(
        encode(Message::unsupported(&id)),
        json!({ "jsonrpc": "2.0", "id": 9, "error": { "code": -32601, "message": "Client capability not supported by Patterm" } })
    );
    let params = json!({ "sessionId": "s" });
    assert_eq!(
        encode(Message::notification("session/cancel", &params)),
        json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": "s" } })
    );
    let result = json!({ "outcome": { "outcome": "cancelled" } });
    assert_eq!(
        encode(Message::result(&id, &result)),
        json!({ "jsonrpc": "2.0", "id": 9, "result": { "outcome": { "outcome": "cancelled" } } })
    );
}

#[test]
fn config_options_flatten_groups() {
    let option = json!({ "options": [{ "value": "a" }, { "options": [{ "value": "b" }, { "value": "c" }] }] });
    assert_eq!(option_values(&option).collect::<Vec<_>>(), ["a", "b", "c"]);
}

#[test]
fn mcp_tools_match_the_longest_configured_server() {
    let servers = [
        json!({ "name": "patterm" }),
        json!({ "name": "patterm-todo" }),
    ];
    assert_eq!(
        configured_mcp_server(&servers, "mcp_patterm_todo_list"),
        Some("patterm-todo")
    );
    assert_eq!(
        configured_mcp_server(&servers, "mcp_patterm_spawn_agent"),
        Some("patterm")
    );
    assert_eq!(configured_mcp_server(&servers, "mcp_patterm_"), None);
    assert_eq!(configured_mcp_server(&servers, "run_command"), None);
}

#[test]
fn raw_output_text_looks_inside_wrappers() {
    assert_eq!(
        raw_output_text(&json!({ "result": [{ "text": "a" }, "b"] })),
        "a\nb"
    );
    assert_eq!(
        raw_output_text(&json!({ "output": "" , "content": "c" })),
        "c"
    );
}

#[test]
fn timestamps_parse_to_milliseconds() {
    assert_eq!(parse_timestamp("1970-01-01T00:00:01Z"), Some(1000));
    assert_eq!(
        parse_timestamp("1970-01-01T00:00:01.250999999Z"),
        Some(1250)
    );
    assert_eq!(parse_timestamp("1970-01-01T01:00:00+01:00"), Some(0));
    assert_eq!(
        parse_timestamp("2026-12-03T12:56:57Z"),
        Some(1_796_302_617_000)
    );
    assert_eq!(parse_timestamp("yesterday"), None);
}

// A user-input step as agy files it: field 1 the step type (14), field 4
// its source (3, explicit), field 19 the input with its text in field 2 and
// each image in a field 9, whose field 1 is its type.
fn inbox_step(text: &str, images: &[&str]) -> String {
    let mut input = vec![0x12, u8::try_from(text.len()).unwrap()];
    input.extend_from_slice(text.as_bytes());
    for image in images {
        let length = u8::try_from(image.len()).unwrap();
        input.extend([0x4a, length + 2, 0x0a, length]);
        input.extend_from_slice(image.as_bytes());
    }
    let mut step = vec![
        0x08,
        14,
        0x20,
        3,
        0x9a,
        0x01,
        u8::try_from(input.len()).unwrap(),
    ];
    step.extend(input);
    base64::engine::general_purpose::STANDARD.encode(step)
}

#[test]
fn inbox_steps_decode_their_text() {
    assert_eq!(
        inbox_input(&inbox_step("steer left", &["image/png"])),
        Some(("steer left".to_owned(), vec!["image/png".to_owned()]))
    );
    let mut model_step = base64::engine::general_purpose::STANDARD
        .decode(inbox_step("x", &[]))
        .unwrap();
    model_step[1] = 15;
    assert_eq!(
        inbox_input(&base64::engine::general_purpose::STANDARD.encode(model_step)),
        None
    );
    assert_eq!(inbox_input("not base64!"), None);
}

struct Brain(PathBuf);

impl Brain {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("patterm-harness-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("sess-0001/.system_generated/logs")).unwrap();
        std::fs::create_dir_all(root.join("sess-0001/.system_generated/messages")).unwrap();
        Self(root)
    }

    fn generated(&self) -> PathBuf {
        self.0.join("sess-0001/.system_generated")
    }

    fn append(&self, row: &Value) {
        use std::io::Write as _;
        for name in ["transcript.jsonl", "transcript_full.jsonl"] {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.generated().join("logs").join(name))
                .unwrap();
            writeln!(file, "{row}").unwrap();
        }
    }
}

impl Drop for Brain {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn user_row(text: &str, media: Value, at: &str) -> Value {
    json!({ "type": "USER_INPUT", "source": "USER_EXPLICIT", "content": format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>"), "media": media, "created_at": at })
}

fn path(brain: &Brain) -> &Path {
    &brain.0
}

#[test]
fn transcript_receipts_skip_history_and_allow_png_as_jpeg() {
    let brain = Brain::new();
    brain.append(&user_row("look", Value::Null, "2026-01-01T00:00:00Z"));
    let mut receipt =
        Receipt::new(path(&brain), "sess-0001", "look", vec!["image/png".into()]).unwrap();
    assert_eq!(receipt.poll(), None);
    // agy may record an inline PNG as JPEG.
    brain.append(&user_row(
        "look",
        json!([{ "mime_type": "image/jpeg" }]),
        "2099-01-01T00:00:00Z",
    ));
    assert_eq!(receipt.poll(), Some(true));

    let mut receipt =
        Receipt::new(path(&brain), "sess-0001", "look", vec!["image/gif".into()]).unwrap();
    brain.append(&user_row(
        "look",
        json!([{ "mime_type": "image/jpeg" }]),
        "2099-01-01T00:00:00Z",
    ));
    assert_eq!(receipt.poll(), Some(false));
}

#[test]
fn inbox_receipts_confirm_steers() {
    let brain = Brain::new();
    let steer = |images: &[&str]| json!({ "sender": "user", "recipient": "sess-0001", "timestamp": "2099-01-01T00:00:00.5Z", "stepPayload": inbox_step("steer left", images) });
    for (name, sent, recorded, confirmed) in [
        ("text", &[][..], &[][..], true),
        ("image", &["image/png"][..], &["image/jpeg"][..], true),
        ("lost-image", &["image/png"][..], &[][..], false),
    ] {
        let sent = sent.iter().map(|&image| image.to_owned()).collect();
        let mut receipt = Receipt::new(path(&brain), "sess-0001", "steer left", sent).unwrap();
        assert_eq!(receipt.poll(), None);
        std::fs::write(
            brain.generated().join(format!("messages/{name}.json")),
            steer(recorded).to_string(),
        )
        .unwrap();
        assert_eq!(receipt.poll(), Some(confirmed), "{name}");
    }
}

#[test]
fn workflow_logs_give_phases_agents_and_status() {
    let log = WorkflowLog::parse(
        include_str!("../../tests/fixtures/workflow_task_log.txt"),
        "",
        None,
    );
    assert_eq!(log.phases, ["Research", "Write"]);
    assert_eq!(
        log.agents,
        [
            WorkflowAgent {
                label: "Scout".into(),
                phase: Some(1),
                state: TaskStatus::Completed,
                conversation_id: Some("child-0001".into())
            },
            WorkflowAgent {
                label: "Writer".into(),
                phase: Some(2),
                state: TaskStatus::Failed,
                conversation_id: Some("child-0002".into())
            },
        ]
    );
    // A result with nothing running settles the workflow, failed if any
    // agent failed.
    assert_eq!(log.status, TaskStatus::Failed);

    let output = WorkflowLog::parse(
        "",
        include_str!("../../tests/fixtures/workflow_output.txt"),
        None,
    );
    assert_eq!(output.title.as_deref(), Some("Ship the fix"));
    assert_eq!(output.status, TaskStatus::Completed);
    assert_eq!(output.agents.len(), 1);
}

#[test]
fn native_agent_tasks_carry_lineage_and_readability() {
    use super::AcpSnapshot;
    use super::projection::AcpProjection;
    use patterm_protocol::conversation::NativeAgent;

    let brain = Brain::new();
    let mut tracker = Tracker::new(path(&brain), "sess-0001");
    let input = json!({
        "Role": "Scout",
        "TypeName": "research",
        "Prompt": "Inspect",
    });
    tracker.observe_tool_call(
        "tc-1",
        "invoke_subagent",
        input.as_object().unwrap(),
        "",
        Some(&json!({ "conversationId": "child-0001" })),
    );

    let mut tasks: Vec<AcpTask> = tracker.tasks().into_iter().map(AcpTask::Agent).collect();
    tasks.push(AcpTask::Command {
        id: "tc-2".into(),
        label: "sleep 1".into(),
        status: TaskStatus::Running,
        stoppable: true,
        stop_scope: None,
    });
    let mut driver = AcpSnapshot {
        revision: 0,
        session_id: Some("sess-0001".into()),
        status: AcpStatus::Idle,
        last_turn_boundary_at: None,
        controls: AcpControls {
            model: None,
            config_options: Vec::new(),
            mcp_policy: McpPolicy::Allow,
            commands: Vec::new(),
            title: None,
            auto_approval_managed: false,
        },
        pending: Vec::new(),
        tasks,
        usage: AcpUsage::default(),
    };
    let mut projection = AcpProjection::new(None, Vec::new());
    let first = projection.snapshot(&driver);
    let child = first
        .tasks
        .iter()
        .find(|task| task.id == "child-0001")
        .unwrap();
    assert_eq!(child.label, "Scout");
    assert_eq!(child.kind.as_deref(), Some("research"));
    assert_eq!(
        child.native_agent,
        Some(NativeAgent {
            parent_native_id: None,
            tool_ids: vec!["tool:tc-1".into()],
            readable: false,
        })
    );
    let command = first
        .tasks
        .iter()
        .find(|task| task.id == "tool:tc-2")
        .unwrap();
    assert_eq!(command.native_agent, None);

    let child_logs = brain.0.join("child-0001/.system_generated/logs");
    std::fs::create_dir_all(&child_logs).unwrap();
    std::fs::write(
        child_logs.join("transcript.jsonl"),
        format!(
            "{}\n",
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "source": "MODEL",
                "content": "done",
                "status": "DONE",
            })
        ),
    )
    .unwrap();
    tracker.sync(false);
    driver.tasks = tracker.tasks().into_iter().map(AcpTask::Agent).collect();
    let second = projection.snapshot(&driver);
    let child = second
        .tasks
        .iter()
        .find(|task| task.id == "child-0001")
        .unwrap();
    assert_eq!(
        child.native_agent,
        Some(NativeAgent {
            parent_native_id: None,
            tool_ids: vec!["tool:tc-1".into()],
            readable: true,
        })
    );

    // A child learned only from the parent transcript has no verified spawn row,
    // and a missing Role falls back to a generic label rather than the prompt.
    brain.append(&json!({
        "step_index": 1,
        "type": "PLANNER_RESPONSE",
        "source": "MODEL",
        "tool_calls": [{
            "name": "invoke_subagent",
            "args": { "Prompt": "Draft a private plan", "TypeName": "self" },
        }],
    }));
    brain.append(&json!({
        "step_index": 2,
        "type": "GENERIC",
        "source": "MODEL",
        "content": "{\"conversationId\":\"child-0002\"}",
    }));
    tracker.sync(false);
    driver.tasks = tracker.tasks().into_iter().map(AcpTask::Agent).collect();
    let third = projection.snapshot(&driver);
    let unlinked = third
        .tasks
        .iter()
        .find(|task| task.id == "child-0002")
        .unwrap();
    assert_eq!(
        unlinked.native_agent,
        Some(NativeAgent {
            parent_native_id: None,
            tool_ids: Vec::new(),
            readable: false,
        })
    );
    assert_eq!(unlinked.label, "Subagent");
    assert!(!unlinked.label.contains("private"));
    assert_eq!(unlinked.kind.as_deref(), Some("self"));
    let child = third
        .tasks
        .iter()
        .find(|task| task.id == "child-0001")
        .unwrap();
    assert_eq!(child.native_agent.as_ref().unwrap().tool_ids, ["tool:tc-1"]);
}

#[test]
fn saved_controls_keep_null_apart_from_absent() {
    use super::settings::{McpPolicy, SavedControls};
    let saved: SavedControls =
        serde_json::from_str(r#"{"model":"m","reasoning":null,"mcpPolicy":"ask"}"#).unwrap();
    assert_eq!(saved.model, Some(Some("m".into())));
    assert_eq!(saved.reasoning, Some(None));
    assert_eq!(saved.mode, None);
    assert_eq!(saved.mcp_policy, Some(McpPolicy::Ask));
    assert_eq!(
        serde_json::from_str::<SavedControls>("{}").unwrap(),
        SavedControls::default()
    );
    assert_eq!(
        serde_json::to_value(&saved).unwrap(),
        json!({ "model": "m", "reasoning": null, "mcpPolicy": "ask" })
    );
}

#[test]
fn legacy_session_controls_prefer_the_stable_file_and_regular_paths() {
    use super::settings::{McpPolicy, SavedControls, read_resume, write};
    let root = std::env::temp_dir().join(format!(
        "patterm-acp-settings-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let stable = root.join("harness/acp/settings");
    let legacy = root.join("agents/session_old/settings");
    write(
        &legacy,
        "native",
        &SavedControls {
            mcp_policy: Some(McpPolicy::Ask),
            ..SavedControls::default()
        },
    )
    .unwrap();
    let (saved, migrated) = read_resume(&stable, "native").unwrap();
    assert!(migrated);
    assert_eq!(saved.mcp_policy, Some(McpPolicy::Ask));

    write(
        &stable,
        "native",
        &SavedControls {
            mcp_policy: Some(McpPolicy::Allow),
            ..SavedControls::default()
        },
    )
    .unwrap();
    let (saved, migrated) = read_resume(&stable, "native").unwrap();
    assert!(!migrated);
    assert_eq!(saved.mcp_policy, Some(McpPolicy::Allow));

    std::fs::remove_file(
        std::fs::read_dir(&stable)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path(),
    )
    .unwrap();
    #[cfg(unix)]
    {
        let path = std::fs::read_dir(&legacy)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let target = root.join("outside.json");
        std::fs::write(&target, br#"{"mcpPolicy":"ask"}"#).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let (saved, migrated) = read_resume(&stable, "native").unwrap();
        assert!(!migrated);
        assert_eq!(saved.mcp_policy, None);
    }
    let _ = std::fs::remove_dir_all(&root);
}
