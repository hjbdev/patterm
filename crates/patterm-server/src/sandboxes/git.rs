//! Host-owned Git bring-forward for Sprites sandboxes:
//! - Read-only bundle/commit inspection and preflight (`GET /api/sandboxes/{sandbox}/git`)
//! - Committed-only diff preview (`GET /api/sandboxes/{sandbox}/retrievals/{retrieval}/commits-patch`)
//! - Owner-confirmed local branch import (`patterm/sb-<id>`) without touching checkout/index
//! - Owner-confirmed non-force push of exact reviewed commit to project `origin`
//! - Owner-confirmed native `gh` / `tea` pull request creation after push
//! - Review-only `patterm-publish` request dismissal
//!
//! Host owns all Git and provider credentials. Every mutating action is
//! serialized per sandbox, re-validates the host repository and `origin`
//! remote fresh from host Git config, checks destination fingerprint equality,
//! and refuses stale retrievals, collisions, unrelated histories, checked-out
//! target branches, and local drift.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use axum::http::StatusCode;
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::sandboxes::{
    ImportSandboxCommits, OpenSandboxPullRequest, PushSandboxBranch, SandboxGitActionPreflight,
    SandboxGitCommit, SandboxGitImportResult, SandboxGitPrResult, SandboxGitProvider,
    SandboxGitPullRequest, SandboxGitPushResult, SandboxGitStatus, SandboxPatch,
    SandboxPublishRequest, SandboxSourceKind,
};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::Command;

use super::store::{self, RetrievalRow, SandboxRow};
use crate::app::App;
use crate::error::{AppError, AppResult};
use crate::events;
use crate::time::now_iso;

/// Ref inside captured `commits.bundle` created by `patterm-sandbox`.
pub const SNAPSHOT_BUNDLE_REF: &str = patterm_sandbox::SNAPSHOT_BUNDLE_REF;

const GIT_TIMEOUT: Duration = Duration::from_secs(60);
const CLI_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_CMD_OUTPUT: usize = 4 * 1024 * 1024;
const MAX_COMMITS_PATCH_BYTES: usize = 2 * 1024 * 1024;
const MAX_PR_TITLE_CHARS: usize = 256;
const MAX_PR_BODY_BYTES: usize = 64 * 1024;

/// Deterministic, immutable assigned branch for a Git-backed sandbox, including
/// pre-existing sessions created before the `assigned_branch` column existed.
pub fn assigned_branch_for(sandbox_id: &str, stored: Option<&str>) -> String {
    if let Some(branch) = stored.map(str::trim).filter(|b| !b.is_empty()) {
        return branch.to_owned();
    }
    let suffix = sandbox_id.strip_prefix("sandbox_").unwrap_or(sandbox_id);
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in suffix.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if matches!(ch, '-' | '_' | '.') && !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "workspace" } else { slug };
    let mut branch = format!("patterm/sb-{slug}");
    if branch.len() > 64 {
        branch.truncate(64);
        while branch.ends_with('-') {
            branch.pop();
        }
    }
    branch
}

fn validate_assigned_branch(branch: &str) -> AppResult<()> {
    if !branch.starts_with("patterm/") || branch.len() <= "patterm/".len() || branch.len() > 64 {
        return Err(AppError::refused(format!(
            "Invalid assigned sandbox branch '{branch}'"
        )));
    }
    let rest = &branch["patterm/".len()..];
    if rest.starts_with('-')
        || rest.contains("..")
        || !rest
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(AppError::refused(format!(
            "Invalid assigned sandbox branch '{branch}'"
        )));
    }
    Ok(())
}

fn validate_base_branch_name(branch: &str) -> AppResult<String> {
    let trimmed = branch.trim();
    if trimmed.is_empty()
        || trimmed.len() > 200
        || trimmed.starts_with('-')
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || trimmed.ends_with(".lock")
        || trimmed.contains("..")
        || trimmed.contains("//")
        || trimmed.contains("@{")
        || trimmed.chars().any(|ch| {
            ch.is_control()
                || ch.is_whitespace()
                || matches!(ch, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        })
    {
        return Err(AppError::refused(format!(
            "Invalid target base branch name: '{trimmed}'"
        )));
    }
    Ok(trimmed.to_owned())
}

fn validate_commit_sha(sha: &str) -> AppResult<&str> {
    let trimmed = sha.trim();
    let valid = (trimmed.len() == 40 || trimmed.len() == 64)
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit());
    if !valid {
        return Err(AppError::refused(format!(
            "Invalid commit SHA: '{trimmed}'"
        )));
    }
    Ok(trimmed)
}

/// Strips any embedded userinfo credentials from a Git remote URL so secrets
/// never appear in UI payloads, logs, diagnostics, or target fingerprints.
pub fn sanitize_remote_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains("://")
        && let Ok(mut parsed) = url::Url::parse(trimmed)
    {
        if !parsed.username().is_empty() || parsed.password().is_some() {
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
        }
        return parsed.to_string();
    }
    // SCP-like `user:pass@host:owner/repo.git` -> keep `user@host:...` with password stripped.
    if let Some((userinfo, rest)) = trimmed.split_once('@')
        && !userinfo.contains('/')
        && let Some((user, _pass)) = userinfo.split_once(':')
    {
        return format!("{user}@{rest}");
    }
    trimmed.to_owned()
}

/// Parses `(host_lowercase, owner, repo)` from an HTTPS, SSH, or SCP-like Git remote URL.
fn parse_remote_host_owner_repo(raw: &str) -> Option<(String, String, String)> {
    let trimmed = raw.trim();
    let (host, path) = if trimmed.contains("://") {
        let parsed = url::Url::parse(trimmed).ok()?;
        if parsed.scheme() == "file" {
            return None;
        }
        let host = parsed.host_str()?.to_ascii_lowercase();
        let port = parsed
            .port()
            .filter(|p| ![22, 80, 443].contains(p))
            .map(|p| format!(":{p}"))
            .unwrap_or_default();
        (format!("{host}{port}"), parsed.path().to_owned())
    } else if let Some((left, path)) = trimmed.split_once(':') {
        if path.starts_with("//") || left.contains('/') {
            return None;
        }
        let host = left
            .rsplit_once('@')
            .map_or(left, |(_, host)| host)
            .to_ascii_lowercase();
        if host.is_empty() {
            return None;
        }
        (host, path.to_owned())
    } else {
        return None;
    };

    let clean = path
        .trim_start_matches('/')
        .trim_end_matches('/')
        .strip_suffix(".git")
        .unwrap_or(path.trim_start_matches('/').trim_end_matches('/'));
    let parts: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() != 2 {
        return None;
    }
    Some((host, parts[0].to_owned(), parts[1].to_owned()))
}

fn detect_provider(raw_url: &str) -> (SandboxGitProvider, Option<String>) {
    let Some((host, owner, repo)) = parse_remote_host_owner_repo(raw_url) else {
        return (SandboxGitProvider::Unsupported, None);
    };
    let slug = format!("{host}/{owner}/{repo}");
    let host_only = host.split(':').next().unwrap_or(&host);

    if let Ok(extra_gh) = std::env::var("PATTERM_SANDBOX_GITHUB_HOSTS")
        && extra_gh
            .split(',')
            .any(|h| h.trim().eq_ignore_ascii_case(host_only))
    {
        return (SandboxGitProvider::Github, Some(slug));
    }
    if let Ok(extra_gt) = std::env::var("PATTERM_SANDBOX_GITEA_HOSTS")
        && extra_gt
            .split(',')
            .any(|h| h.trim().eq_ignore_ascii_case(host_only))
    {
        return (SandboxGitProvider::Gitea, Some(slug));
    }

    if host_only == "github.com" || host_only.ends_with(".github.com") {
        (SandboxGitProvider::Github, Some(slug))
    } else if host_only == "codeberg.org"
        || host_only.contains("gitea")
        || host_only.contains("forgejo")
        || host_only.starts_with("git.")
    {
        (SandboxGitProvider::Gitea, Some(slug))
    } else {
        (SandboxGitProvider::Unsupported, Some(slug))
    }
}

fn resolve_cli_binary(provider: SandboxGitProvider) -> Option<PathBuf> {
    let (env_override, name) = match provider {
        SandboxGitProvider::Github => ("PATTERM_GH_BIN", "gh"),
        SandboxGitProvider::Gitea => ("PATTERM_TEA_BIN", "tea"),
        SandboxGitProvider::Unsupported => return None,
    };
    if let Ok(explicit) = std::env::var(env_override) {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_file() {
                return Some(path);
            }
            return None;
        }
    }
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{name}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

struct HostRepoCheck {
    valid: bool,
    error: Option<String>,
    canonical_path: PathBuf,
    git_dir: Option<PathBuf>,
}

async fn inspect_host_repo(source_path: &Path, base_commit: Option<&str>) -> HostRepoCheck {
    let fallback = HostRepoCheck {
        valid: false,
        error: None,
        canonical_path: source_path.to_path_buf(),
        git_dir: None,
    };
    if !source_path.is_dir() {
        return HostRepoCheck {
            error: Some("Host repository directory no longer exists.".to_owned()),
            ..fallback
        };
    }
    let canonical = source_path
        .canonicalize()
        .unwrap_or_else(|_| source_path.to_path_buf());
    let toplevel = match run_git(&canonical, &["rev-parse", "--show-toplevel"]).await {
        Ok(out) => out.trim().to_owned(),
        Err(err) => {
            return HostRepoCheck {
                error: Some(format!("Host path is not a valid Git repository: {err}")),
                canonical_path: canonical,
                ..fallback
            };
        }
    };
    if Path::new(&toplevel).canonicalize().ok().as_ref() != Some(&canonical) {
        return HostRepoCheck {
            error: Some("Host path is not the top-level Git worktree for this project.".to_owned()),
            canonical_path: canonical,
            ..fallback
        };
    }
    if let Ok(shallow) = run_git(&canonical, &["rev-parse", "--is-shallow-repository"]).await
        && shallow.trim().eq_ignore_ascii_case("true")
    {
        return HostRepoCheck {
            error: Some(
                "Host Git repository is shallow. Fetch full history first (`git fetch --unshallow`)."
                    .to_owned(),
            ),
            canonical_path: canonical,
            ..fallback
        };
    }
    let git_dir_raw = match run_git(&canonical, &["rev-parse", "--git-common-dir"]).await {
        Ok(out) => out.trim().to_owned(),
        Err(err) => {
            return HostRepoCheck {
                error: Some(format!("Could not locate host Git metadata: {err}")),
                canonical_path: canonical,
                ..fallback
            };
        }
    };
    let git_dir = if Path::new(&git_dir_raw).is_absolute() {
        PathBuf::from(git_dir_raw)
    } else {
        canonical.join(git_dir_raw)
    };
    if let Some(base) = base_commit {
        let rev = format!("{base}^{{commit}}");
        if run_git(&canonical, &["cat-file", "-e", &rev])
            .await
            .is_err()
        {
            return HostRepoCheck {
                error: Some(format!(
                    "Host repository no longer contains sandbox base commit {base}."
                )),
                canonical_path: canonical,
                git_dir: Some(git_dir),
                ..fallback
            };
        }
    }
    HostRepoCheck {
        valid: true,
        error: None,
        canonical_path: canonical,
        git_dir: Some(git_dir),
    }
}

struct OriginCheck {
    valid: bool,
    error: Option<String>,
    fetch_url_sanitized: Option<String>,
    push_url_sanitized: Option<String>,
    pr_provider: SandboxGitProvider,
    pr_repo_slug: Option<String>,
    pr_cli: Option<String>,
    pr_cli_available: bool,
    pr_unavailable_reason: Option<String>,
    default_base_branch: Option<String>,
    base_branch_candidates: Vec<String>,
}

async fn inspect_origin_remote(repo: &Path) -> OriginCheck {
    let invalid = |msg: String| OriginCheck {
        valid: false,
        error: Some(msg),
        fetch_url_sanitized: None,
        push_url_sanitized: None,
        pr_provider: SandboxGitProvider::Unsupported,
        pr_repo_slug: None,
        pr_cli: None,
        pr_cli_available: false,
        pr_unavailable_reason: Some(
            "Configure a valid 'origin' remote on the host first.".to_owned(),
        ),
        default_base_branch: None,
        base_branch_candidates: Vec::new(),
    };

    let fetch_raw = match run_git(repo, &["remote", "get-url", "--all", "origin"]).await {
        Ok(out) => out,
        Err(_) => {
            return invalid("Host repository has no 'origin' remote configured.".to_owned());
        }
    };
    let fetch_urls: Vec<String> = fetch_raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    if fetch_urls.len() != 1 {
        return invalid(format!(
            "Remote 'origin' has {} fetch URLs; expected exactly 1.",
            fetch_urls.len()
        ));
    }

    let push_raw = match run_git(repo, &["remote", "get-url", "--push", "--all", "origin"]).await {
        Ok(out) => out,
        Err(err) => {
            return invalid(format!(
                "Could not inspect push destination for remote 'origin': {err}"
            ));
        }
    };
    let push_urls: Vec<String> = push_raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    if push_urls.len() != 1 {
        return invalid(format!(
            "Remote 'origin' has {} push destinations; refusing ambiguous multi-destination push.",
            push_urls.len()
        ));
    }

    let fetch_url = &fetch_urls[0];
    let push_url = &push_urls[0];
    let fetch_sanitized = sanitize_remote_url(fetch_url);
    let push_sanitized = sanitize_remote_url(push_url);

    if fetch_url.starts_with('-') || push_url.starts_with('-') {
        return invalid("Remote 'origin' URL cannot start with '-'.".to_owned());
    }
    if push_url != fetch_url {
        return OriginCheck {
            valid: false,
            error: Some(
                "Remote 'origin' push URL differs from its fetch URL (pushurl / insteadOf); refusing ambiguous push destination."
                    .to_owned(),
            ),
            fetch_url_sanitized: Some(fetch_sanitized),
            push_url_sanitized: Some(push_sanitized),
            pr_provider: SandboxGitProvider::Unsupported,
            pr_repo_slug: None,
            pr_cli: None,
            pr_cli_available: false,
            pr_unavailable_reason: Some(
                "Resolve the origin pushurl mismatch on the host before pushing or opening a PR."
                    .to_owned(),
            ),
            default_base_branch: None,
            base_branch_candidates: Vec::new(),
        };
    }

    let (pr_provider, pr_repo_slug) = detect_provider(&fetch_sanitized);
    let pr_cli = match pr_provider {
        SandboxGitProvider::Github => Some("gh".to_owned()),
        SandboxGitProvider::Gitea => Some("tea".to_owned()),
        SandboxGitProvider::Unsupported => None,
    };
    let pr_cli_available = resolve_cli_binary(pr_provider).is_some();
    let pr_unavailable_reason = match pr_provider {
        SandboxGitProvider::Unsupported => Some(
            "Origin remote is not a recognized GitHub or Gitea repository. Push works normally; set PATTERM_SANDBOX_GITEA_HOSTS or PATTERM_SANDBOX_GITHUB_HOSTS on the host for custom domains."
                .to_owned(),
        ),
        SandboxGitProvider::Github if !pr_cli_available => {
            Some("GitHub CLI (`gh`) is not installed on this host.".to_owned())
        }
        SandboxGitProvider::Gitea if !pr_cli_available => {
            Some("Gitea CLI (`tea`) is not installed on this host.".to_owned())
        }
        _ => None,
    };

    let default_base_branch = run_git(
        repo,
        &["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"],
    )
    .await
    .ok()
    .and_then(|s| s.trim().strip_prefix("origin/").map(str::to_owned))
    .filter(|s| !s.is_empty());

    let mut candidates = Vec::new();
    if let Some(default) = &default_base_branch {
        candidates.push(default.clone());
    }
    if let Ok(refs) = run_git(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/remotes/origin",
        ],
    )
    .await
    {
        for line in refs.lines().map(str::trim) {
            if let Some(branch) = line.strip_prefix("origin/")
                && !branch.is_empty()
                && branch != "HEAD"
                && !branch.starts_with("patterm/")
                && !candidates.iter().any(|existing| existing == branch)
            {
                candidates.push(branch.to_owned());
            }
        }
    }
    let resolved_default = default_base_branch
        .or_else(|| {
            ["main", "master"]
                .into_iter()
                .find(|b| candidates.iter().any(|c| c == b))
                .map(str::to_owned)
        })
        .or_else(|| candidates.first().cloned());

    OriginCheck {
        valid: true,
        error: None,
        fetch_url_sanitized: Some(fetch_sanitized),
        push_url_sanitized: Some(push_sanitized),
        pr_provider,
        pr_repo_slug,
        pr_cli,
        pr_cli_available,
        pr_unavailable_reason,
        default_base_branch: resolved_default,
        base_branch_candidates: candidates,
    }
}

/// Computes a deterministic SHA-256 fingerprint binding the reviewed host repo,
/// credential-stripped `origin` fetch/push destination, and PR provider/repo.
fn compute_target_fingerprint(
    host_name: &str,
    repo_check: &HostRepoCheck,
    origin: &OriginCheck,
) -> Option<String> {
    if !repo_check.valid || !origin.valid {
        return None;
    }
    let fetch_url = origin.fetch_url_sanitized.as_deref()?;
    let push_url = origin.push_url_sanitized.as_deref()?;
    let slug = origin.pr_repo_slug.as_deref().unwrap_or("");
    let canonical = format!(
        "v1\n{host_name}\n{}\n{fetch_url}\n{push_url}\n{}\n{slug}\n",
        repo_check.canonical_path.to_string_lossy(),
        origin.pr_provider.as_str(),
    );
    Some(hex::encode(Sha256::digest(canonical.as_bytes())))
}

fn fingerprints_match(expected: &str, actual: &str) -> bool {
    let a = expected.trim().as_bytes();
    let b = actual.trim().as_bytes();
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// Checks if `branch` (`refs/heads/...`) is currently checked out in ANY
/// worktree of `repo` (main checkout or linked worktrees).
async fn branch_checked_out_worktree(repo: &Path, branch: &str) -> AppResult<Option<String>> {
    let out = run_git(repo, &["worktree", "list", "--porcelain"])
        .await
        .map_err(|err| AppError::msg(format!("Could not inspect host worktrees: {err}")))?;
    let target_ref = format!("refs/heads/{branch}");
    let mut current_wt: Option<String> = None;
    for line in out.lines() {
        if let Some(wt) = line.strip_prefix("worktree ") {
            current_wt = Some(wt.trim().to_owned());
        } else if let Some(b) = line.strip_prefix("branch ")
            && b.trim() == target_ref
        {
            return Ok(Some(
                current_wt.unwrap_or_else(|| repo.to_string_lossy().into_owned()),
            ));
        } else if line.trim().is_empty() {
            current_wt = None;
        }
    }
    Ok(None)
}

async fn local_branch_oid(repo: &Path, branch: &str) -> Option<String> {
    let refname = format!("refs/heads/{branch}^{{commit}}");
    run_git(repo, &["rev-parse", "-q", "--verify", &refname])
        .await
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

async fn remote_branch_oid(repo: &Path, branch: &str) -> AppResult<Option<String>> {
    let refname = format!("refs/heads/{branch}");
    let out = run_git(repo, &["ls-remote", "--heads", "origin", &refname])
        .await
        .map_err(|err| {
            AppError::http(
                StatusCode::BAD_GATEWAY,
                format!("Could not query remote 'origin' for branch '{branch}': {err}"),
            )
        })?;
    for line in out.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(oid), Some(found_ref)) = (parts.next(), parts.next())
            && found_ref == refname
            && validate_commit_sha(oid).is_ok()
        {
            return Ok(Some(oid.to_owned()));
        }
    }
    Ok(None)
}

async fn is_ancestor(repo: &Path, ancestor: &str, descendant: &str) -> bool {
    run_git(repo, &["merge-base", "--is-ancestor", ancestor, descendant])
        .await
        .is_ok()
}

/// Inspects a captured `commits.bundle` in a throwaway temporary bare repo
/// borrowing `<host_git_dir>/objects` read-only via `alternates` so the host
/// repository is NEVER mutated by inspection or committed-only diff previews.
struct BundleInspection {
    commits: Vec<SandboxGitCommit>,
    committed_files: Vec<String>,
    base_is_ancestor: bool,
}

/// Private temporary directory removed on drop for read-only bundle
/// inspection without requiring `tempfile` in non-test dependencies.
struct TempBareDir(PathBuf);

impl TempBareDir {
    fn new() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "patterm-git-inspect-{}",
            uuid::Uuid::new_v4().simple()
        ));
        patterm_platform::fs::create_private_dir(&path)?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempBareDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn inspect_bundle_readonly(
    host_git_dir: &Path,
    bundle_path: &Path,
    base_commit: &str,
) -> AppResult<BundleInspection> {
    let tmp = TempBareDir::new().map_err(AppError::internal)?;
    run_git(tmp.path(), &["init", "--bare", "-q"])
        .await
        .map_err(|e| AppError::msg(format!("temp bare init failed: {e}")))?;
    let objects_dir = host_git_dir.join("objects");
    let alternates = tmp.path().join("objects/info/alternates");
    if let Some(parent) = alternates.parent() {
        std::fs::create_dir_all(parent).map_err(AppError::internal)?;
    }
    std::fs::write(&alternates, format!("{}\n", objects_dir.to_string_lossy()))
        .map_err(AppError::internal)?;

    let bundle_str = bundle_path.to_string_lossy().into_owned();
    run_git(
        tmp.path(),
        &["fetch", "-q", "--no-tags", &bundle_str, SNAPSHOT_BUNDLE_REF],
    )
    .await
    .map_err(|e| AppError::msg(format!("failed to read captured commits bundle: {e}")))?;

    let head = run_git(tmp.path(), &["rev-parse", "FETCH_HEAD"])
        .await
        .map_err(|e| AppError::msg(format!("bundle FETCH_HEAD missing: {e}")))?
        .trim()
        .to_owned();
    let ancestor = is_ancestor(tmp.path(), base_commit, &head).await;
    if !ancestor {
        return Ok(BundleInspection {
            commits: Vec::new(),
            committed_files: Vec::new(),
            base_is_ancestor: false,
        });
    }

    let range = format!("{base_commit}..{head}");
    let log_out = run_git(
        tmp.path(),
        &[
            "log",
            "--reverse",
            "--format=%H%x1f%h%x1f%s%x1f%an%x1f%aI",
            &range,
        ],
    )
    .await
    .unwrap_or_default();
    let mut commits = Vec::new();
    for line in log_out.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.split('\x1f').collect();
        if parts.len() >= 5 {
            commits.push(SandboxGitCommit {
                sha: parts[0].to_owned(),
                short_sha: parts[1].to_owned(),
                subject: parts[2].to_owned(),
                author_name: parts[3].to_owned(),
                authored_at: parts[4].to_owned(),
            });
        }
    }

    let files_out = run_git(
        tmp.path(),
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--name-status",
            "--no-color",
            "--no-ext-diff",
            &range,
        ],
    )
    .await
    .unwrap_or_default();
    let committed_files: Vec<String> = files_out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();

    Ok(BundleInspection {
        commits,
        committed_files,
        base_is_ancestor: true,
    })
}

/// Extracts changed file paths from a unified diff (`changes.patch`) without
/// mutating anything, keeping dirty changes strictly separate from commits.
fn parse_dirty_files_from_patch(patch_path: Option<&str>) -> Vec<String> {
    let Some(path) = patch_path else {
        return Vec::new();
    };
    let Ok(bytes) = read_bounded_bytes(Path::new(path), MAX_COMMITS_PATCH_BYTES) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes.0);
    let mut files = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git a/")
            && let Some((_, b_part)) = rest.split_once(" b/")
        {
            let clean = b_part.trim().trim_matches('"').to_owned();
            if !clean.is_empty() && !files.contains(&clean) {
                files.push(clean);
            }
        }
    }
    files
}

fn validate_retrieval_artifact_path(
    sandboxes_dir: &Path,
    sandbox_id: &str,
    artifact_path: &str,
) -> AppResult<PathBuf> {
    let expected_root = sandboxes_dir.join(sandbox_id).join("retrievals");
    let canonical_root = expected_root
        .canonicalize()
        .map_err(|_| AppError::http(StatusCode::NOT_FOUND, "Retrieval directory not found"))?;
    let canonical_file = Path::new(artifact_path)
        .canonicalize()
        .map_err(|_| AppError::http(StatusCode::NOT_FOUND, "Retrieval artifact not found"))?;
    if !canonical_file.starts_with(&canonical_root) {
        return Err(AppError::refused("Invalid retrieval artifact path"));
    }
    Ok(canonical_file)
}

async fn host_display_name(app: &App) -> String {
    crate::pairing::hosts::identity(&app.db)
        .await
        .map(|id| id.name)
        .unwrap_or_else(|_| "local".to_owned())
}

fn parse_publish_request(row: &RetrievalRow) -> Option<SandboxPublishRequest> {
    let raw = row.publish_request_json.as_deref()?;
    let mut req: SandboxPublishRequest = serde_json::from_str(raw).ok()?;
    req.dismissed = row.publish_request_dismissed != 0;
    Some(req)
}

fn map_pull_request(row: &SandboxRow) -> Option<SandboxGitPullRequest> {
    let url = row.pr_url.clone()?;
    Some(SandboxGitPullRequest {
        provider: row
            .pr_provider
            .as_deref()
            .and_then(SandboxGitProvider::parse)
            .unwrap_or(SandboxGitProvider::Unsupported),
        url,
        number: row.pr_number.clone(),
        title: row.pr_title.clone().unwrap_or_default(),
        base_branch: row.pr_base_branch.clone().unwrap_or_default(),
        head_branch: row
            .pr_head_branch
            .clone()
            .unwrap_or_else(|| assigned_branch_for(&row.id, row.assigned_branch.as_deref())),
        commit_sha: row.pr_commit_sha.clone().unwrap_or_default(),
        draft: row.pr_draft != 0,
        opened_at: row.pr_opened_at.clone().unwrap_or_default(),
        reference_id: row.pr_reference_id.clone(),
    })
}

/// `GET /api/sandboxes/{sandbox}/git`: builds full live host-validated Git
/// status and action preflights for Rune confirmation dialogs.
pub async fn status(app: &App, sandbox_id: &str) -> AppResult<SandboxGitStatus> {
    let row = store::find_row(&app.db, sandbox_id).await?.ok_or_else(|| {
        AppError::http(
            StatusCode::NOT_FOUND,
            format!("unknown sandbox: {sandbox_id}"),
        )
    })?;
    status_for_row(app, &row).await
}

async fn status_for_row(app: &App, row: &SandboxRow) -> AppResult<SandboxGitStatus> {
    let host_name = host_display_name(app).await;
    let source_kind =
        SandboxSourceKind::parse(&row.source_kind).unwrap_or(SandboxSourceKind::Empty);
    let assigned_branch = assigned_branch_for(&row.id, row.assigned_branch.as_deref());
    let latest = store::latest_retrieval_row(&app.db, &row.id).await?;

    if source_kind != SandboxSourceKind::GitBundle {
        let not_git = SandboxGitActionPreflight {
            allowed: false,
            reason: Some(
                "This sandbox started from an empty folder; Git import, push, and PR actions apply only to Git-backed sandboxes."
                    .to_owned(),
            ),
        };
        return Ok(SandboxGitStatus {
            sandbox_id: row.id.clone(),
            host_name,
            assigned_branch: String::new(),
            repo_valid: false,
            repo_error: not_git.reason.clone(),
            repo_path: row.source_path.clone(),
            origin_url: None,
            origin_push_url: None,
            origin_valid: false,
            origin_error: None,
            target_fingerprint: None,
            pr_provider: SandboxGitProvider::Unsupported,
            pr_repo_slug: None,
            pr_cli: None,
            pr_cli_available: false,
            pr_unavailable_reason: not_git.reason.clone(),
            default_base_branch: None,
            base_branch_candidates: Vec::new(),
            base_commit: None,
            latest_retrieval_id: latest.as_ref().map(|r| r.id.clone()),
            latest_retrieved_at: latest.as_ref().map(|r| r.retrieved_at.clone()),
            retrieved_head: None,
            commits: Vec::new(),
            commit_count: 0,
            committed_files: Vec::new(),
            dirty_files: Vec::new(),
            has_dirty_patch: false,
            dirty_patch_bytes: 0,
            dirty_patch_sha256: None,
            local_branch_head: None,
            imported_commit: None,
            imported_retrieval_id: None,
            imported_at: None,
            local_branch_diverged: false,
            pushed_commit: None,
            pushed_retrieval_id: None,
            pushed_at: None,
            pull_request: None,
            publish_request: None,
            import_preflight: not_git.clone(),
            push_preflight: not_git.clone(),
            open_pr_preflight: not_git,
            host: None,
        });
    }

    let repo_check =
        inspect_host_repo(Path::new(&row.source_path), row.base_commit.as_deref()).await;
    let origin = if repo_check.valid {
        inspect_origin_remote(&repo_check.canonical_path).await
    } else {
        OriginCheck {
            valid: false,
            error: repo_check.error.clone(),
            fetch_url_sanitized: None,
            push_url_sanitized: None,
            pr_provider: SandboxGitProvider::Unsupported,
            pr_repo_slug: None,
            pr_cli: None,
            pr_cli_available: false,
            pr_unavailable_reason: repo_check.error.clone(),
            default_base_branch: None,
            base_branch_candidates: Vec::new(),
        }
    };
    let target_fingerprint = compute_target_fingerprint(&host_name, &repo_check, &origin);

    let local_branch_head = if repo_check.valid {
        local_branch_oid(&repo_check.canonical_path, &assigned_branch).await
    } else {
        None
    };
    let checked_out_wt = if repo_check.valid {
        branch_checked_out_worktree(&repo_check.canonical_path, &assigned_branch)
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let local_branch_diverged = match (&local_branch_head, &row.imported_commit) {
        (Some(local), Some(imported)) => local != imported,
        (Some(_), None) => true,
        (None, _) => false,
    };

    let mut commits: Vec<SandboxGitCommit> = Vec::new();
    let mut committed_files: Vec<String> = Vec::new();
    let mut base_is_ancestor = true;
    let mut dirty_files: Vec<String> = Vec::new();

    if let Some(ref ret) = latest {
        dirty_files = parse_dirty_files_from_patch(ret.patch_path.as_deref());
        base_is_ancestor = ret.base_is_ancestor != 0;
        if !ret.commits_json.is_empty() && ret.commits_json != "[]" {
            commits = serde_json::from_str(&ret.commits_json).unwrap_or_default();
        }
        if repo_check.valid
            && let (Some(git_dir), Some(bundle_path), Some(base_commit)) = (
                repo_check.git_dir.as_deref(),
                ret.bundle_path.as_deref(),
                row.base_commit.as_deref(),
            )
            && ret.bundle_bytes > 0
            && let Ok(safe_bundle) = validate_retrieval_artifact_path(
                &app.sandboxes.sandboxes_dir(),
                &row.id,
                bundle_path,
            )
            && let Ok(inspected) = inspect_bundle_readonly(git_dir, &safe_bundle, base_commit).await
        {
            base_is_ancestor = inspected.base_is_ancestor;
            if commits.is_empty() {
                commits = inspected.commits;
            }
            committed_files = inspected.committed_files;
        }
    }

    let commit_count = u32::try_from(commits.len()).unwrap_or(u32::MAX);
    let retrieved_head = latest.as_ref().and_then(|r| r.remote_head.clone());
    let has_dirty_patch = latest.as_ref().is_some_and(|r| r.patch_bytes > 0);
    let dirty_patch_bytes = latest
        .as_ref()
        .map_or(0, |r| u64::try_from(r.patch_bytes).unwrap_or(0));
    let dirty_patch_sha256 = latest.as_ref().and_then(|r| r.patch_sha256.clone());
    let publish_request = latest.as_ref().and_then(parse_publish_request);
    let pull_request = map_pull_request(row);

    // Compute clear preflight verdicts for each deliberate owner action.
    let import_preflight = if !repo_check.valid {
        blocked(
            repo_check
                .error
                .clone()
                .unwrap_or_else(|| "Host repository is invalid.".to_owned()),
        )
    } else if let Some(wt) = &checked_out_wt {
        blocked(format!(
            "Assigned branch '{assigned_branch}' is currently checked out at {wt}. Switch that worktree to another branch before importing."
        ))
    } else {
        match &latest {
            None => blocked("Retrieve changes from the sandbox first before importing commits."),
            Some(ret)
                if ret.bundle_bytes == 0
                    || ret.bundle_path.is_none()
                    || ret.remote_head.is_none()
                    || ret.remote_head.as_deref() == row.base_commit.as_deref() =>
            {
                blocked(
                    "Latest retrieval has no new commits beyond the base commit (only uncommitted changes or no changes).",
                )
            }
            Some(_) if !base_is_ancestor => blocked(
                "Sandbox commits have rewritten or unrelated history relative to the base commit; refusing import.",
            ),
            Some(ret)
                if row.imported_commit.as_deref() == ret.remote_head.as_deref()
                    && local_branch_head.as_deref() == ret.remote_head.as_deref() =>
            {
                blocked(format!(
                    "Latest retrieved commit is already imported on '{assigned_branch}'."
                ))
            }
            Some(_) if local_branch_diverged => blocked(format!(
                "Local branch '{assigned_branch}' already exists with unrecorded or modified commits; refusing to overwrite."
            )),
            Some(_) => allowed(),
        }
    };

    let push_preflight = if !repo_check.valid {
        blocked(
            repo_check
                .error
                .clone()
                .unwrap_or_else(|| "Host repository is invalid.".to_owned()),
        )
    } else if !origin.valid {
        blocked(
            origin
                .error
                .clone()
                .unwrap_or_else(|| "Remote 'origin' is not valid.".to_owned()),
        )
    } else {
        match &latest {
            None => blocked("Retrieve and import commits before pushing."),
            Some(ret) => {
                if let Some(head) = ret
                    .remote_head
                    .as_deref()
                    .filter(|sha| Some(*sha) != row.base_commit.as_deref())
                {
                    if !base_is_ancestor {
                        blocked(
                            "Sandbox commits have rewritten or unrelated history relative to the base commit; refusing push.",
                        )
                    } else if row.imported_commit.as_deref() != Some(head) {
                        blocked(
                            "Import the latest retrieved commit into the host branch before pushing.",
                        )
                    } else if local_branch_head.as_deref() != Some(head) {
                        blocked(format!(
                            "Local branch '{assigned_branch}' changed on host since import; refusing push."
                        ))
                    } else if row.pushed_commit.as_deref() == Some(head) {
                        blocked(format!(
                            "Reviewed commit is already pushed to origin/{assigned_branch}."
                        ))
                    } else {
                        allowed()
                    }
                } else {
                    blocked("Latest retrieval has no new commits beyond the base commit to push.")
                }
            }
        }
    };

    let open_pr_preflight = if let Some(pr) = &pull_request {
        blocked(format!("Pull request already opened: {}", pr.url))
    } else if !repo_check.valid {
        blocked(
            repo_check
                .error
                .clone()
                .unwrap_or_else(|| "Host repository is invalid.".to_owned()),
        )
    } else if !origin.valid {
        blocked(
            origin
                .error
                .clone()
                .unwrap_or_else(|| "Remote 'origin' is not valid.".to_owned()),
        )
    } else if origin.pr_provider == SandboxGitProvider::Unsupported || !origin.pr_cli_available {
        blocked(
            origin
                .pr_unavailable_reason
                .clone()
                .unwrap_or_else(|| "Pull request CLI is unavailable on this host.".to_owned()),
        )
    } else {
        match &latest {
            None => blocked("Retrieve, import, and push commits before opening a pull request."),
            Some(ret) => {
                if let Some(head) = ret
                    .remote_head
                    .as_deref()
                    .filter(|sha| Some(*sha) != row.base_commit.as_deref())
                {
                    if !base_is_ancestor {
                        blocked(
                            "Sandbox commits have rewritten or unrelated history relative to the base commit; refusing pull request.",
                        )
                    } else if row.pushed_commit.as_deref() != Some(head) {
                        blocked(
                            "Push the latest reviewed commit to origin before opening a pull request.",
                        )
                    } else {
                        allowed()
                    }
                } else {
                    blocked(
                        "Latest retrieval has no new commits beyond the base commit for a pull request.",
                    )
                }
            }
        }
    };

    Ok(SandboxGitStatus {
        sandbox_id: row.id.clone(),
        host_name,
        assigned_branch,
        repo_valid: repo_check.valid,
        repo_error: repo_check.error,
        repo_path: row.source_path.clone(),
        origin_url: origin.fetch_url_sanitized,
        origin_push_url: origin.push_url_sanitized,
        origin_valid: origin.valid,
        origin_error: origin.error,
        target_fingerprint,
        pr_provider: origin.pr_provider,
        pr_repo_slug: origin.pr_repo_slug,
        pr_cli: origin.pr_cli,
        pr_cli_available: origin.pr_cli_available,
        pr_unavailable_reason: origin.pr_unavailable_reason,
        default_base_branch: origin.default_base_branch,
        base_branch_candidates: origin.base_branch_candidates,
        base_commit: row.base_commit.clone(),
        latest_retrieval_id: latest.as_ref().map(|r| r.id.clone()),
        latest_retrieved_at: latest.as_ref().map(|r| r.retrieved_at.clone()),
        retrieved_head,
        commits,
        commit_count,
        committed_files,
        dirty_files,
        has_dirty_patch,
        dirty_patch_bytes,
        dirty_patch_sha256,
        local_branch_head,
        imported_commit: row.imported_commit.clone(),
        imported_retrieval_id: row.imported_retrieval_id.clone(),
        imported_at: row.imported_at.clone(),
        local_branch_diverged,
        pushed_commit: row.pushed_commit.clone(),
        pushed_retrieval_id: row.pushed_retrieval_id.clone(),
        pushed_at: row.pushed_at.clone(),
        pull_request,
        publish_request,
        import_preflight,
        push_preflight,
        open_pr_preflight,
        host: None,
    })
}

/// `GET /api/sandboxes/{sandbox}/retrievals/{retrieval}/commits-patch`:
/// committed-only unified diff (`base_commit..remote_head`) read strictly from
/// the captured bundle in a throwaway read-only bare repo.
pub async fn read_commits_patch(
    app: &App,
    sandbox_id: &str,
    retrieval_id: &str,
) -> AppResult<SandboxPatch> {
    let row = store::find_row(&app.db, sandbox_id).await?.ok_or_else(|| {
        AppError::http(
            StatusCode::NOT_FOUND,
            format!("unknown sandbox: {sandbox_id}"),
        )
    })?;
    let retrieval = store::find_retrieval(&app.db, sandbox_id, retrieval_id)
        .await?
        .ok_or_else(|| {
            AppError::http(
                StatusCode::NOT_FOUND,
                format!("unknown retrieval: {retrieval_id}"),
            )
        })?;
    let base_commit = row
        .base_commit
        .as_deref()
        .ok_or_else(|| AppError::http(StatusCode::NOT_FOUND, "Sandbox has no base commit"))?;
    let bundle_path = retrieval.bundle_path.as_deref().ok_or_else(|| {
        AppError::http(
            StatusCode::NOT_FOUND,
            "This retrieval has no captured commits bundle",
        )
    })?;
    let safe_bundle =
        validate_retrieval_artifact_path(&app.sandboxes.sandboxes_dir(), sandbox_id, bundle_path)?;
    let repo_check = inspect_host_repo(Path::new(&row.source_path), Some(base_commit)).await;
    if !repo_check.valid {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            repo_check
                .error
                .unwrap_or_else(|| "Host repository is unavailable".to_owned()),
        ));
    }
    let git_dir = repo_check
        .git_dir
        .ok_or_else(|| AppError::msg("Host Git metadata directory unavailable"))?;

    let tmp = TempBareDir::new().map_err(AppError::internal)?;
    run_git(tmp.path(), &["init", "--bare", "-q"])
        .await
        .map_err(|e| AppError::msg(format!("temp bare init failed: {e}")))?;
    let alternates = tmp.path().join("objects/info/alternates");
    if let Some(parent) = alternates.parent() {
        std::fs::create_dir_all(parent).map_err(AppError::internal)?;
    }
    std::fs::write(
        &alternates,
        format!("{}\n", git_dir.join("objects").to_string_lossy()),
    )
    .map_err(AppError::internal)?;

    let bundle_str = safe_bundle.to_string_lossy().into_owned();
    run_git(
        tmp.path(),
        &["fetch", "-q", "--no-tags", &bundle_str, SNAPSHOT_BUNDLE_REF],
    )
    .await
    .map_err(|e| AppError::msg(format!("could not read commits bundle: {e}")))?;
    let head = run_git(tmp.path(), &["rev-parse", "FETCH_HEAD"])
        .await
        .map_err(|e| AppError::msg(format!("bundle FETCH_HEAD missing: {e}")))?
        .trim()
        .to_owned();
    if !is_ancestor(tmp.path(), base_commit, &head).await {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Captured commits have unrelated history relative to base commit",
        ));
    }
    let range = format!("{base_commit}..{head}");
    let (bytes, truncated) = run_git_bytes_bounded(
        tmp.path(),
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--binary",
            "--no-color",
            "--no-ext-diff",
            &range,
        ],
        MAX_COMMITS_PATCH_BYTES,
    )
    .await
    .map_err(|e| AppError::msg(format!("could not render committed diff: {e}")))?;
    Ok(SandboxPatch {
        retrieval_id: retrieval_id.to_owned(),
        patch: String::from_utf8_lossy(&bytes).into_owned(),
        truncated,
    })
}

/// `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/import`:
/// Imports captured bundle commits into `refs/heads/patterm/sb-<id>` without
/// touching the host repository's working tree, HEAD, or index. Dirty changes
/// remain untouched in their separate patch file.
pub async fn import_commits(
    app: &App,
    sandbox_id: &str,
    retrieval_id: &str,
    input: ImportSandboxCommits,
) -> AppResult<SandboxGitImportResult> {
    if !input.confirm {
        return Err(AppError::refused(
            "Importing sandbox commits requires explicit owner confirmation (confirm: true)",
        ));
    }
    let expected_commit = validate_commit_sha(&input.expected_commit)?.to_owned();

    let lock = app.sandboxes.git_lock(sandbox_id);
    let _guard = lock.lock().await;

    let row = store::find_row(&app.db, sandbox_id).await?.ok_or_else(|| {
        AppError::http(
            StatusCode::NOT_FOUND,
            format!("unknown sandbox: {sandbox_id}"),
        )
    })?;
    if SandboxSourceKind::parse(&row.source_kind) != Some(SandboxSourceKind::GitBundle) {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Only Git-backed sandboxes support importing commits into a local branch",
        ));
    }
    let assigned_branch = assigned_branch_for(&row.id, row.assigned_branch.as_deref());
    validate_assigned_branch(&assigned_branch)?;

    let latest = store::latest_retrieval_row(&app.db, sandbox_id)
        .await?
        .ok_or_else(|| {
            AppError::http(
                StatusCode::CONFLICT,
                "No retrieval exists for this sandbox yet",
            )
        })?;
    if latest.id != retrieval_id {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "Retrieval '{retrieval_id}' is stale (latest is '{}'). Review the latest retrieval before importing.",
                latest.id
            ),
        ));
    }
    if latest.remote_head.as_deref() != Some(expected_commit.as_str()) {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Expected commit does not match the retrieved bundle HEAD.",
        ));
    }
    let base_commit = row.base_commit.as_deref().ok_or_else(|| {
        AppError::http(StatusCode::CONFLICT, "Sandbox has no recorded base commit")
    })?;
    if expected_commit == base_commit {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Retrieval contains no new commits beyond the base commit.",
        ));
    }
    let bundle_path = latest
        .bundle_path
        .as_deref()
        .filter(|_| latest.bundle_bytes > 0)
        .ok_or_else(|| {
            AppError::http(
                StatusCode::CONFLICT,
                "Retrieval has no captured Git commits bundle to import.",
            )
        })?;
    let safe_bundle =
        validate_retrieval_artifact_path(&app.sandboxes.sandboxes_dir(), sandbox_id, bundle_path)?;

    let repo_check = inspect_host_repo(Path::new(&row.source_path), Some(base_commit)).await;
    if !repo_check.valid {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            repo_check
                .error
                .unwrap_or_else(|| "Host repository validation failed".to_owned()),
        ));
    }
    let repo = &repo_check.canonical_path;

    // Never touch a branch currently checked out in ANY worktree.
    if let Some(wt) = branch_checked_out_worktree(repo, &assigned_branch).await? {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "Assigned branch '{assigned_branch}' is currently checked out at {wt}; switch that worktree off the branch before importing."
            ),
        ));
    }

    let existing_local = local_branch_oid(repo, &assigned_branch).await;
    if let Some(ref existing) = existing_local {
        if row.imported_commit.as_deref() != Some(existing.as_str()) {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                format!(
                    "Local branch '{assigned_branch}' already exists at {existing} and was not produced by this sandbox's last import (collision or local host changes); refusing to overwrite."
                ),
            ));
        }
        if existing == &expected_commit {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                format!("Commit {expected_commit} is already imported on '{assigned_branch}'."),
            ));
        }
    }

    // Fetch bundle strictly into a temporary staging ref (never touches HEAD,
    // working tree, index, or any user branch) and always clean up temp ref.
    let tmp_ref = format!(
        "refs/patterm/tmp-import-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..16]
    );
    let refspec = format!("{SNAPSHOT_BUNDLE_REF}:{tmp_ref}");
    let bundle_str = safe_bundle.to_string_lossy().into_owned();
    run_git(repo, &["fetch", "-q", "--no-tags", &bundle_str, &refspec])
        .await
        .map_err(|err| {
            AppError::http(
                StatusCode::CONFLICT,
                format!("Failed to fetch commits from captured bundle: {err}"),
            )
        })?;

    let import_outcome: AppResult<u32> = async {
        let fetched_sha = run_git(repo, &["rev-parse", "-q", "--verify", &format!("{tmp_ref}^{{commit}}")])
            .await
            .map_err(|err| AppError::http(StatusCode::CONFLICT, format!("Bundle head invalid: {err}")))?
            .trim()
            .to_owned();
        if fetched_sha != expected_commit {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                format!(
                    "Bundle head ({fetched_sha}) does not match reviewed commit ({expected_commit})."
                ),
            ));
        }
        if !is_ancestor(repo, base_commit, &fetched_sha).await {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                "Captured commits have unrelated history relative to the sandbox base commit; refusing import.",
            ));
        }
        if let Some(ref existing) = existing_local
            && !is_ancestor(repo, existing, &fetched_sha).await
        {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                format!(
                    "Previously imported commit {existing} on '{assigned_branch}' is not an ancestor of {fetched_sha}; non-fast-forward import refused."
                ),
            ));
        }

        let target_ref = format!("refs/heads/{assigned_branch}");
        let null_oid = "0".repeat(fetched_sha.len());
        let expected_old = existing_local.as_deref().unwrap_or(&null_oid);
        // Atomic compare-and-swap ref update without touching checkout or index.
        run_git(
            repo,
            &["update-ref", &target_ref, &fetched_sha, expected_old],
        )
        .await
        .map_err(|err| {
            AppError::http(
                StatusCode::CONFLICT,
                format!("Could not update host branch '{assigned_branch}' atomically: {err}"),
            )
        })?;

        let count_out = run_git(
            repo,
            &["rev-list", "--count", &format!("{base_commit}..{fetched_sha}")],
        )
        .await
        .unwrap_or_else(|_| "0".to_owned());
        let commit_count = count_out.trim().parse::<u32>().unwrap_or(0);
        Ok(commit_count)
    }
    .await;

    // Always remove temporary staging ref.
    let _ = run_git(repo, &["update-ref", "-d", &tmp_ref]).await;

    let commit_count = import_outcome?;
    store::record_git_import(
        &app.db,
        sandbox_id,
        &assigned_branch,
        &expected_commit,
        retrieval_id,
    )
    .await?;

    events::data_changed(app, &[ChangeTopic::Sandboxes, ChangeTopic::Workbench]).await;
    let updated = status(app, sandbox_id).await?;
    Ok(SandboxGitImportResult {
        status: updated,
        branch: assigned_branch,
        imported_commit: expected_commit,
        commit_count,
        dirty_patch_preserved: latest.patch_bytes > 0,
    })
}

/// `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/push`:
/// Strictly non-force push of the exact imported & reviewed commit to project
/// `origin` on the immutable assigned branch (`patterm/sb-<id>`).
pub async fn push_branch(
    app: &App,
    sandbox_id: &str,
    retrieval_id: &str,
    input: PushSandboxBranch,
) -> AppResult<SandboxGitPushResult> {
    if !input.confirm {
        return Err(AppError::refused(
            "Pushing sandbox branch requires explicit owner confirmation (confirm: true)",
        ));
    }
    let expected_commit = validate_commit_sha(&input.expected_commit)?.to_owned();

    let lock = app.sandboxes.git_lock(sandbox_id);
    let _guard = lock.lock().await;

    let row = store::find_row(&app.db, sandbox_id).await?.ok_or_else(|| {
        AppError::http(
            StatusCode::NOT_FOUND,
            format!("unknown sandbox: {sandbox_id}"),
        )
    })?;
    if SandboxSourceKind::parse(&row.source_kind) != Some(SandboxSourceKind::GitBundle) {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Only Git-backed sandboxes can push to origin",
        ));
    }
    let assigned_branch = assigned_branch_for(&row.id, row.assigned_branch.as_deref());
    validate_assigned_branch(&assigned_branch)?;
    if input.branch.trim() != assigned_branch {
        return Err(AppError::refused(format!(
            "Push branch '{}' does not match assigned sandbox branch '{}'. Arbitrary branches are not permitted.",
            input.branch.trim(),
            assigned_branch
        )));
    }

    let latest = store::latest_retrieval_row(&app.db, sandbox_id)
        .await?
        .ok_or_else(|| {
            AppError::http(StatusCode::CONFLICT, "No retrieval exists for this sandbox")
        })?;
    if latest.id != retrieval_id {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "Retrieval '{retrieval_id}' is stale (latest is '{}'). Review the latest retrieval before pushing.",
                latest.id
            ),
        ));
    }
    if latest.remote_head.as_deref() != Some(expected_commit.as_str()) {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Expected commit does not match the latest retrieved HEAD.",
        ));
    }
    let base_commit = row.base_commit.as_deref().ok_or_else(|| {
        AppError::http(StatusCode::CONFLICT, "Sandbox has no recorded base commit")
    })?;
    if expected_commit == base_commit {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Latest retrieval contains no new commits beyond the base commit to push.",
        ));
    }
    if latest.base_is_ancestor == 0 {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Sandbox commits have rewritten or unrelated history relative to the base commit; refusing push.",
        ));
    }
    if row.imported_commit.as_deref() != Some(expected_commit.as_str()) {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Import the exact reviewed commit from the latest retrieval before pushing.",
        ));
    }
    let host_name = host_display_name(app).await;
    let repo_check = inspect_host_repo(Path::new(&row.source_path), Some(base_commit)).await;
    if !repo_check.valid {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            repo_check
                .error
                .unwrap_or_else(|| "Host repository validation failed".to_owned()),
        ));
    }
    let repo = &repo_check.canonical_path;
    let origin = inspect_origin_remote(repo).await;
    if !origin.valid {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            origin
                .error
                .unwrap_or_else(|| "Host 'origin' remote is invalid".to_owned()),
        ));
    }

    let actual_fp =
        compute_target_fingerprint(&host_name, &repo_check, &origin).ok_or_else(|| {
            AppError::http(
                StatusCode::CONFLICT,
                "Could not compute destination fingerprint for host origin remote.",
            )
        })?;
    if !fingerprints_match(&input.expected_target_fingerprint, &actual_fp) {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Host repository or origin remote destination changed since review. Refresh Git status and confirm the updated destination before pushing.",
        ));
    }

    let local_oid = local_branch_oid(repo, &assigned_branch)
        .await
        .ok_or_else(|| {
            AppError::http(
                StatusCode::CONFLICT,
                format!("Assigned local branch '{assigned_branch}' no longer exists on host."),
            )
        })?;
    if local_oid != expected_commit {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "Local branch '{assigned_branch}' has changed on host ({local_oid} != {expected_commit}); refusing push."
            ),
        ));
    }
    if !is_ancestor(repo, base_commit, &expected_commit).await {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Reviewed commit does not descend from sandbox base commit; refusing unrelated history push.",
        ));
    }

    if let Some(remote_oid) = remote_branch_oid(repo, &assigned_branch).await? {
        if remote_oid == expected_commit
            && row.pushed_commit.as_deref() == Some(expected_commit.as_str())
        {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                format!(
                    "Commit {expected_commit} has already been pushed to origin/{assigned_branch}."
                ),
            ));
        }
        if row.pushed_commit.as_deref() != Some(remote_oid.as_str()) {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                format!(
                    "Remote branch origin/{assigned_branch} already exists at {remote_oid} (not pushed by this sandbox); refusing collision."
                ),
            ));
        }
        if !is_ancestor(repo, &remote_oid, &expected_commit).await {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                format!(
                    "Remote branch origin/{assigned_branch} at {remote_oid} is not an ancestor of {expected_commit}; non-force push refused."
                ),
            ));
        }
    }

    // Strictly non-force, no implicit tags, no submodule pushes, explicit refspec.
    // Project pre-push hooks MUST run normally (never pass --no-verify) so host
    // safety checks are respected and any hook rejection is surfaced to the owner.
    let refspec = format!("{expected_commit}:refs/heads/{assigned_branch}");
    run_git(
        repo,
        &[
            "-c",
            "push.followTags=false",
            "-c",
            "push.recurseSubmodules=no",
            "push",
            "--no-follow-tags",
            "--recurse-submodules=no",
            "--",
            "origin",
            &refspec,
        ],
    )
    .await
    .map_err(|err| {
        AppError::http(
            StatusCode::BAD_GATEWAY,
            format!("Git push to origin/{assigned_branch} failed: {err}"),
        )
    })?;

    store::record_git_push(&app.db, sandbox_id, &expected_commit, retrieval_id).await?;
    events::data_changed(app, &[ChangeTopic::Sandboxes, ChangeTopic::Workbench]).await;

    let updated = status(app, sandbox_id).await?;
    Ok(SandboxGitPushResult {
        status: updated,
        remote: "origin".to_owned(),
        branch: assigned_branch,
        pushed_commit: expected_commit,
    })
}

/// `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/pr`:
/// Explicitly opens a pull request via native host `gh` or `tea` after push,
/// targeting the exact validated host provider/repo and verifying the remote
/// head still matches `expected_commit`.
pub async fn open_pull_request(
    app: &App,
    sandbox_id: &str,
    retrieval_id: &str,
    input: OpenSandboxPullRequest,
) -> AppResult<SandboxGitPrResult> {
    if !input.confirm {
        return Err(AppError::refused(
            "Opening a pull request requires explicit owner confirmation (confirm: true)",
        ));
    }
    let expected_commit = validate_commit_sha(&input.expected_commit)?.to_owned();
    let base_branch = validate_base_branch_name(&input.base_branch)?;
    let title = input.title.trim().to_owned();
    if title.is_empty()
        || title.chars().count() > MAX_PR_TITLE_CHARS
        || title.chars().any(|ch| ch.is_control())
    {
        return Err(AppError::refused(format!(
            "PR title must be single-line text of 1 to {MAX_PR_TITLE_CHARS} characters"
        )));
    }
    if input.body.len() > MAX_PR_BODY_BYTES || input.body.contains('\0') {
        return Err(AppError::refused(format!(
            "PR body must be at most {MAX_PR_BODY_BYTES} bytes and contain no NUL characters"
        )));
    }

    let lock = app.sandboxes.git_lock(sandbox_id);
    let _guard = lock.lock().await;

    let row = store::find_row(&app.db, sandbox_id).await?.ok_or_else(|| {
        AppError::http(
            StatusCode::NOT_FOUND,
            format!("unknown sandbox: {sandbox_id}"),
        )
    })?;
    if SandboxSourceKind::parse(&row.source_kind) != Some(SandboxSourceKind::GitBundle) {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Only Git-backed sandboxes can open pull requests",
        ));
    }
    if let Some(existing_url) = &row.pr_url {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!("A pull request is already open for this sandbox: {existing_url}"),
        ));
    }
    let assigned_branch = assigned_branch_for(&row.id, row.assigned_branch.as_deref());
    validate_assigned_branch(&assigned_branch)?;
    if input.head_branch.trim() != assigned_branch {
        return Err(AppError::refused(format!(
            "Head branch '{}' does not match assigned sandbox branch '{}'.",
            input.head_branch.trim(),
            assigned_branch
        )));
    }
    if base_branch == assigned_branch {
        return Err(AppError::refused(
            "Base branch cannot be the same as the sandbox head branch.",
        ));
    }

    let latest = store::latest_retrieval_row(&app.db, sandbox_id)
        .await?
        .ok_or_else(|| {
            AppError::http(StatusCode::CONFLICT, "No retrieval exists for this sandbox")
        })?;
    if latest.id != retrieval_id {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "Retrieval '{retrieval_id}' is stale (latest is '{}'). Review the latest retrieval before opening a PR.",
                latest.id
            ),
        ));
    }
    if latest.remote_head.as_deref() != Some(expected_commit.as_str()) {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Expected commit does not match the latest retrieved HEAD.",
        ));
    }
    let base_commit = row.base_commit.as_deref().ok_or_else(|| {
        AppError::http(StatusCode::CONFLICT, "Sandbox has no recorded base commit")
    })?;
    if expected_commit == base_commit {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Latest retrieval contains no new commits beyond the base commit for a pull request.",
        ));
    }
    if latest.base_is_ancestor == 0 {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Sandbox commits have rewritten or unrelated history relative to the base commit; refusing pull request.",
        ));
    }
    if row.pushed_commit.as_deref() != Some(expected_commit.as_str()) {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Push the exact reviewed commit to origin before opening a pull request.",
        ));
    }
    let host_name = host_display_name(app).await;
    let repo_check = inspect_host_repo(Path::new(&row.source_path), Some(base_commit)).await;
    if !repo_check.valid {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            repo_check
                .error
                .unwrap_or_else(|| "Host repository validation failed".to_owned()),
        ));
    }
    let repo = &repo_check.canonical_path;
    let origin = inspect_origin_remote(repo).await;
    if !origin.valid {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            origin
                .error
                .unwrap_or_else(|| "Host 'origin' remote is invalid".to_owned()),
        ));
    }

    let actual_fp =
        compute_target_fingerprint(&host_name, &repo_check, &origin).ok_or_else(|| {
            AppError::http(
                StatusCode::CONFLICT,
                "Could not compute destination fingerprint for host origin remote.",
            )
        })?;
    if !fingerprints_match(&input.expected_target_fingerprint, &actual_fp) {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            "Host repository or origin PR destination changed since review. Refresh Git status and confirm the updated target before opening a PR.",
        ));
    }

    let cli_bin = resolve_cli_binary(origin.pr_provider).ok_or_else(|| {
        AppError::http(
            StatusCode::CONFLICT,
            origin
                .pr_unavailable_reason
                .clone()
                .unwrap_or_else(|| "Pull request CLI is unavailable on this host.".to_owned()),
        )
    })?;

    // Verify remote head STILL matches exact expected_commit AND base_branch exists on origin!
    let remote_head = remote_branch_oid(repo, &assigned_branch).await?;
    if remote_head.as_deref() != Some(expected_commit.as_str()) {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "Remote branch origin/{assigned_branch} no longer points to reviewed commit {expected_commit} (found {:?}); refusing PR creation.",
                remote_head
            ),
        ));
    }
    if remote_branch_oid(repo, &base_branch).await?.is_none() {
        return Err(AppError::refused(format!(
            "Target base branch '{base_branch}' was not found on remote 'origin'."
        )));
    }

    // Invoke native `gh` or `tea` targeting the exact host/repo (never ambient default).
    let stdout = match origin.pr_provider {
        SandboxGitProvider::Github => {
            let repo_slug = origin.pr_repo_slug.as_deref().ok_or_else(|| {
                AppError::http(
                    StatusCode::CONFLICT,
                    "Could not determine GitHub HOST/OWNER/REPO from origin URL.",
                )
            })?;
            let mut args = vec![
                "pr".to_owned(),
                "create".to_owned(),
                "--repo".to_owned(),
                repo_slug.to_owned(),
                "--base".to_owned(),
                base_branch.clone(),
                "--head".to_owned(),
                assigned_branch.clone(),
                format!("--title={title}"),
                "--body-file".to_owned(),
                "-".to_owned(),
            ];
            if input.draft {
                args.push("--draft".to_owned());
            }
            run_provider_cli(&cli_bin, repo, &args, Some(input.body.as_bytes())).await?
        }
        SandboxGitProvider::Gitea => {
            let mut args = vec![
                "pulls".to_owned(),
                "create".to_owned(),
                "--remote".to_owned(),
                "origin".to_owned(),
                format!("--base={base_branch}"),
                format!("--head={assigned_branch}"),
                format!("--title={title}"),
                format!("--description={}", input.body),
            ];
            if input.draft {
                args.push("--draft".to_owned());
            }
            run_provider_cli(&cli_bin, repo, &args, None).await?
        }
        SandboxGitProvider::Unsupported => {
            return Err(AppError::http(
                StatusCode::CONFLICT,
                "Origin remote is not a supported GitHub or Gitea provider.",
            ));
        }
    };

    let pr_url = extract_pr_url(&stdout).ok_or_else(|| {
        AppError::http(
            StatusCode::BAD_GATEWAY,
            "Provider CLI succeeded but did not print a pull request URL.",
        )
    })?;
    let pr_number = extract_pr_number(&pr_url);
    let opened_at = now_iso();

    // Attach verified PR link as a Patterm external reference on the session
    // (best-effort; Patterm stores the link and never syncs/modifies external PRs).
    let reference_id = attach_pr_reference(
        app,
        &row.project_id,
        &row.session_id,
        origin.pr_provider,
        &pr_url,
        pr_number.as_deref(),
        &title,
    )
    .await
    .ok()
    .flatten();

    let pr = SandboxGitPullRequest {
        provider: origin.pr_provider,
        url: pr_url,
        number: pr_number,
        title,
        base_branch,
        head_branch: assigned_branch,
        commit_sha: expected_commit,
        draft: input.draft,
        opened_at,
        reference_id,
    };
    store::record_git_pr(&app.db, sandbox_id, &pr).await?;

    events::data_changed(
        app,
        &[
            ChangeTopic::Sandboxes,
            ChangeTopic::Workbench,
            ChangeTopic::Context,
        ],
    )
    .await;
    let updated = status(app, sandbox_id).await?;
    Ok(SandboxGitPrResult {
        status: updated,
        pull_request: pr,
    })
}

/// `POST /api/sandboxes/{sandbox}/retrievals/{retrieval}/publish-request/dismiss`:
/// Marks the agent's review-only publish request dismissed.
pub async fn dismiss_publish_request(
    app: &App,
    sandbox_id: &str,
    retrieval_id: &str,
) -> AppResult<SandboxGitStatus> {
    let updated = store::dismiss_publish_request(&app.db, sandbox_id, retrieval_id).await?;
    if !updated {
        return Err(AppError::http(
            StatusCode::NOT_FOUND,
            format!("unknown retrieval '{retrieval_id}' for sandbox '{sandbox_id}'"),
        ));
    }
    events::data_changed(app, &[ChangeTopic::Sandboxes, ChangeTopic::Workbench]).await;
    status(app, sandbox_id).await
}

async fn attach_pr_reference(
    app: &App,
    project_id: &str,
    session_id: &str,
    provider: SandboxGitProvider,
    url: &str,
    number: Option<&str>,
    title: &str,
) -> AppResult<Option<String>> {
    use crate::context::ContextActor;
    use crate::context::references::{self, NewReference, TargetType};

    let actor = ContextActor::user(&app.db, project_id).await?;
    let identifier = number.map(|n| format!("#{n}"));
    let mut tx = app.db.begin().await?;
    let reference = references::attach(
        &mut tx,
        &actor,
        TargetType::Session,
        session_id,
        NewReference {
            url: url.to_owned(),
            provider: provider.as_str().to_owned(),
            resource_type: "pull_request".to_owned(),
            external_id: number.map(str::to_owned),
            identifier,
            title: Some(title.to_owned()),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Some(reference.id))
}

fn extract_pr_url(stdout: &str) -> Option<String> {
    for token in stdout.split_whitespace().rev() {
        let trimmed = token.trim_matches(|c: char| matches!(c, '<' | '>' | '"' | '\'' | ',' | ';'));
        if (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
            && url::Url::parse(trimmed).is_ok()
        {
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn extract_pr_number(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let segments: Vec<&str> = parsed.path_segments()?.collect();
    for pair in segments.windows(2) {
        if matches!(pair[0], "pull" | "pulls")
            && !pair[1].is_empty()
            && pair[1].bytes().all(|b| b.is_ascii_digit())
        {
            return Some(pair[1].to_owned());
        }
    }
    None
}

const STRIPPED_AMBIENT_GIT_ENVS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "SPRITES_TOKEN",
    "FLY_API_TOKEN",
];

const STRIPPED_AMBIENT_PROVIDER_ENVS: &[&str] = &[
    "GH_REPO",
    "GH_HOST",
    "GH_PROMPT_DISABLED",
    "GITEA_REPO",
    "TEA_REPO",
];

async fn run_provider_cli(
    bin: &Path,
    cwd: &Path,
    args: &[String],
    stdin_bytes: Option<&[u8]>,
) -> AppResult<String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1");
    for var in STRIPPED_AMBIENT_GIT_ENVS {
        cmd.env_remove(var);
    }
    for var in STRIPPED_AMBIENT_PROVIDER_ENVS {
        if *var != "GH_PROMPT_DISABLED" {
            cmd.env_remove(var);
        }
    }
    cmd.stdin(if stdin_bytes.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|err| {
        AppError::http(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("Could not spawn '{}': {err}", bin.display()),
        )
    })?;
    if let Some(bytes) = stdin_bytes
        && let Some(mut stdin) = child.stdin.take()
    {
        stdin.write_all(bytes).await.map_err(AppError::internal)?;
        drop(stdin);
    }
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let finished = async {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut out_take = (&mut stdout).take(MAX_CMD_OUTPUT as u64);
        let mut err_take = (&mut stderr).take(64 * 1024);
        let (r1, r2) = tokio::join!(
            out_take.read_to_end(&mut out),
            err_take.read_to_end(&mut err)
        );
        r1?;
        r2?;
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((status, out, err))
    };
    let (status, out, err) = tokio::time::timeout(CLI_TIMEOUT, finished)
        .await
        .map_err(|_| AppError::http(StatusCode::GATEWAY_TIMEOUT, "Provider CLI timed out"))?
        .map_err(AppError::internal)?;
    if !status.success() {
        let err_text = String::from_utf8_lossy(&err).trim().to_owned();
        let out_text = String::from_utf8_lossy(&out).trim().to_owned();
        let msg = if !err_text.is_empty() {
            err_text
        } else if !out_text.is_empty() {
            out_text
        } else {
            format!("Provider CLI exited with {status}")
        };
        return Err(AppError::http(StatusCode::BAD_GATEWAY, msg));
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

async fn run_git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let (bytes, truncated) = run_git_bytes_bounded(cwd, args, MAX_CMD_OUTPUT).await?;
    if truncated {
        return Err("git output exceeded size bound".to_owned());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

async fn run_git_bytes_bounded(
    cwd: &Path,
    args: &[&str],
    max_bytes: usize,
) -> Result<(Vec<u8>, bool), String> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0");
    for var in STRIPPED_AMBIENT_GIT_ENVS {
        cmd.env_remove(var);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("git could not run: {err}"))?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let finished = async {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut out_take = (&mut stdout).take((max_bytes + 1) as u64);
        let mut err_take = (&mut stderr).take(64 * 1024);
        let (r1, r2) = tokio::join!(
            out_take.read_to_end(&mut out),
            err_take.read_to_end(&mut err)
        );
        r1?;
        r2?;
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((status, out, err))
    };
    let (status, mut out, err) = tokio::time::timeout(GIT_TIMEOUT, finished)
        .await
        .map_err(|_| "git command timed out".to_owned())?
        .map_err(|err| format!("git I/O error: {err}"))?;
    if !status.success() {
        let err_text = String::from_utf8_lossy(&err).trim().to_owned();
        let out_text = String::from_utf8_lossy(&out).trim().to_owned();
        let message = if !err_text.is_empty() {
            err_text
        } else if !out_text.is_empty() {
            out_text
        } else {
            format!("git {} failed ({status})", args.first().unwrap_or(&""))
        };
        return Err(message);
    }
    let truncated = out.len() > max_bytes;
    if truncated {
        out.truncate(max_bytes);
    }
    Ok((out, truncated))
}

fn read_bounded_bytes(path: &Path, max_bytes: usize) -> std::io::Result<(Vec<u8>, bool)> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.by_ref()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)?;
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    Ok((buf, truncated))
}

fn allowed() -> SandboxGitActionPreflight {
    SandboxGitActionPreflight {
        allowed: true,
        reason: None,
    }
}

fn blocked(reason: impl Into<String>) -> SandboxGitActionPreflight {
    SandboxGitActionPreflight {
        allowed: false,
        reason: Some(reason.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_credentials_validates_refs_and_formats_sandbox_context() {
        let cleaned = sanitize_remote_url("https://alice:top_secret_pw@github.com/acme/demo.git");
        assert!(!cleaned.contains("top_secret_pw"));
        assert_eq!(cleaned, "https://github.com/acme/demo.git");

        let scp_cleaned = sanitize_remote_url("user:pw_secret@git.example.test:acme/demo.git");
        assert!(!scp_cleaned.contains("pw_secret"));
        assert_eq!(scp_cleaned, "user@git.example.test:acme/demo.git");

        let branch = assigned_branch_for("sandbox_abcdef1234567890", None);
        assert_eq!(branch, "patterm/sb-abcdef1234567890");
        assert!(validate_assigned_branch(&branch).is_ok());
        assert!(validate_assigned_branch("main").is_err());
        assert!(validate_assigned_branch("patterm/../escape").is_err());

        assert!(validate_base_branch_name("main").is_ok());
        assert!(validate_base_branch_name("release/v1").is_ok());
        assert!(validate_base_branch_name("-bad").is_err());
        assert!(validate_base_branch_name("a..b").is_err());

        assert_eq!(
            detect_provider("https://github.com/acme/demo.git"),
            (
                SandboxGitProvider::Github,
                Some("github.com/acme/demo".to_owned())
            )
        );
        assert_eq!(
            detect_provider("ssh://git@git.example.test/acme/demo.git"),
            (
                SandboxGitProvider::Gitea,
                Some("git.example.test/acme/demo".to_owned())
            )
        );
        assert_eq!(
            extract_pr_url("Created PR: https://github.com/acme/demo/pull/42\n").as_deref(),
            Some("https://github.com/acme/demo/pull/42")
        );
        assert_eq!(
            extract_pr_number("https://git.example.test/acme/demo/pulls/7").as_deref(),
            Some("7")
        );
        assert!(fingerprints_match(&"a".repeat(64), &"a".repeat(64)));
        assert!(!fingerprints_match(&"a".repeat(64), &"b".repeat(64)));

        let git_ctx = crate::agents::context::sandbox(
            "project_1",
            "/home/sprite/patterm-workspace",
            Some("patterm/sb-1234"),
        );
        assert!(git_ctx.contains("patterm/sb-1234"));
        assert!(git_ctx.contains("patterm-publish push"));
        assert!(git_ctx.contains("patterm-publish pr"));
        assert!(git_ctx.contains("NEVER claim"));

        let empty_ctx =
            crate::agents::context::sandbox("project_1", "/home/sprite/patterm-workspace", None);
        assert!(!empty_ctx.contains("patterm-publish"));
    }
}
