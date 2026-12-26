//! Clean remote workspace preparation (empty folder, public git clone, or
//! committed-only git bundle with named `patterm/<friendly_id>` branch, host
//! effective Git author identity, zero remotes/credentials, and declarative
//! outside-checkout publish-request helper) and atomic change retrieval back
//! to the host.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::driver::{MAX_EXEC_OUTPUT_BYTES, STRIPPED_SANDBOX_ENV_VARS, SandboxDriver};

/// Ref written inside `commits.bundle` by [`retrieve_git_changes`].
pub const SNAPSHOT_BUNDLE_REF: &str = "refs/patterm/sb-snap";

/// Default upper bound for zero-git empty workspace `tar.gz` exports (16 MiB).
pub const DEFAULT_EMPTY_EXPORT_MAX_BYTES: usize = 16 * 1024 * 1024;

/// Maximum allowed size of a committed-only clean Git bundle transferred into a
/// Sprite (64 MiB), preventing unbounded disk/network/memory usage on small hosts.
pub const DEFAULT_MAX_CLEAN_BUNDLE_BYTES: usize = 64 * 1024 * 1024;

/// Maximum allowed size of a declarative publish-request JSON file read from a
/// Sprite at retrieval time (64 KiB).
pub const MAX_PUBLISH_REQUEST_BYTES: usize = 64 * 1024;

/// Safe fallback Git `user.name` applied locally inside a Sprite when the host
/// repository has no effective `user.name` configured.
pub const DEFAULT_SANDBOX_GIT_AUTHOR_NAME: &str = "Patterm Sandbox";

/// Safe fallback Git `user.email` applied locally inside a Sprite when the host
/// repository has no effective `user.email` configured.
pub const DEFAULT_SANDBOX_GIT_AUTHOR_EMAIL: &str = "sandbox@patterm.local";

/// Name of the declarative publish-request CLI helper installed inside Git Sprites.
pub const PUBLISH_HELPER_NAME: &str = "patterm-publish";

/// Maximum buffered stdout/stderr bytes from a local `git` helper subprocess (1 MiB).
const MAX_LOCAL_GIT_OUTPUT_BYTES: usize = 1024 * 1024;

/// Maximum combined payload bytes returned by `retrieve_git_changes`, leaving
/// headroom inside `MAX_EXEC_OUTPUT_BYTES`.
const MAX_GIT_SNAPSHOT_PAYLOAD_BYTES: usize = MAX_EXEC_OUTPUT_BYTES - 8192;

const MAX_BRANCH_SUFFIX_LEN: usize = 64;
const MAX_GIT_IDENTITY_FIELD_LEN: usize = 256;
const MAX_PUBLISH_TITLE_LEN: usize = 256;
const MAX_PUBLISH_BODY_LEN: usize = 32 * 1024;
const MAX_PUBLISH_SUMMARY_LEN: usize = 1000;

const EXIT_STAGED_INDEX_DIVERGED: i32 = 41;
const EXIT_UNMERGED_INDEX: i32 = 42;
const SENTINEL_STAGED_INDEX_DIVERGED: &str = "__PATTERM_STAGED_INDEX_DIVERGED__";
const SENTINEL_UNMERGED_INDEX: &str = "__PATTERM_UNMERGED_INDEX__";

/// Returned by [`retrieve_git_changes`] when the remote Git staging index
/// contains staged versions that differ from both `HEAD` and the working tree
/// (for example `MM`, `AM`, `AD`, `D` + recreated file, or force-staged ignored
/// files) or unmerged conflict entries. Refusing retrieval prevents silently
/// losing the staged delta in a working-tree patch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DivergedStagedIndexError {
    pub paths: Vec<String>,
    pub total_count: usize,
    pub unmerged: bool,
}

impl fmt::Display for DivergedStagedIndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.total_count.max(self.paths.len());
        let listed = if self.paths.is_empty() {
            "<unknown>".to_owned()
        } else if count > self.paths.len() {
            format!(
                "{}, and {} more",
                self.paths.join(", "),
                count - self.paths.len()
            )
        } else {
            self.paths.join(", ")
        };
        if self.unmerged {
            write!(
                f,
                "Cannot retrieve incomplete Git snapshot: {count} file(s) have unmerged merge-conflict index entries ({listed}). Inside the sandbox, resolve the conflicts and stage them (`git add`) or abort the merge (`git merge --abort`) before retrieving."
            )
        } else {
            write!(
                f,
                "Cannot retrieve incomplete Git snapshot: {count} file(s) have staged index changes that differ from both HEAD and the working tree ({listed}), which would be lost by a single working-tree patch. Inside the sandbox, either commit the staged changes (`git commit`), re-stage the current working-tree state (`git add -- <paths>`), or unstage them (`git restore --staged -- <paths>`) before retrieving."
            )
        }
    }
}

impl std::error::Error for DivergedStagedIndexError {}

/// Returns `true` when `err` represents a [`DivergedStagedIndexError`] refusal
/// from [`retrieve_git_changes`].
pub fn is_diverged_staged_index_error(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| cause.is::<DivergedStagedIndexError>())
}

/// Constructs a unique, Git-safe Patterm branch name `patterm/<slug>` derived
/// from a sandbox friendly ID or sprite name.
pub fn make_sandbox_branch_name(friendly_id: &str) -> Result<String> {
    let stripped = friendly_id.trim();
    let stripped = stripped.strip_prefix("patterm/").unwrap_or(stripped);
    let stripped = stripped.strip_prefix("patterm-sb-").unwrap_or(stripped);

    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in stripped.chars() {
        if slug.len() >= MAX_BRANCH_SUFFIX_LEN {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if matches!(ch, '-' | '_' | '.' | ' ' | '/') && !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        bail!("sandbox friendly id '{friendly_id}' contains no usable branch characters");
    }
    let branch = format!("patterm/{slug}");
    validate_sandbox_branch_name(&branch)?;
    Ok(branch)
}

/// Validates that `branch` is a safe Patterm-managed branch name of the form
/// `patterm/<friendly_id>` (single segment under `patterm/`, safe ref format).
pub fn validate_sandbox_branch_name(branch: &str) -> Result<()> {
    let Some(suffix) = branch.strip_prefix("patterm/") else {
        bail!("sandbox branch '{branch}' must start with 'patterm/'");
    };
    if suffix.is_empty() || suffix.len() > MAX_BRANCH_SUFFIX_LEN {
        bail!("sandbox branch '{branch}' suffix must be 1..={MAX_BRANCH_SUFFIX_LEN} characters");
    }
    if suffix.contains('/')
        || suffix.contains("..")
        || suffix.contains("@{")
        || suffix.ends_with(".lock")
        || suffix.starts_with('.')
        || suffix.ends_with('.')
        || suffix.starts_with('-')
        || suffix.ends_with('-')
    {
        bail!("sandbox branch '{branch}' contains unsafe Git ref characters");
    }
    if !suffix
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'))
    {
        bail!(
            "sandbox branch '{branch}' suffix may contain only lowercase ASCII letters, digits, '-', '_', and '.'"
        );
    }
    Ok(())
}

/// Git author/committer identity applied locally inside a Sprite checkout.
/// Resolved strictly via `git config --get user.name` and `user.email` on the
/// host repo (never copying `.git/config`, remotes, or credentials), with safe
/// fallback values when either field is unset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitAuthorIdentity {
    pub name: String,
    pub email: String,
    pub from_host_config: bool,
}

impl Default for GitAuthorIdentity {
    fn default() -> Self {
        Self {
            name: DEFAULT_SANDBOX_GIT_AUTHOR_NAME.to_owned(),
            email: DEFAULT_SANDBOX_GIT_AUTHOR_EMAIL.to_owned(),
            from_host_config: false,
        }
    }
}

/// Resolves the host repository's effective Git `user.name` and `user.email`
/// without reading or copying `.git/config`, remotes, or credentials.
/// Falls back to [`DEFAULT_SANDBOX_GIT_AUTHOR_NAME`] and
/// [`DEFAULT_SANDBOX_GIT_AUTHOR_EMAIL`] whenever either value is unset or
/// contains unsafe control characters.
pub fn resolve_host_git_identity(local_repo: &Path) -> GitAuthorIdentity {
    let host_name = run_local_git(local_repo, &["config", "--get", "user.name"])
        .ok()
        .and_then(|v| sanitize_git_identity_field(&v));
    let host_email = run_local_git(local_repo, &["config", "--get", "user.email"])
        .ok()
        .and_then(|v| sanitize_git_identity_field(&v));
    let from_host_config = host_name.is_some() && host_email.is_some();
    GitAuthorIdentity {
        name: host_name.unwrap_or_else(|| DEFAULT_SANDBOX_GIT_AUTHOR_NAME.to_owned()),
        email: host_email.unwrap_or_else(|| DEFAULT_SANDBOX_GIT_AUTHOR_EMAIL.to_owned()),
        from_host_config,
    }
}

fn sanitize_git_identity_field(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_GIT_IDENTITY_FIELD_LEN
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Options controlling remote workspace preparation in
/// [`prepare_workspace_with_options`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspacePrepareOptions {
    /// Assigned Git branch created at `base_commit` (`patterm/<friendly_id>`).
    /// When `None`, `CleanBundle` derives one from `sprite_name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    /// Explicit Git `user.name`/`user.email` applied locally in the Sprite.
    /// When `None`, resolved from the host repo via [`resolve_host_git_identity`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_identity: Option<GitAuthorIdentity>,
    /// Whether to install the declarative `patterm-publish` helper on the
    /// Sprite for Git workspaces (default `true`).
    #[serde(default = "default_true")]
    pub install_publish_helper: bool,
    /// Optional explicit directory where `patterm-publish` is installed
    /// (primarily for isolated offline verification; `None` installs to
    /// `/usr/local/bin` when writable and `$HOME/.local/bin`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_helper_dir: Option<String>,
}

fn default_true() -> bool {
    true
}

impl Default for WorkspacePrepareOptions {
    fn default() -> Self {
        Self {
            branch_name: None,
            git_identity: None,
            install_publish_helper: true,
            publish_helper_dir: None,
        }
    }
}

/// Rejects shallow local Git repositories before clean-bundle preparation or
/// verification, with actionable guidance. Preserving exact commit identity
/// without synthetic commits or automatic unshallowing requires full ancestry.
pub fn ensure_not_shallow_repo(local_repo: &Path) -> Result<()> {
    let is_shallow = run_local_git(local_repo, &["rev-parse", "--is-shallow-repository"])?;
    if is_shallow.eq_ignore_ascii_case("true") {
        bail!(
            "cannot bundle shallow Git repository '{}' for a remote sandbox without rewriting history; fetch full history first (for example: `git fetch --unshallow`) or use an empty folder",
            local_repo.display()
        );
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceSource {
    Empty,
    ClonePublic {
        repo_url: String,
        git_ref: Option<String>,
    },
    CleanBundle {
        local_repo: PathBuf,
        git_ref: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedWorkspace {
    pub mode: String,
    pub base_commit: Option<String>,
    pub remote_dir: String,
    pub bundle_bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_author_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_author_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_helper_path: Option<String>,
}

/// One native commit created inside the remote Sprite beyond `base_commit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetrievedCommit {
    pub sha: String,
    pub short_sha: String,
    pub subject: String,
    pub author_name: String,
    pub author_email: String,
    pub authored_at: String,
}

/// Declarative intent recorded by an agent inside a Sprite via
/// `patterm-publish`. Strictly review-only defaults: nothing is pushed or
/// published until the owner explicitly confirms in Patterm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PublishRequestAction {
    #[default]
    PushBranch,
    OpenPr,
}

fn default_publish_request_version() -> u32 {
    1
}

/// Optional structured agent publish request read from outside the Sprite's
/// checkout at retrieval time only. Uses `deny_unknown_fields` so unsafe
/// VM-supplied fields (`remote`, `branch`, `ref`, `force`, credentials) are
/// never accepted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentGitPublishRequest {
    #[serde(default = "default_publish_request_version")]
    pub version: u32,
    #[serde(default)]
    pub action: PublishRequestAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(
        default,
        alias = "base_branch",
        skip_serializing_if = "Option::is_none"
    )]
    pub base_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrievedGitChanges {
    pub remote_head: String,
    pub remote_branch: String,
    pub base_commit: String,
    #[serde(default)]
    pub base_is_ancestor: bool,
    /// Dirty working-tree patch strictly relative to `remote_head`
    /// (`HEAD..worktree`), preserving staged/untracked edits separately from
    /// committed changes.
    pub patch_path: String,
    pub patch_bytes: usize,
    pub patch_sha256: String,
    /// Full review patch from `base_commit..worktree` (committed + dirty),
    /// ensuring committed-only changes are visible during review even when
    /// `patch_bytes == 0`.
    #[serde(default)]
    pub combined_patch_path: String,
    #[serde(default)]
    pub combined_patch_bytes: usize,
    #[serde(default)]
    pub combined_patch_sha256: String,
    pub bundle_path: Option<String>,
    pub bundle_bytes: usize,
    #[serde(default)]
    pub commits: Vec<RetrievedCommit>,
    pub changed_files: Vec<String>,
    pub clean_apply_verified: bool,
    #[serde(default)]
    pub has_staged_changes: bool,
    #[serde(default)]
    pub has_untracked_files: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_request: Option<AgentGitPublishRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_request_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrievedEmptyArchive {
    pub archive_path: String,
    pub archive_bytes: usize,
    pub archive_sha256: String,
    pub files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum RetrievedWorkspace {
    Git(RetrievedGitChanges),
    Empty(RetrievedEmptyArchive),
}

/// Returns the isolated outside-checkout `/tmp` publish-request path for a
/// Sprite. Scoped by `sprite_name` so concurrent offline simulations never
/// collide in `/tmp`.
pub fn publish_request_tmp_path(sprite_name: &str) -> String {
    let clean = sanitize_path_segment(sprite_name);
    format!("/tmp/patterm-sandbox/{clean}/publish-request.json")
}

/// Returns the `$HOME`-relative outside-checkout publish-request path for a
/// Sprite (mirrored best-effort when `$HOME` is writable).
pub fn publish_request_home_rel_path(sprite_name: &str) -> String {
    let clean = sanitize_path_segment(sprite_name);
    format!(".patterm/sandboxes/{clean}/publish-request.json")
}

fn sanitize_path_segment(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch.to_ascii_lowercase());
        }
        if out.len() >= 64 {
            break;
        }
    }
    if out.is_empty() {
        "default".to_owned()
    } else {
        out
    }
}

/// Prepares `remote_dir` inside a Sprite using default
/// [`WorkspacePrepareOptions`] (deriving a unique `patterm/<friendly_id>`
/// branch from `sprite_name`, applying host effective Git author identity with
/// safe fallback, and installing the declarative `patterm-publish` helper for
/// Git workspaces).
pub async fn prepare_workspace(
    driver: &dyn SandboxDriver,
    instance_name: &str,
    source: &WorkspaceSource,
    remote_dir: &str,
) -> Result<PreparedWorkspace> {
    prepare_workspace_with_options(
        driver,
        instance_name,
        source,
        remote_dir,
        &WorkspacePrepareOptions::default(),
    )
    .await
}

/// Prepares `remote_dir` inside a Sprite according to `source` and `options`:
/// - `Empty`: creates a clean empty directory with zero git requirement.
/// - `ClonePublic`: shallow-clones an unauthenticated `https://` repo.
/// - `CleanBundle`: bundles ONLY committed objects reachable from `git_ref`
///   via an isolated temporary bare repo, checks out a unique named branch
///   `patterm/<friendly_id>` at `base_commit`, applies host effective
///   `user.name`/`user.email` locally (safe fallback, zero `.git/config` or
///   credential/remote copying), and installs the declarative `patterm-publish`
///   helper outside the checkout.
pub async fn prepare_workspace_with_options(
    driver: &dyn SandboxDriver,
    instance_name: &str,
    source: &WorkspaceSource,
    remote_dir: &str,
    options: &WorkspacePrepareOptions,
) -> Result<PreparedWorkspace> {
    validate_remote_dir(remote_dir)?;
    match source {
        WorkspaceSource::Empty => {
            let script = format!(
                "set -eu\n\
                 rm -rf {dir}\n\
                 mkdir -p {dir}\n",
                dir = shell_quote(remote_dir),
            );
            let out = driver
                .exec(
                    instance_name,
                    &["sh".to_owned()],
                    None,
                    &[],
                    Some(script.as_bytes()),
                    Duration::from_secs(60),
                )
                .await?;
            if out.exit_code != 0 {
                bail!(
                    "failed to create remote empty workspace '{remote_dir}' (exit {}): {}",
                    out.exit_code,
                    out.stderr_lossy().trim()
                );
            }
            Ok(PreparedWorkspace {
                mode: "empty".to_owned(),
                base_commit: None,
                remote_dir: remote_dir.to_owned(),
                bundle_bytes: 0,
                remote_branch: None,
                git_author_name: None,
                git_author_email: None,
                publish_helper_path: None,
            })
        }
        WorkspaceSource::ClonePublic { repo_url, git_ref } => {
            if !repo_url.starts_with("https://") {
                bail!(
                    "public clone URL must start with https:// (refusing credentialed or non-HTTPS URLs)"
                );
            }
            if repo_url.contains('@') {
                bail!("refusing clone URL containing '@' (no embedded credentials)");
            }
            let branch_flag = match git_ref {
                Some(branch) => format!(" --branch {}", shell_quote(branch)),
                None => String::new(),
            };
            let script = format!(
                "set -eu\n\
                 rm -rf {dir}\n\
                 mkdir -p \"$(dirname {dir})\"\n\
                 git clone --depth 1{branch_flag} {url} {dir}\n\
                 cd {dir}\n\
                 git rev-parse HEAD\n",
                dir = shell_quote(remote_dir),
                url = shell_quote(repo_url),
            );
            let out = driver
                .exec(
                    instance_name,
                    &["sh".to_owned()],
                    None,
                    &[],
                    Some(script.as_bytes()),
                    Duration::from_secs(180),
                )
                .await?;
            if out.exit_code != 0 {
                bail!(
                    "remote public clone failed (exit {}): {}",
                    out.exit_code,
                    out.stderr_lossy().trim()
                );
            }
            let base_commit = out
                .stdout_lossy()
                .lines()
                .last()
                .unwrap_or("")
                .trim()
                .to_owned();
            validate_commit_sha(&base_commit)?;
            Ok(PreparedWorkspace {
                mode: "clone-public".to_owned(),
                base_commit: Some(base_commit),
                remote_dir: remote_dir.to_owned(),
                bundle_bytes: 0,
                remote_branch: None,
                git_author_name: None,
                git_author_email: None,
                publish_helper_path: None,
            })
        }
        WorkspaceSource::CleanBundle {
            local_repo,
            git_ref,
        } => {
            // Shallow repositories cannot produce a self-contained git bundle
            // without rewriting history or unshallowing; reject explicitly with
            // actionable guidance.
            ensure_not_shallow_repo(local_repo)?;

            let branch_name = match &options.branch_name {
                Some(explicit) => {
                    validate_sandbox_branch_name(explicit)?;
                    explicit.clone()
                }
                None => make_sandbox_branch_name(instance_name)?,
            };

            let identity = match &options.git_identity {
                Some(explicit) => GitAuthorIdentity {
                    name: sanitize_git_identity_field(&explicit.name)
                        .unwrap_or_else(|| DEFAULT_SANDBOX_GIT_AUTHOR_NAME.to_owned()),
                    email: sanitize_git_identity_field(&explicit.email)
                        .unwrap_or_else(|| DEFAULT_SANDBOX_GIT_AUTHOR_EMAIL.to_owned()),
                    from_host_config: explicit.from_host_config,
                },
                None => resolve_host_git_identity(local_repo),
            };

            // Strictly committed objects only: resolve git_ref to a commit SHA and
            // create a git bundle of only that commit's ancestry. Working tree edits,
            // untracked files, .env files, and .git/config credentials are NEVER read.
            let base_commit = run_local_git(
                local_repo,
                &["rev-parse", "--verify", &format!("{git_ref}^{{commit}}")],
            )?;
            validate_commit_sha(&base_commit)?;

            let tmp = tempfile::tempdir().context("failed to create temp dir for git bundle")?;
            let bundle_path = tmp.path().join("clean-source.bundle");
            let bundle_str = bundle_path.to_string_lossy().into_owned();
            // git bundle create requires a ref (not a bare SHA). Use a clean temporary
            // staging repo so we never touch refs in the caller's repository and still
            // support arbitrary commit SHAs, branches, tags, or HEAD.
            let stage_dir = tmp.path().join("stage.git");
            std::fs::create_dir_all(&stage_dir)?;
            let _ = run_local_git(&stage_dir, &["init", "--bare", "-q"])?;
            let local_str = local_repo.to_string_lossy().into_owned();
            let fetch_spec = format!("{base_commit}:refs/heads/patterm-base");
            let _ = run_local_git(
                &stage_dir,
                &["fetch", "-q", "--no-tags", &local_str, &fetch_spec],
            )?;
            let _ = run_local_git(
                &stage_dir,
                &["bundle", "create", &bundle_str, "refs/heads/patterm-base"],
            )?;
            let bundle_len_u64 = std::fs::metadata(&bundle_path)
                .context("failed to stat generated clean git bundle")?
                .len();
            if bundle_len_u64 > DEFAULT_MAX_CLEAN_BUNDLE_BYTES as u64 {
                bail!(
                    "clean git bundle for '{}' exceeds {} MiB limit ({} bytes); use a smaller repository or reduce history size",
                    local_repo.display(),
                    DEFAULT_MAX_CLEAN_BUNDLE_BYTES / (1024 * 1024),
                    bundle_len_u64
                );
            }
            let bundle_bytes = usize::try_from(bundle_len_u64)
                .context("clean git bundle size exceeds addressable memory")?;

            let remote_bundle = format!("/tmp/patterm-sb-{}.bundle", uuid::Uuid::new_v4());
            let upload_cmd = format!("cat > {}", shell_quote(&remote_bundle));
            let upload = driver
                .exec_with_stdin_file(
                    instance_name,
                    &["sh".to_owned(), "-c".to_owned(), upload_cmd],
                    None,
                    &[],
                    &bundle_path,
                    DEFAULT_MAX_CLEAN_BUNDLE_BYTES as u64,
                    Duration::from_secs(180),
                )
                .await?;
            if upload.exit_code != 0 {
                bail!(
                    "failed to upload clean bundle (exit {}): {}",
                    upload.exit_code,
                    upload.stderr_lossy().trim()
                );
            }

            let unpack_script = format!(
                "set -eu\n\
                 trap 'rm -f {bundle}' EXIT\n\
                 rm -rf {dir}\n\
                 mkdir -p {dir}\n\
                 git init -q {dir}\n\
                 cd {dir}\n\
                 git fetch -q {bundle} refs/heads/patterm-base\n\
                 git checkout -q -B {branch} {sha}\n\
                 git config --local user.name {author_name}\n\
                 git config --local user.email {author_email}\n\
                 git config --local commit.gpgsign false\n\
                 printf '%s\\n%s\\n' \"$(git rev-parse HEAD)\" \"$(git symbolic-ref --short HEAD)\"\n",
                bundle = shell_quote(&remote_bundle),
                dir = shell_quote(remote_dir),
                branch = shell_quote(&branch_name),
                sha = shell_quote(&base_commit),
                author_name = shell_quote(&identity.name),
                author_email = shell_quote(&identity.email),
            );
            let unpack = driver
                .exec(
                    instance_name,
                    &["sh".to_owned()],
                    None,
                    &[],
                    Some(unpack_script.as_bytes()),
                    Duration::from_secs(120),
                )
                .await?;
            if unpack.exit_code != 0 {
                bail!(
                    "failed to unpack clean bundle remotely (exit {}): {}",
                    unpack.exit_code,
                    unpack.stderr_lossy().trim()
                );
            }
            let unpack_stdout = unpack.stdout_lossy();
            let mut unpack_lines = unpack_stdout
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty());
            let checked_out = unpack_lines.next().unwrap_or("").to_owned();
            let actual_branch = unpack_lines.next().unwrap_or("").to_owned();
            if checked_out != base_commit {
                bail!("remote checkout SHA mismatch: expected {base_commit}, got '{checked_out}'");
            }
            if actual_branch != branch_name {
                bail!(
                    "remote checkout branch mismatch: expected '{branch_name}', got '{actual_branch}'"
                );
            }

            let publish_helper_path = if options.install_publish_helper {
                Some(
                    install_publish_helper(
                        driver,
                        instance_name,
                        options.publish_helper_dir.as_deref(),
                    )
                    .await?,
                )
            } else {
                None
            };

            Ok(PreparedWorkspace {
                mode: "clean-bundle".to_owned(),
                base_commit: Some(base_commit),
                remote_dir: remote_dir.to_owned(),
                bundle_bytes,
                remote_branch: Some(branch_name),
                git_author_name: Some(identity.name),
                git_author_email: Some(identity.email),
                publish_helper_path,
            })
        }
    }
}

/// Installs the declarative `patterm-publish` helper on the Sprite so agents
/// can record an explicit push-branch / open-PR request strictly outside the
/// checkout. The helper never carries credentials and never executes `git push`,
/// `gh`, or `tea`.
pub async fn install_publish_helper(
    driver: &dyn SandboxDriver,
    instance_name: &str,
    explicit_dir: Option<&str>,
) -> Result<String> {
    if let Some(dir) = explicit_dir {
        validate_remote_dir(dir)?;
    }
    let tmp_req = publish_request_tmp_path(instance_name);
    let home_rel = publish_request_home_rel_path(instance_name);
    let helper_body = render_publish_helper_script(&tmp_req, &home_rel);

    let install_script = match explicit_dir {
        Some(dir) => format!(
            "set -eu\n\
             mkdir -p {dir}\n\
             mkdir -p -m 0700 \"$(dirname {tmp_req})\"\n\
             rm -f {tmp_req}\n\
             target={target}\n\
             cat > \"$target\"\n\
             chmod 0755 \"$target\"\n\
             printf '%s\\n' \"$target\"\n",
            dir = shell_quote(dir),
            tmp_req = shell_quote(&tmp_req),
            target = shell_quote(&format!(
                "{}/{}",
                dir.trim_end_matches('/'),
                PUBLISH_HELPER_NAME
            )),
        ),
        None => format!(
            "set -eu\n\
             mkdir -p -m 0700 \"$(dirname {tmp_req})\"\n\
             rm -f {tmp_req}\n\
             if [ -n \"${{HOME:-}}\" ]; then rm -f \"$HOME\"/{home_rel} 2>/dev/null || true; fi\n\
             tmp=$(mktemp)\n\
             trap 'rm -f \"$tmp\"' EXIT\n\
             cat > \"$tmp\"\n\
             chmod 0755 \"$tmp\"\n\
             installed=\"\"\n\
             if [ -d /usr/local/bin ] && [ -w /usr/local/bin ]; then\n\
               cp \"$tmp\" /usr/local/bin/{name}\n\
               chmod 0755 /usr/local/bin/{name}\n\
               installed=\"/usr/local/bin/{name}\"\n\
             fi\n\
             if [ -n \"${{HOME:-}}\" ]; then\n\
               mkdir -p \"$HOME/.local/bin\" 2>/dev/null || true\n\
               if [ -w \"$HOME/.local/bin\" ]; then\n\
                 cp \"$tmp\" \"$HOME/.local/bin/{name}\"\n\
                 chmod 0755 \"$HOME/.local/bin/{name}\"\n\
                 if [ -z \"$installed\" ]; then installed=\"$HOME/.local/bin/{name}\"; fi\n\
               fi\n\
             fi\n\
             if [ -z \"$installed\" ]; then\n\
               fallback=\"$(dirname {tmp_req})/bin\"\n\
               mkdir -p -m 0700 \"$fallback\"\n\
               cp \"$tmp\" \"$fallback/{name}\"\n\
               chmod 0755 \"$fallback/{name}\"\n\
               installed=\"$fallback/{name}\"\n\
             fi\n\
             printf '%s\\n' \"$installed\"\n",
            tmp_req = shell_quote(&tmp_req),
            home_rel = shell_quote(&home_rel),
            name = PUBLISH_HELPER_NAME,
        ),
    };

    let out = driver
        .exec(
            instance_name,
            &["sh".to_owned(), "-c".to_owned(), install_script],
            None,
            &[],
            Some(helper_body.as_bytes()),
            Duration::from_secs(30),
        )
        .await?;
    if out.exit_code != 0 {
        bail!(
            "failed to install {PUBLISH_HELPER_NAME} helper on Sprite (exit {}): {}",
            out.exit_code,
            out.stderr_lossy().trim()
        );
    }
    let path = out
        .stdout_lossy()
        .lines()
        .last()
        .unwrap_or("")
        .trim()
        .to_owned();
    if path.is_empty() {
        bail!("{PUBLISH_HELPER_NAME} install returned no path");
    }
    Ok(path)
}

fn render_publish_helper_script(tmp_req_path: &str, home_rel_path: &str) -> String {
    format!(
        r#"#!/bin/sh
# Declarative Patterm sandbox publish-request helper.
# Writes a review-only JSON request strictly OUTSIDE the Git checkout.
# Never carries credentials and never runs git push, gh, or tea.
set -eu

TMP_REQ={tmp_req}
HOME_REL={home_rel}
HOME_REQ=""
if [ -n "${{HOME:-}}" ]; then
  HOME_REQ="$HOME/$HOME_REL"
fi

usage() {{
  cat <<'EOF'
Usage:
  patterm-publish push [--summary TEXT] [--commit SHA]
  patterm-publish pr --title TEXT [--body TEXT | --body-file PATH] [--base BRANCH] [--summary TEXT] [--commit SHA] [--draft]
  patterm-publish --action push-branch|open-pr [options...]
  patterm-publish --show
  patterm-publish --clear

Records a review-only publish request outside the Git checkout for owner
confirmation in Patterm. Nothing is pushed or published until the owner
explicitly confirms in Patterm.
EOF
}}

json_escape() {{
  awk 'BEGIN {{ ORS=""; first=1 }} {{
    gsub(/\\/, "\\\\");
    gsub(/"/, "\\\"");
    gsub(/\r/, "\\r");
    gsub(/\t/, "\\t");
    if (!first) printf "\\n";
    first=0;
    printf "%s", $0;
  }}'
}}

ACTION=""
TITLE=""
HAS_TITLE=0
BODY=""
HAS_BODY=0
BASE_BRANCH=""
HAS_BASE=0
SUMMARY=""
HAS_SUMMARY=0
COMMIT_SHA=""
HAS_COMMIT=0
DRAFT=false
MODE="write"

if [ $# -eq 0 ]; then
  usage >&2
  exit 2
fi

case "$1" in
  push|push-branch)
    ACTION="push-branch"
    shift
    ;;
  pr|open-pr)
    ACTION="open-pr"
    shift
    ;;
esac

while [ $# -gt 0 ]; do
  case "$1" in
    --action)
      [ $# -ge 2 ] || {{ echo "error: --action requires a value" >&2; exit 2; }}
      case "$2" in
        push|push-branch) ACTION="push-branch" ;;
        pr|open-pr) ACTION="open-pr" ;;
        *) echo "error: invalid --action '$2' (expected push-branch or open-pr)" >&2; exit 2 ;;
      esac
      shift 2
      ;;
    --title)
      [ $# -ge 2 ] || {{ echo "error: --title requires a value" >&2; exit 2; }}
      TITLE="$2"; HAS_TITLE=1; shift 2
      ;;
    --body)
      [ $# -ge 2 ] || {{ echo "error: --body requires a value" >&2; exit 2; }}
      BODY="$2"; HAS_BODY=1; shift 2
      ;;
    --body-file)
      [ $# -ge 2 ] || {{ echo "error: --body-file requires a path" >&2; exit 2; }}
      [ -f "$2" ] || {{ echo "error: --body-file not found: $2" >&2; exit 2; }}
      BODY="$(cat "$2")"; HAS_BODY=1; shift 2
      ;;
    --base|--base-branch)
      [ $# -ge 2 ] || {{ echo "error: $1 requires a branch name" >&2; exit 2; }}
      BASE_BRANCH="$2"; HAS_BASE=1; shift 2
      ;;
    --summary)
      [ $# -ge 2 ] || {{ echo "error: --summary requires a value" >&2; exit 2; }}
      SUMMARY="$2"; HAS_SUMMARY=1; shift 2
      ;;
    --commit)
      [ $# -ge 2 ] || {{ echo "error: --commit requires a SHA" >&2; exit 2; }}
      COMMIT_SHA="$2"; HAS_COMMIT=1; shift 2
      ;;
    --draft)
      DRAFT=true; shift
      ;;
    --show)
      MODE="show"; shift
      ;;
    --clear)
      MODE="clear"; shift
      ;;
    -h|--help)
      usage; exit 0
      ;;
    *)
      echo "error: unsupported option '$1' (patterm-publish only records review defaults; branch, remote, and publishing require owner confirmation in Patterm)" >&2
      exit 2
      ;;
  esac
done

if [ "$MODE" = "clear" ]; then
  rm -f "$TMP_REQ" 2>/dev/null || true
  if [ -n "$HOME_REQ" ]; then rm -f "$HOME_REQ" 2>/dev/null || true; fi
  echo "Cleared pending publish request."
  exit 0
fi

if [ "$MODE" = "show" ]; then
  if [ -f "$TMP_REQ" ]; then
    cat "$TMP_REQ"
    exit 0
  elif [ -n "$HOME_REQ" ] && [ -f "$HOME_REQ" ]; then
    cat "$HOME_REQ"
    exit 0
  else
    echo "No pending publish request." >&2
    exit 1
  fi
fi

if [ -z "$ACTION" ]; then
  if [ "$HAS_TITLE" -eq 1 ]; then
    ACTION="open-pr"
  else
    echo "error: specify 'push', 'pr', or --action push-branch|open-pr" >&2
    exit 2
  fi
fi

if [ "$HAS_COMMIT" -eq 0 ]; then
  if detected="$(git rev-parse --verify HEAD 2>/dev/null)"; then
    COMMIT_SHA="$detected"
    HAS_COMMIT=1
  fi
fi

REQ_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || true)"

PAYLOAD="{{\"version\":1,\"action\":\"$ACTION\",\"draft\":$DRAFT"
if [ "$HAS_TITLE" -eq 1 ]; then
  ESC="$(printf '%s' "$TITLE" | json_escape)"
  PAYLOAD="$PAYLOAD,\"title\":\"$ESC\""
fi
if [ "$HAS_BODY" -eq 1 ]; then
  ESC="$(printf '%s' "$BODY" | json_escape)"
  PAYLOAD="$PAYLOAD,\"body\":\"$ESC\""
fi
if [ "$HAS_BASE" -eq 1 ]; then
  ESC="$(printf '%s' "$BASE_BRANCH" | json_escape)"
  PAYLOAD="$PAYLOAD,\"baseBranch\":\"$ESC\""
fi
if [ "$HAS_SUMMARY" -eq 1 ]; then
  ESC="$(printf '%s' "$SUMMARY" | json_escape)"
  PAYLOAD="$PAYLOAD,\"summary\":\"$ESC\""
fi
if [ "$HAS_COMMIT" -eq 1 ] && [ -n "$COMMIT_SHA" ]; then
  ESC="$(printf '%s' "$COMMIT_SHA" | json_escape)"
  PAYLOAD="$PAYLOAD,\"commit\":\"$ESC\""
fi
if [ -n "$REQ_AT" ]; then
  PAYLOAD="$PAYLOAD,\"requestedAt\":\"$REQ_AT\""
fi
PAYLOAD="$PAYLOAD}}"

TMP_DIR="$(dirname "$TMP_REQ")"
mkdir -p -m 0700 "$TMP_DIR"
STAGE="$TMP_DIR/.publish-request.tmp.$$"
printf '%s\n' "$PAYLOAD" > "$STAGE"
chmod 0600 "$STAGE"
mv -f "$STAGE" "$TMP_REQ"

# Best-effort mirror to $HOME/.patterm for durability across VM sleep when writable
# (silently skipped if $HOME is read-only under a sandbox policy).
if [ -n "$HOME_REQ" ]; then
  HOME_DIR="$(dirname "$HOME_REQ")"
  if mkdir -p -m 0700 "$HOME_DIR" 2>/dev/null; then
    HSTAGE="$HOME_DIR/.publish-request.tmp.$$"
    if printf '%s\n' "$PAYLOAD" > "$HSTAGE" 2>/dev/null; then
      chmod 0600 "$HSTAGE" 2>/dev/null || true
      mv -f "$HSTAGE" "$HOME_REQ" 2>/dev/null || rm -f "$HSTAGE" 2>/dev/null || true
    fi
  fi
fi

echo "Recorded publish request ($ACTION) for owner review in Patterm. Nothing has been pushed or published; the owner must explicitly confirm in Patterm."
"#,
        tmp_req = shell_quote(tmp_req_path),
        home_rel = shell_quote(home_rel_path),
    )
}

/// Captures remote commits beyond `base_commit`, dirty working-tree changes
/// (`HEAD..worktree`), the full review diff (`base_commit..worktree`), commit
/// metadata, index/untracked flags (without mutating `.git/index`), and any
/// optional outside-checkout publish request from a single atomic snapshot into
/// `output_dir`.
pub async fn retrieve_git_changes(
    driver: &dyn SandboxDriver,
    instance_name: &str,
    remote_dir: &str,
    base_commit: &str,
    output_dir: &Path,
    verify_against_local_repo: Option<&Path>,
) -> Result<RetrievedGitChanges> {
    validate_remote_dir(remote_dir)?;
    validate_commit_sha(base_commit)?;
    std::fs::create_dir_all(output_dir)
        .with_context(|| format!("failed to create {}", output_dir.display()))?;

    let pub_tmp = publish_request_tmp_path(instance_name);
    let pub_home_rel = publish_request_home_rel_path(instance_name);

    let cap_check = format!(
        "if [ \"$total_len\" -gt {MAX_GIT_SNAPSHOT_PAYLOAD_BYTES} ]; then echo \"retrieved git changes exceed {MAX_GIT_SNAPSHOT_PAYLOAD_BYTES} byte limit (bundle=$bundle_len patch=$patch_len combined=$combined_len files=$files_len commits=$commits_len)\" >&2; exit 2; fi"
    );
    let pub_cap_check = format!(
        "if [ \"$pub_size\" -gt {MAX_PUBLISH_REQUEST_BYTES} ]; then printf '__PATTERM_PUBREQ_TOO_LARGE__:%s' \"$pub_size\" > \"$tmp/pubreq\"; else cat \"$pub_src\" > \"$tmp/pubreq\"; fi"
    );
    let snap_ref = SNAPSHOT_BUNDLE_REF;
    let update_ref_cmd = format!("  git update-ref {snap_ref} \"$head\"");
    let bundle_cmd = format!(
        "  if git cat-file -e \"$base^{{commit}}\" 2>/dev/null; then git bundle create -q \"$tmp/bundle\" {snap_ref} \"^$base\"; else git bundle create -q \"$tmp/bundle\" {snap_ref}; fi"
    );
    let trap_cmd =
        format!("trap 'rm -rf \"$tmp\"; git update-ref -d {snap_ref} 2>/dev/null || true' EXIT");

    let unmerged_exit = format!(
        "  printf '{SENTINEL_UNMERGED_INDEX}\\n%s\\n' \"$unmerged_total\" >&2; head -n 20 \"$tmp/unmerged\" >&2; exit {EXIT_UNMERGED_INDEX}"
    );
    let diverged_exit = format!(
        "    printf '{SENTINEL_STAGED_INDEX_DIVERGED}\\n%s\\n' \"$staged_total\" >&2; head -n 20 \"$tmp/staged_conflicts\" >&2; exit {EXIT_STAGED_INDEX_DIVERGED}"
    );

    let snapshot_script = [
        "set -eu",
        "tmp=$(mktemp -d)",
        trap_cmd.as_str(),
        "head=$(git rev-parse HEAD)",
        "branch=$(git symbolic-ref -q --short HEAD || true)",
        "base=$1",
        "pub_tmp=$2",
        "pub_home_rel=$3",
        "base_is_ancestor=0",
        "if git cat-file -e \"$base^{commit}\" 2>/dev/null && git merge-base --is-ancestor \"$base\" \"$head\" 2>/dev/null; then base_is_ancestor=1; fi",
        "git -c core.quotePath=false ls-files --unmerged | cut -f2- | LC_ALL=C sort -u > \"$tmp/unmerged\"",
        "if [ -s \"$tmp/unmerged\" ]; then",
        "  unmerged_total=$(wc -l < \"$tmp/unmerged\" | tr -d ' ')",
        unmerged_exit.as_str(),
        "fi",
        "has_staged=0",
        "if ! git diff --cached --quiet --no-ext-diff 2>/dev/null; then has_staged=1; fi",
        "has_untracked=0",
        "if [ -n \"$(git ls-files --others --exclude-standard | head -n 1)\" ]; then has_untracked=1; fi",
        "GIT_INDEX_FILE=\"$tmp/index\" git read-tree \"$head\"",
        "GIT_INDEX_FILE=\"$tmp/index\" git add -A",
        "git -c core.quotePath=false diff --cached --no-renames --no-ext-diff --name-only \"$head\" > \"$tmp/idx_vs_head\"",
        "if [ -s \"$tmp/idx_vs_head\" ]; then",
        "  worktree_tree=$(GIT_INDEX_FILE=\"$tmp/index\" git write-tree)",
        "  git -c core.quotePath=false diff --cached --no-renames --no-ext-diff --name-only \"$worktree_tree\" > \"$tmp/idx_vs_wt\"",
        "  awk 'NR==FNR{a[$0]=1;next} ($0 in a)' \"$tmp/idx_vs_head\" \"$tmp/idx_vs_wt\" | LC_ALL=C sort -u > \"$tmp/staged_conflicts\"",
        "  if [ -s \"$tmp/staged_conflicts\" ]; then",
        "    staged_total=$(wc -l < \"$tmp/staged_conflicts\" | tr -d ' ')",
        diverged_exit.as_str(),
        "  fi",
        "fi",
        "GIT_INDEX_FILE=\"$tmp/index\" git -c core.quotePath=false diff --cached --binary --no-color --no-ext-diff \"$head\" > \"$tmp/patch\"",
        "GIT_INDEX_FILE=\"$tmp/index\" git -c core.quotePath=false diff --cached --name-status --no-color --no-ext-diff \"$base\" > \"$tmp/files\"",
        ": > \"$tmp/bundle\"",
        ": > \"$tmp/combined\"",
        ": > \"$tmp/commits\"",
        "if [ \"$head\" != \"$base\" ]; then",
        "  GIT_INDEX_FILE=\"$tmp/index\" git -c core.quotePath=false diff --cached --binary --no-color --no-ext-diff \"$base\" > \"$tmp/combined\"",
        "  if ! { git cat-file -e \"$base^{commit}\" 2>/dev/null && git merge-base --is-ancestor \"$head\" \"$base\"; }; then",
        update_ref_cmd.as_str(),
        bundle_cmd.as_str(),
        "    if git cat-file -e \"$base^{commit}\" 2>/dev/null; then git log --reverse --format='%H%x1f%h%x1f%s%x1f%an%x1f%ae%x1f%aI' \"$base..$head\" > \"$tmp/commits\"; else git log --reverse --format='%H%x1f%h%x1f%s%x1f%an%x1f%ae%x1f%aI' \"$head\" > \"$tmp/commits\"; fi",
        "  fi",
        "fi",
        ": > \"$tmp/pubreq\"",
        "pub_home=\"\"",
        "if [ -n \"${HOME:-}\" ]; then pub_home=\"$HOME/$pub_home_rel\"; fi",
        "pub_src=\"\"",
        "if [ -f \"$pub_tmp\" ] && [ ! -L \"$pub_tmp\" ] && [ -n \"$pub_home\" ] && [ -f \"$pub_home\" ] && [ ! -L \"$pub_home\" ]; then",
        "  if [ \"$pub_home\" -nt \"$pub_tmp\" ]; then pub_src=\"$pub_home\"; else pub_src=\"$pub_tmp\"; fi",
        "elif [ -f \"$pub_tmp\" ] && [ ! -L \"$pub_tmp\" ]; then",
        "  pub_src=\"$pub_tmp\"",
        "elif [ -n \"$pub_home\" ] && [ -f \"$pub_home\" ] && [ ! -L \"$pub_home\" ]; then",
        "  pub_src=\"$pub_home\"",
        "fi",
        "if [ -n \"$pub_src\" ]; then",
        "  pub_size=$(wc -c < \"$pub_src\" | tr -d ' ')",
        pub_cap_check.as_str(),
        "fi",
        "bundle_len=$(wc -c < \"$tmp/bundle\" | tr -d ' ')",
        "patch_len=$(wc -c < \"$tmp/patch\" | tr -d ' ')",
        "combined_len=$(wc -c < \"$tmp/combined\" | tr -d ' ')",
        "files_len=$(wc -c < \"$tmp/files\" | tr -d ' ')",
        "commits_len=$(wc -c < \"$tmp/commits\" | tr -d ' ')",
        "pubreq_len=$(wc -c < \"$tmp/pubreq\" | tr -d ' ')",
        "total_len=$((bundle_len + patch_len + combined_len + files_len + commits_len + pubreq_len))",
        cap_check.as_str(),
        "printf '%s\\n%s\\n%s\\n%s\\n%s\\n%s\\n%s\\n%s\\n%s\\n%s\\n%s\\n' \"$head\" \"$branch\" \"$base_is_ancestor\" \"$has_staged\" \"$has_untracked\" \"$bundle_len\" \"$patch_len\" \"$combined_len\" \"$files_len\" \"$commits_len\" \"$pubreq_len\"",
        "cat \"$tmp/bundle\" \"$tmp/patch\" \"$tmp/combined\" \"$tmp/files\" \"$tmp/commits\" \"$tmp/pubreq\"",
    ]
    .join("\n");

    let out = driver
        .exec(
            instance_name,
            &[
                "sh".to_owned(),
                "-c".to_owned(),
                snapshot_script,
                "patterm-snapshot".to_owned(),
                base_commit.to_owned(),
                pub_tmp,
                pub_home_rel,
            ],
            Some(remote_dir),
            &[],
            None,
            Duration::from_secs(120),
        )
        .await?;
    if out.exit_code != 0 {
        if let Some(diverged) = parse_diverged_staged_index_stderr(out.exit_code, &out.stderr) {
            return Err(anyhow::Error::new(diverged));
        }
        bail!(
            "remote git snapshot failed (exit {}): {}",
            out.exit_code,
            out.stderr_lossy().trim()
        );
    }

    let parsed = parse_snapshot(&out.stdout)?;
    let patch_path = output_dir.join("changes.patch");
    std::fs::write(&patch_path, parsed.patch)
        .with_context(|| format!("failed to write {}", patch_path.display()))?;

    let patch_sha256 = sha256_hex(parsed.patch);

    // When remote_head == base_commit, combined diff is identical to changes.patch;
    // reuse changes.patch to avoid duplicating bytes on the wire and on disk.
    let (combined_patch_path, combined_patch_bytes, combined_patch_sha256) =
        if parsed.head == base_commit {
            (
                patch_path.to_string_lossy().into_owned(),
                parsed.patch.len(),
                patch_sha256.clone(),
            )
        } else {
            let combined_path = output_dir.join("combined.patch");
            std::fs::write(&combined_path, parsed.combined)
                .with_context(|| format!("failed to write {}", combined_path.display()))?;
            (
                combined_path.to_string_lossy().into_owned(),
                parsed.combined.len(),
                sha256_hex(parsed.combined),
            )
        };

    let bundle_path = if !parsed.bundle.is_empty() {
        let p = output_dir.join("commits.bundle");
        std::fs::write(&p, parsed.bundle)
            .with_context(|| format!("failed to write {}", p.display()))?;
        Some(p)
    } else {
        None
    };

    let changed_files: Vec<String> = String::from_utf8_lossy(parsed.files)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();

    let commits = parse_retrieved_commits(parsed.commits);
    let (publish_request, publish_request_error) = parse_publish_request_bytes(parsed.pubreq);

    let clean_apply_verified = if let Some(local_repo) = verify_against_local_repo {
        if parsed.head != base_commit && !parsed.base_is_ancestor {
            false
        } else {
            verify_patch_applies_cleanly(
                local_repo,
                base_commit,
                &patch_path,
                bundle_path.as_deref(),
            )?
        }
    } else {
        false
    };

    let summary = RetrievedGitChanges {
        remote_head: parsed.head,
        remote_branch: parsed.branch,
        base_commit: base_commit.to_owned(),
        base_is_ancestor: parsed.base_is_ancestor,
        patch_path: patch_path.to_string_lossy().into_owned(),
        patch_bytes: parsed.patch.len(),
        patch_sha256,
        combined_patch_path,
        combined_patch_bytes,
        combined_patch_sha256,
        bundle_path: bundle_path.map(|p| p.to_string_lossy().into_owned()),
        bundle_bytes: parsed.bundle.len(),
        commits,
        changed_files,
        clean_apply_verified,
        has_staged_changes: parsed.has_staged,
        has_untracked_files: parsed.has_untracked,
        publish_request,
        publish_request_error,
    };
    let meta_path = output_dir.join("retrieval.json");
    std::fs::write(&meta_path, serde_json::to_vec_pretty(&summary)?)?;
    Ok(summary)
}

fn parse_diverged_staged_index_stderr(
    exit_code: i32,
    stderr: &[u8],
) -> Option<DivergedStagedIndexError> {
    let (expected_sentinel, unmerged) = match exit_code {
        EXIT_STAGED_INDEX_DIVERGED => (SENTINEL_STAGED_INDEX_DIVERGED, false),
        EXIT_UNMERGED_INDEX => (SENTINEL_UNMERGED_INDEX, true),
        _ => return None,
    };
    let text = String::from_utf8_lossy(stderr);
    let mut lines = text.lines();
    let sentinel = lines.find(|line| line.trim() == expected_sentinel)?;
    let _ = sentinel;
    let total_count = lines
        .next()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let paths: Vec<String> = lines
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(20)
        .map(str::to_owned)
        .collect();
    let total_count = total_count.max(paths.len());
    Some(DivergedStagedIndexError {
        paths,
        total_count,
        unmerged,
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn parse_retrieved_commits(raw: &[u8]) -> Vec<RetrievedCommit> {
    let text = String::from_utf8_lossy(raw);
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split('\x1f');
        let Some(sha) = parts.next().filter(|s| validate_commit_sha(s).is_ok()) else {
            continue;
        };
        let short_sha = parts.next().unwrap_or(&sha[..sha.len().min(7)]).to_owned();
        let subject = parts.next().unwrap_or("").to_owned();
        let author_name = parts.next().unwrap_or("").to_owned();
        let author_email = parts.next().unwrap_or("").to_owned();
        let authored_at = parts.next().unwrap_or("").to_owned();
        out.push(RetrievedCommit {
            sha: sha.to_owned(),
            short_sha,
            subject,
            author_name,
            author_email,
            authored_at,
        });
    }
    out
}

/// Validates raw bytes read from an outside-checkout publish-request file.
/// Never fails code retrieval: malformed or unsafe requests return `(None, Some(err))`.
pub fn parse_publish_request_bytes(raw: &[u8]) -> (Option<AgentGitPublishRequest>, Option<String>) {
    if raw.is_empty() {
        return (None, None);
    }
    if let Ok(text) = std::str::from_utf8(raw)
        && let Some(size) = text.strip_prefix("__PATTERM_PUBREQ_TOO_LARGE__:")
    {
        return (
            None,
            Some(format!(
                "publish request exceeded {MAX_PUBLISH_REQUEST_BYTES} byte limit ({size} bytes)"
            )),
        );
    }
    if raw.len() > MAX_PUBLISH_REQUEST_BYTES {
        return (
            None,
            Some(format!(
                "publish request exceeded {MAX_PUBLISH_REQUEST_BYTES} byte limit ({} bytes)",
                raw.len()
            )),
        );
    }
    let parsed: AgentGitPublishRequest = match serde_json::from_slice(raw) {
        Ok(req) => req,
        Err(err) => {
            return (None, Some(format!("invalid publish request JSON: {err}")));
        }
    };
    match validate_publish_request(parsed) {
        Ok(valid) => (Some(valid), None),
        Err(err) => (None, Some(err.to_string())),
    }
}

fn validate_publish_request(mut req: AgentGitPublishRequest) -> Result<AgentGitPublishRequest> {
    if req.version != 1 {
        bail!("unsupported publish request version {}", req.version);
    }
    if let Some(title) = req.title.take() {
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            if trimmed.len() > MAX_PUBLISH_TITLE_LEN {
                bail!("publish request title exceeds {MAX_PUBLISH_TITLE_LEN} bytes");
            }
            if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
                bail!("publish request title must be a single line without control characters");
            }
            req.title = Some(trimmed.to_owned());
        }
    }
    if let Some(body) = req.body.take() {
        if body.len() > MAX_PUBLISH_BODY_LEN {
            bail!("publish request body exceeds {MAX_PUBLISH_BODY_LEN} bytes");
        }
        if body.bytes().any(|b| b == 0) {
            bail!("publish request body contains NUL bytes");
        }
        if !body.trim().is_empty() {
            req.body = Some(body);
        }
    }
    if let Some(summary) = req.summary.take() {
        let trimmed = summary.trim();
        if !trimmed.is_empty() {
            if trimmed.len() > MAX_PUBLISH_SUMMARY_LEN {
                bail!("publish request summary exceeds {MAX_PUBLISH_SUMMARY_LEN} bytes");
            }
            if trimmed.bytes().any(|b| b == 0) {
                bail!("publish request summary contains NUL bytes");
            }
            req.summary = Some(trimmed.to_owned());
        }
    }
    if let Some(base) = req.base_branch.take() {
        let trimmed = base.trim();
        if !trimmed.is_empty() {
            validate_safe_base_branch(trimmed)?;
            req.base_branch = Some(trimmed.to_owned());
        }
    }
    if let Some(commit) = req.commit.take() {
        let trimmed = commit.trim();
        if !trimmed.is_empty() {
            validate_commit_sha(trimmed)?;
            req.commit = Some(trimmed.to_owned());
        }
    }
    if let Some(at) = req.requested_at.take() {
        let trimmed = at.trim();
        if !trimmed.is_empty() {
            if trimmed.len() > 64 || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
                bail!("invalid publish request requestedAt timestamp");
            }
            req.requested_at = Some(trimmed.to_owned());
        }
    }
    Ok(req)
}

fn validate_safe_base_branch(branch: &str) -> Result<()> {
    if branch.is_empty()
        || branch.len() > 128
        || branch.starts_with('-')
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.starts_with('.')
        || branch.ends_with('.')
        || branch.ends_with(".lock")
        || branch.contains("..")
        || branch.contains("//")
        || branch.contains("@{")
        || branch.contains('\\')
        || branch
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'~' | b'^' | b':' | b'?' | b'*' | b'['))
    {
        bail!("unsafe base branch name '{branch}' in publish request");
    }
    Ok(())
}

/// Exports files from a zero-git empty remote workspace as a bounded `tar.gz`
/// archive (default cap 16 MiB) without requiring `git` inside the Sprite.
pub async fn retrieve_empty_workspace(
    driver: &dyn SandboxDriver,
    instance_name: &str,
    remote_dir: &str,
    output_dir: &Path,
    max_bytes: Option<usize>,
) -> Result<RetrievedEmptyArchive> {
    validate_remote_dir(remote_dir)?;
    let cap = max_bytes.unwrap_or(DEFAULT_EMPTY_EXPORT_MAX_BYTES);
    if cap == 0 {
        bail!("empty workspace export max_bytes must be greater than 0");
    }
    if cap > MAX_EXEC_OUTPUT_BYTES {
        bail!(
            "empty workspace export max_bytes ({cap}) exceeds maximum stream limit ({MAX_EXEC_OUTPUT_BYTES})"
        );
    }
    std::fs::create_dir_all(output_dir)
        .with_context(|| format!("failed to create {}", output_dir.display()))?;

    let list_script = r#"
set -eu
find . \
  \( -name .git -o -name node_modules -o -name target -o -name .venv \) -prune -o \
  -type f -print | LC_ALL=C sort | sed 's|^\./||'
"#;
    let listed = driver
        .exec(
            instance_name,
            &["sh".to_owned()],
            Some(remote_dir),
            &[],
            Some(list_script.as_bytes()),
            Duration::from_secs(30),
        )
        .await?;
    if listed.exit_code != 0 {
        bail!(
            "empty workspace file listing failed (exit {}): {}",
            listed.exit_code,
            listed.stderr_lossy().trim()
        );
    }
    let files: Vec<String> = listed
        .stdout_lossy()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();

    let tar_cmd = format!(
        "set -eu; tmp=$(mktemp); trap 'rm -f \"$tmp\"' EXIT; \
         tar --exclude='.git' --exclude='node_modules' --exclude='target' --exclude='.venv' \
             -czf \"$tmp\" -C {} .; \
         size=$(wc -c < \"$tmp\" | tr -d ' '); \
         if [ \"$size\" -gt {cap} ]; then \
           echo \"archive exceeds {cap} byte cap ($size bytes)\" >&2; exit 2; \
         fi; \
         cat \"$tmp\"",
        shell_quote(remote_dir)
    );
    let out = driver
        .exec(
            instance_name,
            &["sh".to_owned(), "-c".to_owned(), tar_cmd],
            None,
            &[],
            None,
            Duration::from_secs(90),
        )
        .await?;
    if out.exit_code != 0 {
        bail!(
            "empty workspace archive export failed (exit {}): {}",
            out.exit_code,
            out.stderr_lossy().trim()
        );
    }
    if out.stdout.len() > cap {
        bail!(
            "empty workspace archive exceeded {cap} byte cap ({} bytes)",
            out.stdout.len()
        );
    }

    let archive_path = output_dir.join("workspace-files.tar.gz");
    std::fs::write(&archive_path, &out.stdout)
        .with_context(|| format!("failed to write {}", archive_path.display()))?;
    let archive_sha256 = sha256_hex(&out.stdout);

    let summary = RetrievedEmptyArchive {
        archive_path: archive_path.to_string_lossy().into_owned(),
        archive_bytes: out.stdout.len(),
        archive_sha256,
        files,
    };
    let meta_path = output_dir.join("retrieval.json");
    std::fs::write(&meta_path, serde_json::to_vec_pretty(&summary)?)?;
    Ok(summary)
}

/// Unified workspace retrieval dispatching between committed Git recovery and
/// zero-git empty archive export based on `base_commit`.
pub async fn retrieve_workspace(
    driver: &dyn SandboxDriver,
    instance_name: &str,
    remote_dir: &str,
    base_commit: Option<&str>,
    output_dir: &Path,
    verify_against_local_repo: Option<&Path>,
    empty_max_bytes: Option<usize>,
) -> Result<RetrievedWorkspace> {
    match base_commit {
        Some(base) => Ok(RetrievedWorkspace::Git(
            retrieve_git_changes(
                driver,
                instance_name,
                remote_dir,
                base,
                output_dir,
                verify_against_local_repo,
            )
            .await?,
        )),
        None => Ok(RetrievedWorkspace::Empty(
            retrieve_empty_workspace(
                driver,
                instance_name,
                remote_dir,
                output_dir,
                empty_max_bytes,
            )
            .await?,
        )),
    }
}

fn verify_patch_applies_cleanly(
    local_repo: &Path,
    base_commit: &str,
    patch_path: &Path,
    bundle_path: Option<&Path>,
) -> Result<bool> {
    ensure_not_shallow_repo(local_repo)?;
    let tmp = tempfile::tempdir().context("failed to create verification checkout dir")?;
    let verify_dir = tmp.path().join("checkout");
    std::fs::create_dir_all(&verify_dir)?;
    let _ = run_local_git(&verify_dir, &["init", "-q"])?;
    let local_str = local_repo.to_string_lossy().into_owned();
    let _ = run_local_git(&verify_dir, &["fetch", "-q", &local_str, base_commit])?;
    let _ = run_local_git(&verify_dir, &["checkout", "-q", "--detach", base_commit])?;
    if let Some(bundle) = bundle_path {
        let bundle_str = bundle.to_string_lossy().into_owned();
        let _ = run_local_git(
            &verify_dir,
            &["fetch", "-q", &bundle_str, SNAPSHOT_BUNDLE_REF],
        )?;
        let _ = run_local_git(
            &verify_dir,
            &["merge-base", "--is-ancestor", base_commit, "FETCH_HEAD"],
        )?;
        let _ = run_local_git(&verify_dir, &["checkout", "-q", "--detach", "FETCH_HEAD"])?;
    }
    if std::fs::metadata(patch_path)?.len() > 0 {
        let patch_str = patch_path.to_string_lossy().into_owned();
        let _ = run_local_git(&verify_dir, &["apply", "--check", &patch_str])?;
    }
    Ok(true)
}

struct ParsedSnapshot<'a> {
    head: String,
    branch: String,
    base_is_ancestor: bool,
    has_staged: bool,
    has_untracked: bool,
    bundle: &'a [u8],
    patch: &'a [u8],
    combined: &'a [u8],
    files: &'a [u8],
    commits: &'a [u8],
    pubreq: &'a [u8],
}

fn parse_snapshot(data: &[u8]) -> Result<ParsedSnapshot<'_>> {
    let mut lines = Vec::with_capacity(11);
    let mut offset = 0usize;
    for _ in 0..11 {
        let Some(rel) = data[offset..].iter().position(|&b| b == b'\n') else {
            bail!("incomplete snapshot header from remote sprite");
        };
        let line = std::str::from_utf8(&data[offset..offset + rel])
            .context("invalid UTF-8 in snapshot header")?
            .to_owned();
        lines.push(line);
        offset += rel + 1;
    }
    let head = lines[0].clone();
    let branch = lines[1].clone();
    validate_commit_sha(&head)?;
    let base_is_ancestor = lines[2] == "1";
    let has_staged = lines[3] == "1";
    let has_untracked = lines[4] == "1";
    let bundle_len: usize = lines[5].parse().context("invalid bundle byte length")?;
    let patch_len: usize = lines[6].parse().context("invalid patch byte length")?;
    let combined_len: usize = lines[7]
        .parse()
        .context("invalid combined patch byte length")?;
    let files_len: usize = lines[8].parse().context("invalid files byte length")?;
    let commits_len: usize = lines[9].parse().context("invalid commits byte length")?;
    let pubreq_len: usize = lines[10]
        .parse()
        .context("invalid publish request byte length")?;

    let expected_end = offset
        .checked_add(bundle_len)
        .and_then(|v| v.checked_add(patch_len))
        .and_then(|v| v.checked_add(combined_len))
        .and_then(|v| v.checked_add(files_len))
        .and_then(|v| v.checked_add(commits_len))
        .and_then(|v| v.checked_add(pubreq_len))
        .ok_or_else(|| anyhow!("snapshot byte length overflow"))?;
    if expected_end != data.len() {
        bail!(
            "snapshot payload length mismatch: expected {} bytes, got {}",
            expected_end,
            data.len()
        );
    }

    let bundle_start = offset;
    let patch_start = bundle_start + bundle_len;
    let combined_start = patch_start + patch_len;
    let files_start = combined_start + combined_len;
    let commits_start = files_start + files_len;
    let pubreq_start = commits_start + commits_len;

    Ok(ParsedSnapshot {
        head,
        branch,
        base_is_ancestor,
        has_staged,
        has_untracked,
        bundle: &data[bundle_start..patch_start],
        patch: &data[patch_start..combined_start],
        combined: &data[combined_start..files_start],
        files: &data[files_start..commits_start],
        commits: &data[commits_start..pubreq_start],
        pubreq: &data[pubreq_start..expected_end],
    })
}

fn run_local_git(repo: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args(args);
    for key in STRIPPED_SANDBOX_ENV_VARS {
        cmd.env_remove(key);
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to spawn git {:?} in {}", args, repo.display()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("git child missing stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("git child missing stderr"))?;

    let out_handle =
        std::thread::spawn(move || read_bounded_pipe(stdout, MAX_LOCAL_GIT_OUTPUT_BYTES));
    let err_handle =
        std::thread::spawn(move || read_bounded_pipe(stderr, MAX_LOCAL_GIT_OUTPUT_BYTES));

    let status = child
        .wait()
        .with_context(|| format!("failed waiting for git {:?} in {}", args, repo.display()))?;
    let (stdout_bytes, stdout_truncated) = out_handle
        .join()
        .map_err(|_| anyhow!("git stdout reader panicked"))??;
    let (stderr_bytes, _stderr_truncated) = err_handle
        .join()
        .map_err(|_| anyhow!("git stderr reader panicked"))??;

    if !status.success() {
        let stderr_text = String::from_utf8_lossy(&stderr_bytes);
        bail!("git {:?} failed ({}): {}", args, status, stderr_text.trim());
    }
    if stdout_truncated {
        bail!(
            "git {:?} output exceeded {} byte limit",
            args,
            MAX_LOCAL_GIT_OUTPUT_BYTES
        );
    }
    Ok(String::from_utf8_lossy(&stdout_bytes).trim().to_owned())
}

fn read_bounded_pipe<R: std::io::Read>(mut reader: R, limit: usize) -> Result<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    let mut truncated = false;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if out.len() < limit {
            let space = limit - out.len();
            let take = n.min(space);
            out.extend_from_slice(&buf[..take]);
            if take < n {
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    Ok((out, truncated))
}

fn validate_remote_dir(remote_dir: &str) -> Result<()> {
    let trimmed = remote_dir.trim();
    if trimmed.is_empty() || !trimmed.starts_with('/') {
        bail!("remote_dir '{remote_dir}' must be an absolute path");
    }
    if trimmed == "/" || trimmed.contains('\0') || trimmed.split('/').any(|seg| seg == "..") {
        bail!("remote_dir '{remote_dir}' is unsafe");
    }
    Ok(())
}

fn validate_commit_sha(sha: &str) -> Result<()> {
    let valid = (40..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit());
    if !valid {
        bail!("invalid git commit SHA '{sha}'");
    }
    Ok(())
}

pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}
