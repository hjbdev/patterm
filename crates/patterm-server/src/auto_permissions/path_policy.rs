//! Shared permission path checks used by both `ParentRequests` and
//! `AutoPermissions` (extracted from `agents::requests`).

use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use patterm_protocol::conversation::Permission;
use regex::Regex;

const PROJECT_SKILL_PREFIXES: [&str; 4] = [
    ".claude/skills/",
    ".codex/skills/",
    ".agents/skills/",
    ".gemini/skills/",
];

static SENSITIVE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:\.env(?:$|[.-])|\.ssh$|\.aws$|\.git$|\.gnupg$|\.npmrc$|\.netrc$|\.pypirc$|\.docker$|\.kube$|\.codex$|\.claude$|\.gemini$|auth\.json$|id_(?:rsa|ed25519|ecdsa|dsa)(?:$|\.)|\.?(?:secrets?|credentials?)(?:$|[._-]))").ok()
});
static SENSITIVE_EXTENSION: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\.(?:pem|key|p12|pfx|kdbx)$").ok());

/// Returns true if any path segment matches a sensitive file or directory
/// (such as `.env`, `.ssh`, `.git`, `id_rsa`, `auth.json`, `*.pem`, `*.key`).
pub fn sensitive_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    normalized
        .split('/')
        .filter(|segment| !segment.is_empty())
        .any(|component| {
            SENSITIVE
                .as_ref()
                .is_none_or(|pattern| pattern.is_match(component))
                || SENSITIVE_EXTENSION
                    .as_ref()
                    .is_none_or(|pattern| pattern.is_match(component))
        })
}

/// Allowed read roots: the session's workspace (`cwd`) plus standard agent
/// skill directories under `$HOME`. Each entry is `(canonical, logical, is_workspace)`.
pub fn allowed_read_roots(cwd: &str, home: Option<&Path>) -> Option<Vec<(PathBuf, PathBuf, bool)>> {
    let logical_cwd = resolve(Path::new("/"), Path::new(cwd));
    let canonical_cwd = patterm_platform::fs::canonicalize(&logical_cwd).ok()?;
    let mut roots = vec![(canonical_cwd, logical_cwd, true)];
    if let Some(home) = home {
        for candidate in [
            home.join(".config/opencode/skills"),
            home.join(".claude/skills"),
            home.join(".codex/skills"),
            home.join(".agents/skills"),
            home.join(".gemini/config/skills"),
            home.join(".gemini/antigravity-cli/builtin/skills"),
        ] {
            if let Ok(canonical) = patterm_platform::fs::canonicalize(&candidate) {
                roots.push((canonical, resolve(Path::new("/"), &candidate), false));
            }
        }
    }
    Some(roots)
}

/// Whether `target` lies inside `root` without crossing any sensitive path
/// segment (allowing project skill subdirectories when `workspace` is true).
pub fn inside_non_sensitive(root: &Path, target: &Path, workspace: bool) -> bool {
    let Ok(relative) = target.strip_prefix(root) else {
        return false;
    };
    let relative = patterm_platform::path::slashed(relative);
    if relative.is_empty() {
        return false;
    }
    let relative = if workspace {
        PROJECT_SKILL_PREFIXES
            .iter()
            .find_map(|prefix| relative.strip_prefix(prefix))
            .unwrap_or(&relative)
    } else {
        &relative
    };
    !sensitive_path(relative)
}

/// Whether a permission is a single-file read of one ordinary (non-sensitive)
/// file inside `cwd` or a known skills directory.
pub fn can_approve_read(cwd: &str, permission: &Permission) -> bool {
    let [resource] = permission.resources.as_slice() else {
        return false;
    };
    if permission.once != Some(true)
        || permission.tool_kind.as_deref() != Some("read")
        || permission.command.is_some()
        || permission.patch.is_some()
        || permission.plan.is_some()
        || resource.encode_utf16().count() > 1_000
        || cwd.encode_utf16().count() > 1_000
    {
        return false;
    }
    let home = std::env::home_dir();
    let Some(roots) = allowed_read_roots(cwd, home.as_deref()) else {
        return false;
    };
    let logical_cwd = resolve(Path::new("/"), Path::new(cwd));
    let requested = resolve(&logical_cwd, &expand_home(resource, home.as_deref()));
    let Ok(file) = patterm_platform::fs::canonicalize(&requested) else {
        return false;
    };
    if !std::fs::metadata(&file).is_ok_and(|metadata| metadata.is_file()) {
        return false;
    }
    let resolved = roots
        .iter()
        .any(|(canonical, _, workspace)| inside_non_sensitive(canonical, &file, *workspace));
    let named = roots.iter().any(|(canonical, logical, workspace)| {
        inside_non_sensitive(logical, &requested, *workspace)
            || inside_non_sensitive(canonical, &requested, *workspace)
    });
    resolved && named
}

/// Returns true if `target` writes outside the session's workspace (`cwd`),
/// any linked `worktrees`, and `/tmp`.
pub fn writes_outside_workspace(cwd: &str, worktrees: &[String], target: &str) -> bool {
    let target = target.trim();
    if target.is_empty() {
        return false;
    }
    let home = std::env::home_dir();
    let logical_cwd = resolve(Path::new("/"), Path::new(cwd));
    let requested = resolve(&logical_cwd, &expand_home(target, home.as_deref()));

    let mut allowed: Vec<PathBuf> = Vec::new();
    allowed.push(logical_cwd.clone());
    if let Ok(canonical) = patterm_platform::fs::canonicalize(&logical_cwd) {
        allowed.push(canonical);
    }
    for wt in worktrees {
        let logical = resolve(Path::new("/"), Path::new(wt));
        if let Ok(canonical) = patterm_platform::fs::canonicalize(&logical) {
            allowed.push(canonical);
        }
        allowed.push(logical);
    }
    let tmp = PathBuf::from("/tmp");
    if let Ok(canonical_tmp) = patterm_platform::fs::canonicalize(&tmp) {
        allowed.push(canonical_tmp);
    }
    allowed.push(tmp);
    let temp_dir = std::env::temp_dir();
    if let Ok(canonical_temp) = patterm_platform::fs::canonicalize(&temp_dir) {
        allowed.push(canonical_temp);
    }
    allowed.push(resolve(Path::new("/"), &temp_dir));

    // Resolve the deepest existing ancestor to catch symlink escapes even for
    // newly created files.
    let canonical_target = canonicalize_or_ancestor(&requested);
    let logical_ok = allowed.iter().any(|root| requested.starts_with(root));
    let canonical_ok = canonical_target
        .as_ref()
        .is_some_and(|path| allowed.iter().any(|root| path.starts_with(root)));
    !(logical_ok && canonical_ok)
}

fn canonicalize_or_ancestor(path: &Path) -> Option<PathBuf> {
    if let Ok(canonical) = patterm_platform::fs::canonicalize(path) {
        return Some(canonical);
    }
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path;
    while let Some(name) = cursor.file_name() {
        suffix.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            break;
        };
        if let Ok(mut canonical_parent) = patterm_platform::fs::canonicalize(parent) {
            for part in suffix.into_iter().rev() {
                canonical_parent.push(part);
            }
            return Some(canonical_parent);
        }
        cursor = parent;
    }
    None
}

pub fn expand_home(resource: &str, home: Option<&Path>) -> PathBuf {
    if let Some(home) = home {
        if resource == "~" {
            return home.to_owned();
        }
        if let Some(rest) = resource
            .strip_prefix('~')
            .and_then(|rest| rest.strip_prefix(std::path::is_separator))
        {
            return home.join(rest);
        }
    }
    PathBuf::from(resource)
}

/// `path.resolve(base, target)`: absolute and without `.` or `..`, with
/// symlinks left alone.
pub fn resolve(base: &Path, target: &Path) -> PathBuf {
    let joined = if target.is_absolute() {
        target.to_owned()
    } else {
        base.join(target)
    };
    let mut out = PathBuf::from("/");
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_path_catches_credentials_and_allows_ordinary_code() {
        assert!(sensitive_path(".env"));
        assert!(sensitive_path("sub/.env.local"));
        assert!(sensitive_path("/home/user/.ssh/id_ed25519"));
        assert!(sensitive_path("certs/server.pem"));
        assert!(sensitive_path(".git/config"));
        assert!(sensitive_path("config/secrets.yaml"));
        assert!(!sensitive_path("src/main.rs"));
        assert!(!sensitive_path("crates/patterm-server/src/app.rs"));
    }

    #[test]
    fn writes_outside_workspace_allows_cwd_worktrees_and_tmp_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cwd = dir.path().to_string_lossy().to_string();
        assert!(!writes_outside_workspace(&cwd, &[], "src/new_file.rs"));
        assert!(!writes_outside_workspace(&cwd, &[], "/tmp/build-out.txt"));
        assert!(writes_outside_workspace(&cwd, &[], "/etc/hosts"));
        assert!(writes_outside_workspace(&cwd, &[], "../../etc/passwd"));
    }
}
