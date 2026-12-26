//! Reusable production sandbox runtime for Patterm.
//!
//! Architecture:
//! - [`driver`]: Small provider-independent [`SandboxDriver`] and
//!   [`SandboxExecStream`] traits covering ONLY lifecycle, reconnect, streamed
//!   exec/file transfer, and verified destruction.
//! - [`sprites`]: Fly.io Sprites 2 [`SpritesDriver`] implementing
//!   [`SandboxDriver`] (`2026-12-01` API).
//! - [`source`]: Provider-independent workspace preparation (`empty`,
//!   `clone-public`, and committed-only `clean-bundle` with named
//!   `patterm/<friendly_id>` branch, host author identity, and declarative
//!   outside-checkout `patterm-publish` helper) and atomic change retrieval.
//! - [`codex`]: Provider-independent remote Codex `exec-server` probing and
//!   scoped loopback bridge ([`CodexSandboxBridge`]).
//! - [`daemon`]: Provider-independent pure-Rust `patterm-ws-daemon`
//!   bootstrapping/reuse, multiplexed JSON-RPC client, cross-platform private
//!   local IPC server, and distributed helper binary discovery.
//! - [`claude_mcp`]: Provider-independent remote-only Claude Code MCP stdio
//!   server (`remote_ws`), private strict MCP config writer, and host built-in
//!   tool guards.

pub mod claude_mcp;
pub mod codex;
pub mod daemon;
pub mod driver;
pub mod source;
pub mod sprites;

/// Whether remote sandboxes are enabled/supported on this host OS (`true` on
/// Linux and macOS; `false` on Windows while Windows sandbox hosting remains
/// unsupported, though this crate still compiles cleanly on all three OSes).
pub const SANDBOX_HOST_SUPPORTED: bool = cfg!(unix);

pub use claude_mcp::{
    FORBIDDEN_HOST_BUILTINS, MCP_SERVER_NAME, MUTATING_OR_SHELL_TOOLS, READ_ONLY_TOOLS,
    is_forbidden_host_builtin, is_mutating_remote_tool, is_read_only_remote_tool,
    is_remote_ws_tool, validate_claude_builtin_allowlist, write_strict_mcp_config,
};
pub use codex::{
    CodexSandboxBridge, DEFAULT_CODEX_CONNECT_TIMEOUT_MS, DEFAULT_PINNED_CODEX_VERSION,
    RemoteCodexInfo, ensure_remote_codex, probe_remote_codex_exec_server,
};
pub use daemon::{
    RemoteDaemonBootstrap, SANDBOX_MCP_BINARY_NAME, UnixIpcServer, WS_DAEMON_BINARY_NAME,
    WorkspaceDaemonClient, bootstrap_remote_daemon, resolve_sandbox_mcp_binary,
    resolve_ws_daemon_binary,
};
pub use driver::{
    BoxFuture, ExecOutput, ExecStreamEvent, MAX_EXEC_OUTPUT_BYTES, STRIPPED_SANDBOX_ENV_VARS,
    SandboxDriver, SandboxExecStream, SandboxInstance, make_owned_instance_name, scrub_sandbox_env,
    validate_owned_instance_name,
};
pub use source::{
    AgentGitPublishRequest, DEFAULT_EMPTY_EXPORT_MAX_BYTES, DEFAULT_MAX_CLEAN_BUNDLE_BYTES,
    DEFAULT_SANDBOX_GIT_AUTHOR_EMAIL, DEFAULT_SANDBOX_GIT_AUTHOR_NAME, DivergedStagedIndexError,
    GitAuthorIdentity, MAX_PUBLISH_REQUEST_BYTES, PUBLISH_HELPER_NAME, PreparedWorkspace,
    PublishRequestAction, RetrievedCommit, RetrievedEmptyArchive, RetrievedGitChanges,
    RetrievedWorkspace, SNAPSHOT_BUNDLE_REF, WorkspacePrepareOptions, WorkspaceSource,
    ensure_not_shallow_repo, install_publish_helper, is_diverged_staged_index_error,
    make_sandbox_branch_name, parse_publish_request_bytes, prepare_workspace,
    prepare_workspace_with_options, publish_request_home_rel_path, publish_request_tmp_path,
    resolve_host_git_identity, retrieve_empty_workspace, retrieve_git_changes, retrieve_workspace,
    validate_sandbox_branch_name,
};
pub use sprites::{
    DEFAULT_API_URL, DEFAULT_OWNED_PREFIX, MAX_HTTP_RESPONSE_BYTES, PROVIDER_LABEL,
    SPRITES_API_VERSION, SPRITES_API_VERSION_HEADER, SpriteRecord, SpritesClient, SpritesDriver,
    SpritesWsStream, make_owned_sprite_name, validate_owned_sprite_name,
};
