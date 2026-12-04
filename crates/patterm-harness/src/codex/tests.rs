#![expect(
    clippy::unwrap_used,
    reason = "a fixture that fails to decode fails its test"
)]

use super::reads::{next_cursor, parse_cursor};
use super::start::inline_mcp_secret;
use super::turns::not_steerable;
use super::*;

#[test]
fn busy_turns_are_read_from_the_message() {
    let message = "failed to submit turn input: ActiveTurnNotSteerable { turn_kind: Compact }";
    assert_eq!(not_steerable(message).as_deref(), Some("compact"));
    assert_eq!(
        not_steerable("ActiveTurnNotSteerable{turn_kind:Review}").as_deref(),
        Some("review")
    );
    assert_eq!(not_steerable("no active turn to interrupt"), None);
}

#[test]
fn cursors_round_trip_as_codex_sent_them() {
    let string = json!({ "data": [{}], "nextCursor": "{\"offset\":50}" });
    assert_eq!(next_cursor(&string).as_deref(), Some("{\"offset\":50}"));
    assert_eq!(parse_cursor("{\"offset\":50}"), json!("{\"offset\":50}"));

    let object = json!({ "data": [{}], "nextCursor": { "offset": 50 } });
    let cursor = next_cursor(&object).unwrap();
    assert_eq!(parse_cursor(&cursor), json!({ "offset": 50 }));

    // An empty page marks the start of the thread, whatever the cursor.
    assert_eq!(next_cursor(&json!({ "data": [], "nextCursor": "x" })), None);
    assert_eq!(
        next_cursor(&json!({ "data": [{}], "nextCursor": "" })),
        None
    );
}

#[test]
fn goals_need_an_objective() {
    let goal = threads::goal(&json!({
        "objective": "ship it", "status": "budgetLimited", "tokensUsed": 10, "updatedAt": 2,
    }))
    .unwrap();
    assert_eq!(goal.status, GoalStatus::BudgetLimited);
    assert_eq!(goal.tokens_used, Some(10));
    assert_eq!(
        goal.updated_at,
        Some(SystemTime::UNIX_EPOCH + Duration::from_secs(2))
    );
    assert_eq!(
        threads::goal(&json!({ "objective": "", "status": "active" })),
        None
    );
    assert_eq!(threads::goal(&Value::Null), None);
}

#[test]
fn only_the_unmaterialised_resume_refusal_starts_fresh() {
    let failure = RpcFailure {
        message: "no rollout found for thread id thread-1".into(),
        code: Some(-32600),
        definitive: true,
    };
    assert!(failure.is_unmaterialised("thread-1"));
    // The message names the requested thread, so another thread's refusal
    // is not this one.
    assert!(!failure.is_unmaterialised("thread-2"));
    for other in [
        RpcFailure {
            code: Some(-32000),
            ..failure.clone()
        },
        RpcFailure {
            message: "no rollout found for thread id thread-1: permission denied".into(),
            ..failure.clone()
        },
        RpcFailure {
            definitive: false,
            ..failure.clone()
        },
    ] {
        assert!(!other.is_unmaterialised("thread-1"));
    }
}

#[test]
fn inline_mcp_credentials_are_refused() {
    for entry in [
        "mcp_servers.vendor.env.API_TOKEN=\"x\"",
        "mcp_servers.vendor.env={ API_TOKEN = \"x\" }",
        "mcp_servers.\"my.server\".env.TOKEN=\"x\"",
        "mcp_servers.vendor.http_headers.Authorization=\"Bearer x\"",
        "mcp_servers.vendor.bearer_token=\"x\"",
        "mcp_servers.vendor={ command = \"x\", env = { A = \"b\" } }",
        "mcp_servers={ vendor = { command = \"x\" } }",
        " mcp_servers . vendor . env . A = \"x\"",
    ] {
        assert!(inline_mcp_secret(entry).is_some(), "{entry}");
    }
    for entry in [
        "mcp_servers.vendor.env_vars=[\"API_TOKEN\"]",
        "mcp_servers.vendor.bearer_token_env_var=\"PROXY\"",
        "mcp_servers.vendor.env_http_headers.Authorization=\"AUTH\"",
        "mcp_servers.vendor.command=\"env\"",
        "mcp_servers.vendor.args=[\"--env=x\"]",
        "model=\"gpt\"",
        "shell_environment_policy.set.A=\"b\"",
    ] {
        assert_eq!(inline_mcp_secret(entry), None, "{entry}");
    }
}
