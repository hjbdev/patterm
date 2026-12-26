//! Runtime bridge boundary between `patterm-server` and `patterm-sandbox`.
//!
//! All Sprites 2 API calls, source preparation, change retrieval, Codex remote
//! exec-server bridges, and Claude remote workspace daemon/IPC bridges pass
//! through this module so credentials are never logged or leaked.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::http::StatusCode;
use patterm_protocol::harness_host::{ClaudeRemote, CodexRemote};
use patterm_protocol::sandboxes::{SandboxGitCommit, SandboxPublishRequest, SandboxSourceKind};
use patterm_sandbox::claude_mcp::MCP_SERVER_NAME;
use patterm_sandbox::codex::{
    CodexSandboxBridge, DEFAULT_CODEX_CONNECT_TIMEOUT_MS, DEFAULT_PINNED_CODEX_VERSION,
    RemoteCodexInfo,
};
use patterm_sandbox::daemon::{
    UnixIpcServer, WorkspaceDaemonClient, resolve_sandbox_mcp_binary, resolve_ws_daemon_binary,
};
use patterm_sandbox::driver::SandboxDriver;
use patterm_sandbox::source::{
    PublishRequestAction, RetrievedWorkspace, WorkspacePrepareOptions, WorkspaceSource,
    resolve_host_git_identity,
};
use patterm_sandbox::sprites::SpritesDriver;

use crate::error::{AppError, AppResult};

#[derive(Clone, Debug)]
pub struct CreatedSprite {
    pub name: String,
    pub id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RetrievedGit {
    pub remote_head: String,
    pub remote_branch: String,
    pub base_commit: String,
    pub base_is_ancestor: bool,
    pub patch_path: String,
    pub patch_bytes: u64,
    pub patch_sha256: String,
    pub combined_patch_path: Option<String>,
    pub combined_patch_bytes: u64,
    pub combined_patch_sha256: Option<String>,
    pub bundle_path: Option<String>,
    pub bundle_bytes: u64,
    pub commits: Vec<SandboxGitCommit>,
    pub changed_files: Vec<String>,
    pub clean_apply_verified: bool,
    pub publish_request: Option<SandboxPublishRequest>,
    pub publish_request_error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RetrievedEmpty {
    pub archive_path: String,
    pub archive_bytes: u64,
    pub archive_sha256: String,
    pub files: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum RetrievedOutcome {
    Git(Box<RetrievedGit>),
    Empty(RetrievedEmpty),
}

/// Active host-side bridge owned by the server for a running sandbox session.
pub enum ActiveBridge {
    Codex(CodexSandboxBridge),
    Claude {
        ipc: UnixIpcServer,
        daemon: WorkspaceDaemonClient,
    },
}

impl ActiveBridge {
    pub fn is_connected(&self) -> bool {
        match self {
            Self::Codex(bridge) => bridge.is_connected(),
            Self::Claude { ipc, .. } => ipc.is_connected(),
        }
    }

    pub fn close(self) {
        match self {
            Self::Codex(bridge) => {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        bridge.close().await;
                    });
                }
            }
            Self::Claude { ipc, daemon } => {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        ipc.close().await;
                        daemon.close().await;
                    });
                }
            }
        }
    }
}

/// Prepared harness-host remote endpoint + its active bridge handle.
pub enum PreparedBridge {
    Codex {
        remote: CodexRemote,
        bridge: ActiveBridge,
    },
    Claude {
        remote: ClaudeRemote,
        bridge: ActiveBridge,
    },
}

/// Scrubs sandbox provider secrets (`SPRITES_TOKEN`, `FLY_API_TOKEN`) from
/// child process environments.
pub fn scrub_env(env: &mut Vec<(String, String)>) {
    patterm_sandbox::scrub_sandbox_env(env);
}

/// Redacts a token if it ever accidentally appeared in a provider error message.
pub fn sanitize_error(message: impl Into<String>, token: Option<&str>) -> String {
    let mut text = message.into();
    if let Some(token) = token.filter(|t| t.len() >= 4) {
        text = text.replace(token, "<redacted>");
    }
    text
}

fn driver(api_url: &str, owned_prefix: &str, token: &str) -> AppResult<Arc<dyn SandboxDriver>> {
    let sprites =
        SpritesDriver::with_owned_prefix(api_url, token, owned_prefix).map_err(|error| {
            AppError::http(
                StatusCode::BAD_GATEWAY,
                sanitize_error(error.to_string(), Some(token)),
            )
        })?;
    Ok(Arc::new(sprites))
}

pub async fn create_sprite(
    api_url: &str,
    owned_prefix: &str,
    token: &str,
    sprite_name: &str,
    sandbox_id: &str,
    project_id: &str,
) -> AppResult<CreatedSprite> {
    let driver = driver(api_url, owned_prefix, token)?;
    let labels = vec![
        "patterm-managed".to_owned(),
        format!("patterm-sandbox:{sandbox_id}"),
        format!("patterm-project:{project_id}"),
    ];
    let record = driver
        .create_instance(sprite_name, &labels, None)
        .await
        .map_err(|error| {
            AppError::http(
                StatusCode::BAD_GATEWAY,
                sanitize_error(error.to_string(), Some(token)),
            )
        })?;
    Ok(CreatedSprite {
        name: record.name,
        id: record.id,
    })
}

pub async fn get_sprite_exists(
    api_url: &str,
    owned_prefix: &str,
    token: &str,
    sprite_name: &str,
) -> AppResult<bool> {
    let driver = driver(api_url, owned_prefix, token)?;
    let record = driver.get_instance(sprite_name).await.map_err(|error| {
        AppError::http(
            StatusCode::BAD_GATEWAY,
            sanitize_error(error.to_string(), Some(token)),
        )
    })?;
    Ok(record.is_some())
}

pub async fn delete_sprite_verified(
    api_url: &str,
    owned_prefix: &str,
    token: &str,
    sprite_name: &str,
) -> AppResult<()> {
    let driver = driver(api_url, owned_prefix, token)?;
    driver.delete_instance(sprite_name).await.map_err(|error| {
        AppError::http(
            StatusCode::BAD_GATEWAY,
            sanitize_error(error.to_string(), Some(token)),
        )
    })
}

pub async fn ensure_remote_codex(
    api_url: &str,
    owned_prefix: &str,
    token: &str,
    sprite_name: &str,
    existing_bin: Option<&str>,
) -> AppResult<String> {
    let driver = driver(api_url, owned_prefix, token)?;
    let pinned = std::env::var("PATTERM_REMOTE_CODEX_VERSION")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_PINNED_CODEX_VERSION.to_owned());
    let info =
        patterm_sandbox::ensure_remote_codex(driver.as_ref(), sprite_name, &pinned, existing_bin)
            .await
            .map_err(|error| {
                AppError::http(
                    StatusCode::BAD_GATEWAY,
                    sanitize_error(error.to_string(), Some(token)),
                )
            })?;
    Ok(info.binary_path)
}

pub async fn bootstrap_remote_daemon(
    api_url: &str,
    owned_prefix: &str,
    token: &str,
    sprite_name: &str,
    sandbox_id: &str,
) -> AppResult<String> {
    let driver = driver(api_url, owned_prefix, token)?;
    let local_bin = resolve_ws_daemon_binary();
    let info = patterm_sandbox::bootstrap_remote_daemon(
        driver.as_ref(),
        sprite_name,
        sandbox_id,
        local_bin.as_deref(),
    )
    .await
    .map_err(|error| {
        AppError::http(
            StatusCode::BAD_GATEWAY,
            sanitize_error(error.to_string(), Some(token)),
        )
    })?;
    Ok(info.remote_binary_path)
}

#[allow(clippy::too_many_arguments)]
pub async fn prepare_workspace(
    api_url: &str,
    owned_prefix: &str,
    token: &str,
    sprite_name: &str,
    source_kind: SandboxSourceKind,
    source_path: &Path,
    base_commit: Option<&str>,
    assigned_branch: Option<&str>,
    remote_dir: &str,
) -> AppResult<()> {
    let driver = driver(api_url, owned_prefix, token)?;
    let (source, options) = match source_kind {
        SandboxSourceKind::Empty => (
            WorkspaceSource::Empty,
            WorkspacePrepareOptions {
                branch_name: None,
                git_identity: None,
                install_publish_helper: false,
                publish_helper_dir: None,
            },
        ),
        SandboxSourceKind::GitBundle => {
            let repo_for_id = source_path.to_path_buf();
            let identity =
                tokio::task::spawn_blocking(move || resolve_host_git_identity(&repo_for_id))
                    .await
                    .unwrap_or_default();
            (
                WorkspaceSource::CleanBundle {
                    local_repo: source_path.to_path_buf(),
                    git_ref: base_commit
                        .map(str::to_owned)
                        .unwrap_or_else(|| "HEAD".to_owned()),
                },
                WorkspacePrepareOptions {
                    branch_name: assigned_branch.map(str::to_owned),
                    git_identity: Some(identity),
                    install_publish_helper: true,
                    publish_helper_dir: None,
                },
            )
        }
    };
    patterm_sandbox::prepare_workspace_with_options(
        driver.as_ref(),
        sprite_name,
        &source,
        remote_dir,
        &options,
    )
    .await
    .map_err(|error| {
        AppError::http(
            StatusCode::BAD_GATEWAY,
            sanitize_error(error.to_string(), Some(token)),
        )
    })?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn start_codex_bridge(
    api_url: &str,
    owned_prefix: &str,
    token: &str,
    sprite_name: &str,
    remote_codex_bin: &str,
    remote_dir: &str,
    environment_id: &str,
) -> AppResult<PreparedBridge> {
    let driver = driver(api_url, owned_prefix, token)?;
    let info = RemoteCodexInfo {
        binary_path: remote_codex_bin.to_owned(),
        version: String::new(),
        bootstrapped: false,
    };
    let bridge = CodexSandboxBridge::start(driver, sprite_name, &info, remote_dir, environment_id)
        .await
        .map_err(|error| {
            AppError::http(
                StatusCode::BAD_GATEWAY,
                sanitize_error(error.to_string(), Some(token)),
            )
        })?;
    let remote = CodexRemote {
        environment_id: bridge.environment_id().to_owned(),
        exec_server_url: bridge.ws_url(),
        auth_bearer_token: bridge.capability_token().to_owned(),
        remote_cwd: bridge.remote_dir().to_owned(),
        connect_timeout_ms: Some(DEFAULT_CODEX_CONNECT_TIMEOUT_MS),
    };
    Ok(PreparedBridge::Codex {
        remote,
        bridge: ActiveBridge::Codex(bridge),
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn start_claude_bridge(
    api_url: &str,
    owned_prefix: &str,
    token: &str,
    sprite_name: &str,
    remote_daemon_bin: &str,
    remote_dir: &str,
    runtime_dir: PathBuf,
) -> AppResult<PreparedBridge> {
    let mcp_command = resolve_sandbox_mcp_binary().ok_or_else(|| {
        AppError::http(
            StatusCode::INTERNAL_SERVER_ERROR,
            "patterm-sandbox-mcp helper binary was not found alongside patterm-server",
        )
    })?;
    let driver = driver(api_url, owned_prefix, token)?;
    let daemon =
        WorkspaceDaemonClient::connect(driver.as_ref(), sprite_name, remote_daemon_bin, remote_dir)
            .await
            .map_err(|error| {
                AppError::http(
                    StatusCode::BAD_GATEWAY,
                    sanitize_error(error.to_string(), Some(token)),
                )
            })?;
    let ipc = UnixIpcServer::start(&runtime_dir, daemon.clone()).map_err(|error| {
        AppError::http(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("could not start sandbox IPC server: {error}"),
        )
    })?;
    let socket_path = ipc.socket_path().to_path_buf();
    let remote = ClaudeRemote {
        server_name: MCP_SERVER_NAME.to_owned(),
        mcp_command,
        mcp_args: vec![
            "--socket".to_owned(),
            socket_path.to_string_lossy().into_owned(),
        ],
        remote_cwd: remote_dir.to_owned(),
        socket: Some(socket_path),
        read_only: false,
    };
    Ok(PreparedBridge::Claude {
        remote,
        bridge: ActiveBridge::Claude { ipc, daemon },
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn retrieve_workspace(
    api_url: &str,
    owned_prefix: &str,
    token: &str,
    sprite_name: &str,
    remote_dir: &str,
    source_kind: SandboxSourceKind,
    source_path: &Path,
    base_commit: Option<&str>,
    retrieval_id: &str,
    output_dir: &Path,
) -> AppResult<RetrievedOutcome> {
    let driver = driver(api_url, owned_prefix, token)?;
    let (base, verify_repo) = match source_kind {
        SandboxSourceKind::GitBundle => (base_commit, Some(source_path)),
        SandboxSourceKind::Empty => (None, None),
    };
    let outcome = patterm_sandbox::retrieve_workspace(
        driver.as_ref(),
        sprite_name,
        remote_dir,
        base,
        output_dir,
        verify_repo,
        None,
    )
    .await
    .map_err(|error| {
        let status = if patterm_sandbox::is_diverged_staged_index_error(&error) {
            StatusCode::CONFLICT
        } else {
            StatusCode::BAD_GATEWAY
        };
        AppError::http(status, sanitize_error(error.to_string(), Some(token)))
    })?;
    Ok(match outcome {
        RetrievedWorkspace::Git(git) => {
            let commits: Vec<SandboxGitCommit> = git
                .commits
                .into_iter()
                .map(|c| SandboxGitCommit {
                    sha: c.sha,
                    short_sha: c.short_sha,
                    subject: c.subject,
                    author_name: c.author_name,
                    authored_at: c.authored_at,
                })
                .collect();
            let publish_request = git.publish_request.map(|req| {
                let matches_retrieval_head = req
                    .commit
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_none_or(|c| c == git.remote_head);
                SandboxPublishRequest {
                    retrieval_id: retrieval_id.to_owned(),
                    action: Some(match req.action {
                        PublishRequestAction::PushBranch => "push-branch".to_owned(),
                        PublishRequestAction::OpenPr => "open-pr".to_owned(),
                    }),
                    title: req.title,
                    body: req.body,
                    base_branch: req.base_branch,
                    summary: req.summary,
                    requested_commit: req.commit,
                    draft: req.draft,
                    matches_retrieval_head,
                    dismissed: false,
                    captured_at: req
                        .requested_at
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(crate::time::now_iso),
                }
            });
            RetrievedOutcome::Git(Box::new(RetrievedGit {
                remote_head: git.remote_head,
                remote_branch: git.remote_branch,
                base_commit: git.base_commit,
                base_is_ancestor: git.base_is_ancestor,
                patch_path: git.patch_path,
                patch_bytes: u64::try_from(git.patch_bytes).unwrap_or(u64::MAX),
                patch_sha256: git.patch_sha256,
                combined_patch_path: (!git.combined_patch_path.is_empty())
                    .then_some(git.combined_patch_path),
                combined_patch_bytes: u64::try_from(git.combined_patch_bytes).unwrap_or(u64::MAX),
                combined_patch_sha256: (!git.combined_patch_sha256.is_empty())
                    .then_some(git.combined_patch_sha256),
                bundle_path: git.bundle_path,
                bundle_bytes: u64::try_from(git.bundle_bytes).unwrap_or(u64::MAX),
                commits,
                changed_files: git.changed_files,
                clean_apply_verified: git.clean_apply_verified,
                publish_request,
                publish_request_error: git.publish_request_error,
            }))
        }
        RetrievedWorkspace::Empty(empty) => RetrievedOutcome::Empty(RetrievedEmpty {
            archive_path: empty.archive_path,
            archive_bytes: u64::try_from(empty.archive_bytes).unwrap_or(u64::MAX),
            archive_sha256: empty.archive_sha256,
            files: empty.files,
        }),
    })
}
