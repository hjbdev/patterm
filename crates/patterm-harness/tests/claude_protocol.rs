//! Claude stream-json frames decode, round-trip and encode as the CLI expects.

#![expect(
    clippy::unwrap_used,
    reason = "a fixture that fails to decode fails its test"
)]

use patterm_harness::claude::{
    ControlReply, ControlRequest, ControlResponse, FlagSettings, FormResult, Frame, Inbound,
    InboundRequest, InboundRequestKind, Outbound, PermissionDecision, SystemEvent, UserContent,
    UserMessage,
};
use serde_json::{Value, json};

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter(|line| !line.trim().is_empty())
}

#[test]
fn known_frames_decode_and_round_trip() {
    for line in lines(include_str!("fixtures/claude_inbound.jsonl")) {
        let frame = Inbound::parse(line).unwrap();
        let Inbound::Known(known) = &frame else {
            panic!("not typed: {line}")
        };
        if let Frame::System(system) = known
            && let SystemEvent::Other(_) = system.event
        {
            // `init` carries nothing the driver reads.
            assert_eq!(
                system.event.subtype(),
                "init",
                "untyped system frame: {line}"
            );
        }
        let encoded = serde_json::to_string(&frame).unwrap();
        assert_eq!(Inbound::parse(&encoded).unwrap(), frame, "{line}");
    }
}

#[test]
fn drifted_frames_fall_back_to_json() {
    for line in lines(include_str!("fixtures/claude_unknown.jsonl")) {
        match Inbound::parse(line).unwrap() {
            Inbound::Other(value) => {
                assert_eq!(value, serde_json::from_str::<Value>(line).unwrap())
            }
            Inbound::Known(Frame::System(system)) => {
                assert!(matches!(system.event, SystemEvent::Other(_)))
            }
            Inbound::Known(frame) => panic!("drift decoded as {frame:?}"),
        }
    }
}

#[test]
fn control_requests_sort_by_subtype() {
    let requests: Vec<_> = lines(include_str!("fixtures/claude_inbound.jsonl"))
        .filter_map(|line| match Inbound::parse(line).unwrap() {
            Inbound::Known(Frame::ControlRequest(request)) => Some(request),
            _ => None,
        })
        .collect();
    let kinds: Vec<_> = requests
        .iter()
        .map(|request| match &request.request {
            InboundRequest::Known(InboundRequestKind::CanUseTool(tool))
                if tool.questions().is_some() =>
            {
                "question"
            }
            InboundRequest::Known(InboundRequestKind::CanUseTool(_)) => "permission",
            InboundRequest::Known(InboundRequestKind::Elicitation(_)) => "form",
            InboundRequest::Known(InboundRequestKind::RequestUserDialog { .. }) => "dialog",
            InboundRequest::Other(_) => "other",
        })
        .collect();
    assert_eq!(kinds, ["permission", "question", "form", "dialog", "other"]);
    assert_eq!(requests[4].request.subtype(), "hook_callback");
}

fn encoded(frame: &Outbound) -> Value {
    serde_json::to_value(frame).unwrap()
}

#[test]
fn user_prompts_encode_exactly() {
    let frame = Outbound::User {
        message: UserMessage {
            role: "user",
            content: vec![
                UserContent::Text {
                    text: "Look".into(),
                },
                UserContent::image("image/png", "aGk="),
                UserContent::text_file("notes", Some("notes.txt".into())),
            ],
        },
        parent_tool_use_id: None,
        session_id: "s".into(),
        uuid: "u".into(),
    };
    assert_eq!(
        encoded(&frame),
        json!({
            "type": "user",
            "message": { "role": "user", "content": [
                { "type": "text", "text": "Look" },
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "aGk=" } },
                { "type": "document", "source": { "type": "text", "media_type": "text/plain", "data": "notes" }, "title": "notes.txt" },
            ] },
            "parent_tool_use_id": null,
            "session_id": "s",
            "uuid": "u",
        })
    );
}

#[test]
fn control_requests_encode_exactly() {
    let request = |request| {
        encoded(&Outbound::ControlRequest {
            request_id: "r".into(),
            request,
        })
    };
    assert_eq!(
        request(ControlRequest::Initialize),
        json!({ "type": "control_request", "request_id": "r", "request": { "subtype": "initialize" } })
    );
    assert_eq!(
        request(ControlRequest::Interrupt)["request"],
        json!({ "subtype": "interrupt" })
    );
    assert_eq!(
        request(ControlRequest::GetSettings)["request"],
        json!({ "subtype": "get_settings" })
    );
    assert_eq!(
        request(ControlRequest::SetModel {
            model: "haiku".into()
        })["request"],
        json!({ "subtype": "set_model", "model": "haiku" })
    );
    assert_eq!(
        request(ControlRequest::SetPermissionMode {
            mode: "plan".into()
        })["request"],
        json!({ "subtype": "set_permission_mode", "mode": "plan" })
    );
    assert_eq!(
        request(ControlRequest::ApplyFlagSettings {
            settings: FlagSettings { effort_level: None }
        })["request"],
        json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": null } })
    );
    assert_eq!(
        request(ControlRequest::StopTask {
            task_id: "t".into()
        })["request"],
        json!({ "subtype": "stop_task", "task_id": "t" })
    );
    assert_eq!(
        request(ControlRequest::GenerateSessionTitle {
            description: "d".into(),
            persist: true
        })["request"],
        json!({ "subtype": "generate_session_title", "description": "d", "persist": true })
    );
}

#[test]
fn control_replies_encode_exactly() {
    let reply = |response| encoded(&Outbound::ControlResponse { response });
    let success = |response| {
        reply(ControlResponse::Success {
            request_id: "r".into(),
            response,
        })
    };
    assert_eq!(
        success(ControlReply::Permission(PermissionDecision::Allow {
            updated_input: json!({ "command": "ls" }),
            updated_permissions: Some(
                json!([{ "type": "setMode", "mode": "acceptEdits", "destination": "session" }])
            ),
        })),
        json!({ "type": "control_response", "response": { "subtype": "success", "request_id": "r", "response": {
            "behavior": "allow",
            "updatedInput": { "command": "ls" },
            "updatedPermissions": [{ "type": "setMode", "mode": "acceptEdits", "destination": "session" }],
        } } })
    );
    assert_eq!(
        success(ControlReply::Permission(PermissionDecision::Deny {
            message: "No".into(),
            interrupt: false
        }))["response"]["response"],
        json!({ "behavior": "deny", "message": "No", "interrupt": false })
    );
    assert_eq!(
        success(ControlReply::Permission(PermissionDecision::Cancelled))["response"]["response"],
        json!({ "behavior": "cancelled" })
    );
    assert_eq!(
        success(ControlReply::Form(FormResult {
            action: "cancel",
            content: None
        }))["response"]["response"],
        json!({ "action": "cancel" })
    );
    assert_eq!(
        reply(ControlResponse::Error {
            request_id: "r".into(),
            error: "Patterm does not handle hook_callback".into()
        }),
        json!({ "type": "control_response", "response": { "subtype": "error", "request_id": "r", "error": "Patterm does not handle hook_callback" } })
    );
}
