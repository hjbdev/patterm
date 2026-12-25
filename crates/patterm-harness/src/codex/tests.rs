#![expect(
    clippy::unwrap_used,
    reason = "a fixture that fails to decode fails its test"
)]

use super::reads::{next_cursor, parse_cursor};
use super::start::{
    enabled_mcp_servers, inline_mcp_secret, is_valid_cli_mcp_name, validate_remote_launch,
    validate_thread_environments, workspace_write_policy,
};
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

#[test]
fn remote_launch_validation_fails_closed() {
    let base_remote = || CodexRemote {
        environment_id: "sprite-1".into(),
        exec_server_url: "ws://127.0.0.1:42000".into(),
        auth_bearer_token: "secret-bearer-canary".into(),
        remote_cwd: "/workspace/repo".into(),
        connect_timeout_ms: Some(20_000),
    };
    let base_launch = |remote: CodexRemote| CodexLaunch {
        executable: PathBuf::from("/usr/bin/codex"),
        cwd: PathBuf::from("/tmp/host-empty"),
        env: vec![],
        runtime_dir: PathBuf::from("/tmp/run"),
        config: vec![],
        identity: None,
        resume_id: None,
        context: String::new(),
        settings: CodexSettings::default(),
        capture: None,
        remote: Some(remote),
    };

    let valid = base_remote();
    assert!(validate_remote_launch(&base_launch(valid.clone()), &valid).is_ok());

    // Non-loopback exec-server URL is refused.
    let mut bad_url = base_remote();
    bad_url.exec_server_url = "wss://evil.example.com/ws".into();
    assert!(matches!(
        validate_remote_launch(&base_launch(bad_url.clone()), &bad_url),
        Err(CodexError::SandboxPolicy(_))
    ));

    // Relative remote_cwd is refused.
    let mut rel_cwd = base_remote();
    rel_cwd.remote_cwd = "workspace/repo".into();
    assert!(matches!(
        validate_remote_launch(&base_launch(rel_cwd.clone()), &rel_cwd),
        Err(CodexError::SandboxPolicy(_))
    ));

    // Local Patterm identity is refused.
    let mut with_id = base_launch(base_remote());
    with_id.identity = Some("mcp_123".into());
    assert!(matches!(
        validate_remote_launch(&with_id, with_id.remote.as_ref().unwrap()),
        Err(CodexError::SandboxPolicy(_))
    ));

    // Any mcp_servers or sandbox_mode/approval_policy override is refused.
    for entry in [
        "mcp_servers.patterm.command=\"patterm-mcp\"",
        "sandbox_mode=\"danger-full-access\"",
        "approval_policy=\"never\"",
        "custom=\"secret-bearer-canary\"",
    ] {
        let mut bad_cfg = base_launch(base_remote());
        bad_cfg.config.push(entry.into());
        assert!(
            matches!(
                validate_remote_launch(&bad_cfg, bad_cfg.remote.as_ref().unwrap()),
                Err(CodexError::SandboxPolicy(_))
            ),
            "{entry}"
        );
    }
}

#[test]
fn thread_environment_validation_requires_sole_remote_match() {
    let ok = json!({
        "thread": {
            "id": "thread-1",
            "environments": [{ "environmentId": "sprite-1", "cwd": "/workspace" }]
        },
        "sandbox": { "type": "workspaceWrite" }
    });
    assert!(validate_thread_environments(&ok, "sprite-1", "/workspace").is_ok());

    // Missing environments, wrong count, mismatched cwd, or dangerFullAccess fail closed.
    for bad in [
        json!({ "thread": { "id": "thread-1" } }),
        json!({ "thread": { "id": "thread-1", "environments": [] } }),
        json!({
            "thread": {
                "id": "thread-1",
                "environments": [
                    { "environmentId": "sprite-1", "cwd": "/workspace" },
                    { "environmentId": "local", "cwd": "/tmp" }
                ]
            }
        }),
        json!({
            "thread": {
                "id": "thread-1",
                "environments": [{ "environmentId": "sprite-1", "cwd": "/wrong" }]
            }
        }),
        json!({
            "thread": {
                "id": "thread-1",
                "environments": [{ "environmentId": "sprite-1", "cwd": "/workspace" }]
            },
            "sandbox": { "type": "dangerFullAccess" }
        }),
    ] {
        assert!(
            matches!(
                validate_thread_environments(&bad, "sprite-1", "/workspace"),
                Err(CodexError::SandboxPolicy(_))
            ),
            "{bad}"
        );
    }
}

#[test]
fn enabled_host_mcp_detection_and_cli_key_validation() {
    let config = json!({
        "config": {
            "mcp_servers": {
                "enabled_default": { "command": "/bin/a" },
                "enabled_true": { "command": "/bin/b", "enabled": true },
                "disabled": { "command": "/bin/c", "enabled": false },
                "dotted.server": { "command": "/bin/d", "enabled": true }
            }
        }
    });
    assert_eq!(
        enabled_mcp_servers(&config),
        vec!["dotted.server", "enabled_default", "enabled_true"]
    );
    assert!(is_valid_cli_mcp_name("plain_mcp-1"));
    assert!(!is_valid_cli_mcp_name("dotted.server"));
    assert!(!is_valid_cli_mcp_name(""));
}

#[test]
fn remote_workspace_write_policy_includes_git_dir_without_network() {
    assert_eq!(
        workspace_write_policy("/workspace/repo"),
        json!({
            "type": "workspaceWrite",
            "writableRoots": ["/workspace/repo", "/workspace/repo/.git"],
            "networkAccess": false,
        })
    );
    assert_eq!(
        workspace_write_policy("/workspace/repo/"),
        json!({
            "type": "workspaceWrite",
            "writableRoots": ["/workspace/repo/", "/workspace/repo/.git"],
            "networkAccess": false,
        })
    );
}
