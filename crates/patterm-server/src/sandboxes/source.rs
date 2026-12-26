//! Precondition checks for sandbox source directories: supports an empty
//! directory or a Git repository with at least one commit (`HEAD`), never
//! transferring uncommitted edits, untracked files, or `.git/config`.

use std::path::Path;
use std::process::Command;

use patterm_protocol::sandboxes::{PROVIDER_LABEL, SandboxEligibility, SandboxSourceKind};

use crate::database::Database;
use crate::error::{AppError, AppResult};

/// Resolves the target project/worktree directory and checks sandbox source
/// eligibility without blocking the Tokio runtime.
pub async fn check_project_eligibility(
    db: &Database,
    project_id: &str,
    worktree_id: Option<&str>,
) -> AppResult<(String, SandboxEligibility)> {
    let dir = resolve_source_dir(db, project_id, worktree_id).await?;
    if !patterm_sandbox::SANDBOX_HOST_SUPPORTED {
        return Ok((
            dir,
            ineligible(format!(
                "{PROVIDER_LABEL} sandboxes are not supported on this platform yet."
            )),
        ));
    }
    let dir_clone = dir.clone();
    let eligibility = tokio::task::spawn_blocking(move || inspect_directory(Path::new(&dir_clone)))
        .await
        .map_err(AppError::internal)?;
    Ok((dir, eligibility))
}

async fn resolve_source_dir(
    db: &Database,
    project_id: &str,
    worktree_id: Option<&str>,
) -> AppResult<String> {
    if let Some(worktree_id) = worktree_id.filter(|id| !id.trim().is_empty()) {
        let path: Option<String> = sqlx::query_scalar(
            "select worktree_path from worktrees where id = ? and project_id = ?",
        )
        .bind(worktree_id)
        .bind(project_id)
        .fetch_optional(db.read())
        .await?;
        return path.ok_or_else(|| AppError::refused(format!("unknown worktree: {worktree_id}")));
    }
    let path: Option<String> = sqlx::query_scalar("select path from projects where id = ?")
        .bind(project_id)
        .fetch_optional(db.read())
        .await?;
    path.ok_or_else(|| AppError::refused(format!("unknown project: {project_id}")))
}

/// Inspects a local directory to determine whether it can seed a sandbox:
/// - Empty directory (`SandboxSourceKind::Empty`)
/// - Git repository/worktree with a valid committed `HEAD` (`SandboxSourceKind::GitBundle`)
/// - Anything else (missing, non-directory, unborn Git repo, non-empty non-Git dir) is ineligible.
pub fn inspect_directory(path: &Path) -> SandboxEligibility {
    if !path.exists() {
        return ineligible("Project directory does not exist on this host.");
    }
    if !path.is_dir() {
        return ineligible("Project path is not a directory.");
    }
    let is_empty = match std::fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_none(),
        Err(error) => {
            return ineligible(format!("Could not read project directory: {error}"));
        }
    };
    if is_empty {
        return SandboxEligibility {
            eligible: true,
            source_kind: Some(SandboxSourceKind::Empty),
            base_commit: None,
            reason: None,
        };
    }

    // Check if the directory itself is a Git worktree/repo root (or inside one
    // with .git present at the root). We require the target directory to be a
    // Git worktree top-level so we never accidentally bundle an unrelated parent
    // repository.
    let toplevel = run_git(path, &["rev-parse", "--show-toplevel"]);
    let canonical_dir = path.canonicalize().ok();
    let is_git_root = match (&toplevel, &canonical_dir) {
        (Ok(top), Some(dir)) => Path::new(top).canonicalize().ok().as_ref() == Some(dir),
        _ => path.join(".git").exists(),
    };
    if !is_git_root {
        return ineligible(format!(
            "Folder must be empty or a Git repository with at least one commit to launch a {PROVIDER_LABEL} sandbox."
        ));
    }

    if run_git(path, &["rev-parse", "--is-shallow-repository"])
        .is_ok_and(|value| value.eq_ignore_ascii_case("true"))
    {
        return ineligible(format!(
            "Shallow Git repository cannot be bundled for a {PROVIDER_LABEL} sandbox. Fetch full history first (for example, `git fetch --unshallow`) or use an empty folder."
        ));
    }

    match run_git(path, &["rev-parse", "--verify", "HEAD^{commit}"]) {
        Ok(sha) if is_valid_commit_sha(&sha) => SandboxEligibility {
            eligible: true,
            source_kind: Some(SandboxSourceKind::GitBundle),
            base_commit: Some(sha),
            reason: None,
        },
        _ => ineligible(format!(
            "Git repository has no commits yet. Make an initial commit or use an empty folder to launch a {PROVIDER_LABEL} sandbox."
        )),
    }
}

fn ineligible(reason: impl Into<String>) -> SandboxEligibility {
    SandboxEligibility {
        eligible: false,
        source_kind: None,
        base_commit: None,
        reason: Some(reason.into()),
    }
}

fn run_git(dir: &Path, args: &[&str]) -> Result<String, ()> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|_| ())?;
    if !output.status.success() {
        return Err(());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn is_valid_commit_sha(sha: &str) -> bool {
    (sha.len() == 40 || sha.len() == 64) && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eligibility_classifies_empty_non_git_unborn_shallow_and_committed_repos() {
        let root = tempfile::tempdir().expect("tempdir");

        // Empty folder -> eligible Empty.
        let empty = root.path().join("empty");
        std::fs::create_dir_all(&empty).expect("mkdir empty");
        let res = inspect_directory(&empty);
        assert!(res.eligible);
        assert_eq!(res.source_kind, Some(SandboxSourceKind::Empty));
        assert!(res.base_commit.is_none());

        // Non-empty non-git folder -> refused.
        let non_git = root.path().join("non-git");
        std::fs::create_dir_all(&non_git).expect("mkdir non-git");
        std::fs::write(non_git.join("file.txt"), "hello").expect("write");
        let res = inspect_directory(&non_git);
        assert!(!res.eligible);
        assert!(res.reason.is_some());

        // Unborn git repo (0 commits) -> refused.
        let unborn = root.path().join("unborn");
        std::fs::create_dir_all(&unborn).expect("mkdir unborn");
        run_git(&unborn, &["init", "-q"]).expect("git init");
        let res = inspect_directory(&unborn);
        assert!(!res.eligible);
        assert!(res.reason.as_deref().unwrap_or("").contains("no commits"));

        // Committed full git repo -> eligible GitBundle with HEAD SHA.
        let full = root.path().join("full");
        std::fs::create_dir_all(&full).expect("mkdir full");
        run_git(&full, &["init", "-q"]).expect("git init");
        run_git(&full, &["config", "user.name", "Test"]).expect("user.name");
        run_git(&full, &["config", "user.email", "test@example.com"]).expect("user.email");
        std::fs::write(full.join("README.md"), "v1\n").expect("write");
        run_git(&full, &["add", "README.md"]).expect("git add");
        run_git(&full, &["commit", "-q", "-m", "first"]).expect("git commit 1");
        std::fs::write(full.join("README.md"), "v2\n").expect("write");
        run_git(&full, &["commit", "-q", "-am", "second"]).expect("git commit 2");
        let res = inspect_directory(&full);
        assert!(res.eligible);
        assert_eq!(res.source_kind, Some(SandboxSourceKind::GitBundle));
        assert!(res.base_commit.as_deref().is_some_and(is_valid_commit_sha));

        // Shallow depth-1 clone -> refused with "Fetch full history first".
        let shallow = root.path().join("shallow");
        let url = format!("file://{}", full.display());
        run_git(
            root.path(),
            &["clone", "-q", "--depth", "1", &url, "shallow"],
        )
        .expect("git shallow clone");
        let res = inspect_directory(&shallow);
        assert!(!res.eligible);
        assert!(
            res.reason
                .as_deref()
                .unwrap_or("")
                .contains("Fetch full history first"),
            "unexpected shallow reason: {:?}",
            res.reason
        );
    }
}
