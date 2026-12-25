//! Reusable production Sprites sandbox runtime for Patterm.
//!
//! Provides:
//! - [`sprites`]: Direct Sprites 2 HTTP/WebSocket API client (`2026-12-01`),
//!   owned-prefix safety enforcement, verified deletion (`GET -> 404`),
//!   credential hygiene, and scoped loopback WebSocket <-> `/exec` stdio
//!   bridging.
//! - [`source`]: Clean workspace preparation (`empty`, `clone-public`, and
//!   committed-only `clean-bundle`) and atomic change recovery (binary git
//!   patches + commit bundles, or bounded `tar.gz` archives for empty folders).
//! - [`codex`]: Remote Codex `exec-server` probing/bootstrapping and scoped
//!   loopback bridge (`CodexSandboxBridge`).
//! - [`daemon`]: Remote pure-Rust `patterm-ws-daemon` bootstrapping/reuse,
//!   multiplexed JSON-RPC client, private host Unix IPC server with live
//!   reconnect support, and distributed helper binary discovery.
//! - [`claude_mcp`]: Remote-only Claude Code MCP stdio server (`remote_ws`),
//!   strict `0600` MCP config generation, and forbidden host built-in tool
//!   guards.

pub mod claude_mcp;
pub mod codex;
pub mod daemon;
pub mod source;
pub mod sprites;

pub use claude_mcp::{
    FORBIDDEN_HOST_BUILTINS, MCP_SERVER_NAME, MUTATING_OR_SHELL_TOOLS, READ_ONLY_TOOLS,
    is_forbidden_host_builtin, is_mutating_remote_tool, is_read_only_remote_tool,
    is_remote_ws_tool, validate_claude_builtin_allowlist, write_strict_mcp_config,
};
pub use codex::{
    CodexSandboxBridge, DEFAULT_CODEX_CONNECT_TIMEOUT_MS, DEFAULT_PINNED_CODEX_VERSION,
    RemoteCodexInfo, ensure_remote_codex,
};
pub use daemon::{
    RemoteDaemonBootstrap, SANDBOX_MCP_BINARY_NAME, UnixIpcServer, WS_DAEMON_BINARY_NAME,
    WorkspaceDaemonClient, bootstrap_remote_daemon, resolve_sandbox_mcp_binary,
    resolve_ws_daemon_binary,
};
pub use source::{
    AgentGitPublishRequest, DEFAULT_EMPTY_EXPORT_MAX_BYTES, DEFAULT_MAX_CLEAN_BUNDLE_BYTES,
    DEFAULT_SANDBOX_GIT_AUTHOR_EMAIL, DEFAULT_SANDBOX_GIT_AUTHOR_NAME, GitAuthorIdentity,
    MAX_PUBLISH_REQUEST_BYTES, PUBLISH_HELPER_NAME, PreparedWorkspace, PublishRequestAction,
    RetrievedCommit, RetrievedEmptyArchive, RetrievedGitChanges, RetrievedWorkspace,
    SNAPSHOT_BUNDLE_REF, WorkspacePrepareOptions, WorkspaceSource, ensure_not_shallow_repo,
    install_publish_helper, make_sandbox_branch_name, parse_publish_request_bytes,
    prepare_workspace, prepare_workspace_with_options, publish_request_home_rel_path,
    publish_request_tmp_path, resolve_host_git_identity, retrieve_empty_workspace,
    retrieve_git_changes, retrieve_workspace, validate_sandbox_branch_name,
};
pub use sprites::{
    DEFAULT_API_URL, DEFAULT_OWNED_PREFIX, ExecOutput, ExecStdioBridge, MAX_EXEC_OUTPUT_BYTES,
    MAX_HTTP_RESPONSE_BYTES, PROVIDER_LABEL, SPRITES_API_VERSION, SPRITES_API_VERSION_HEADER,
    STRIPPED_SANDBOX_ENV_VARS, SpriteRecord, SpritesClient, SpritesWsStream,
    make_owned_sprite_name, scrub_sandbox_env, validate_owned_sprite_name,
};
