//! A worktree's changes: everything on its branch since it split from the
//! default branch (committed, staged, unstaged and untracked), or everything
//! since `HEAD`, and one changed file's old and new contents.
//!
//! The UI polls these while agents commit, stage and edit in the same
//! worktree, so reads never take `index.lock`, overlapping reads share one
//! computation, and the split point and untracked line counts are cached
//! until what they depend on changes.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use futures_util::StreamExt as _;
use patterm_protocol::diffs::{
    DiffBase, DiffFile, DiffFileContents, DiffFileStatus, DiffScope, DiffSummary, DiffTotals,
};
use patterm_protocol::worktrees::Worktree;
use regex::Regex;
use tokio::io::AsyncReadExt as _;
use tokio::sync::OnceCell;

use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::git::{self, GitError};
use crate::worktrees;

const GIT_READ: [&str; 3] = ["--no-optional-locks", "-c", "core.quotepath=off"];
const SUMMARY_TTL: Duration = Duration::from_secs(2);
const BRANCH_BASE_TTL: Duration = Duration::from_secs(10);
const MAX_LOADED: usize = 64;
const MAX_BRANCH_BASES: usize = 64;
const MAX_UNTRACKED_CACHED: usize = 2_000;
const UNTRACKED_LIMIT: usize = 500;
const READ_CONCURRENCY: usize = 16;
const MAX_TEXT_BYTES: usize = 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8000;
const GITLINK_MODE: &str = "160000";
const EMPTY_TREE_SHA1: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const EMPTY_TREE_SHA256: &str = "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321";

#[derive(Debug, Default)]
pub struct Diffs {
    loaded: Mutex<HashMap<(String, DiffScope), Arc<Slot>>>,
    /// The split point per repository root, while its head and the default
    /// branch's refs stay put.
    branch_bases: Mutex<HashMap<String, CachedBase>>,
    common_dirs: Mutex<HashMap<String, PathBuf>>,
    /// Untracked files' line counts, by path and version.
    untracked: Mutex<HashMap<PathBuf, (String, Untracked)>>,
}

#[derive(Debug, Default)]
struct Slot {
    diff: OnceCell<Arc<Loaded>>,
    done_at: Mutex<Option<Instant>>,
}

#[derive(Debug)]
struct Loaded {
    summary: DiffSummary,
    root: PathBuf,
    tracked: HashMap<String, TrackedChange>,
}

#[derive(Clone, Debug)]
struct CachedBase {
    head: String,
    remote_default: Option<String>,
    fingerprint: String,
    base: DiffBase,
    expires_at: Instant,
}

#[derive(Clone, Debug)]
struct TrackedChange {
    path: String,
    previous_path: Option<String>,
    status: DiffFileStatus,
    old_mode: String,
    new_mode: String,
    old_object: String,
    new_object: String,
    additions: u64,
    deletions: u64,
    binary: bool,
}

#[derive(Clone, Copy, Debug)]
struct Untracked {
    additions: u64,
    binary: bool,
}

/// One side of a changed file.
enum Side {
    Missing,
    Text(String),
    Binary,
    TooLarge,
}

impl Diffs {
    pub async fn current(
        &self,
        db: &Database,
        worktree_id: &str,
        scope: DiffScope,
    ) -> AppResult<DiffSummary> {
        Ok(self.load(db, worktree_id, scope).await?.summary.clone())
    }

    pub async fn file(
        &self,
        db: &Database,
        worktree_id: &str,
        scope: DiffScope,
        path: &str,
    ) -> AppResult<DiffFileContents> {
        let path = relative_path(path)?;
        let loaded = self.load(db, worktree_id, scope).await?;
        let scope_name = match scope {
            DiffScope::Branch => "branch",
            DiffScope::Uncommitted => "uncommitted",
        };
        let file = loaded
            .summary
            .files
            .iter()
            .find(|file| file.path == path)
            .ok_or_else(|| {
                refused(format!(
                    "{path} is not a changed file in this worktree's {scope_name} diff"
                ))
            })?;
        let mut contents = DiffFileContents {
            path: file.path.clone(),
            previous_path: file.previous_path.clone(),
            status: file.status,
            binary: file.binary,
            too_large: false,
            old_contents: None,
            new_contents: None,
        };
        if file.binary {
            return Ok(contents);
        }
        let change = (!file.untracked)
            .then(|| loaded.tracked.get(&file.path))
            .flatten();
        let before = async {
            match change {
                Some(change) if file.status != DiffFileStatus::Added => {
                    base_side(&loaded.root, change).await
                }
                _ => Ok(Side::Missing),
            }
        };
        let after = async {
            if file.status == DiffFileStatus::Deleted {
                Ok(Side::Missing)
            } else {
                working_tree_side(&loaded.root, &file.path, change).await
            }
        };
        let (before, after) = tokio::try_join!(before, after)?;
        match (&before, &after) {
            (Side::TooLarge, _) | (_, Side::TooLarge) => contents.too_large = true,
            (Side::Binary, _) | (_, Side::Binary) => contents.binary = true,
            _ => {
                let before = side_text(before);
                let mut after = side_text(after);
                // A CRLF checkout of an LF blob differs on every line byte
                // for byte, but Git compares the file after converting it.
                if let (Some(old), Some(new)) = (&before, &after)
                    && !old.contains('\r')
                    && new.contains("\r\n")
                    && converts_line_endings(&loaded.root, &file.path).await
                {
                    after = Some(new.replace("\r\n", "\n"));
                }
                contents.old_contents = before;
                contents.new_contents = after;
            }
        }
        Ok(contents)
    }

    async fn load(
        &self,
        db: &Database,
        worktree_id: &str,
        scope: DiffScope,
    ) -> AppResult<Arc<Loaded>> {
        let worktree = worktrees::find(db, worktree_id).await?;
        let key = (worktree.id.clone(), scope);
        let slot = {
            let mut loaded = lock(&self.loaded);
            let now = Instant::now();
            loaded.retain(|_, slot| {
                lock(&slot.done_at).is_none_or(|done| now.duration_since(done) < SUMMARY_TTL)
            });
            if !loaded.contains_key(&key) {
                while loaded.len() >= MAX_LOADED {
                    let Some(oldest) = loaded.keys().next().cloned() else {
                        break;
                    };
                    loaded.remove(&oldest);
                }
            }
            Arc::clone(loaded.entry(key.clone()).or_default())
        };
        let computed = slot
            .diff
            .get_or_try_init(|| async { self.compute(worktree.into(), scope).await.map(Arc::new) })
            .await;
        match computed {
            Ok(loaded) => {
                lock(&slot.done_at).get_or_insert_with(Instant::now);
                Ok(Arc::clone(loaded))
            }
            Err(error) => {
                let mut loaded = lock(&self.loaded);
                if loaded
                    .get(&key)
                    .is_some_and(|current| Arc::ptr_eq(current, &slot))
                {
                    loaded.remove(&key);
                }
                Err(error)
            }
        }
    }

    async fn compute(&self, worktree: Worktree, scope: DiffScope) -> AppResult<Loaded> {
        let cwd = PathBuf::from(&worktree.worktree_path);
        if tokio::fs::metadata(&cwd).await.is_err() {
            return Err(refused(format!(
                "worktree path does not exist: {}",
                worktree.worktree_path
            )));
        }
        let (root, head, branch) = repo_head(&cwd).await?;
        let base = match &head {
            None => DiffBase {
                reference: None,
                commit: empty_tree(&root).await,
            },
            Some(head) if scope == DiffScope::Uncommitted => DiffBase {
                reference: Some("HEAD".to_owned()),
                commit: head.clone(),
            },
            Some(head) => self.branch_base(&root, head).await?,
        };
        let diff_args = [
            "diff",
            "--raw",
            "--numstat",
            "-z",
            "--find-renames",
            "--no-abbrev",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            &base.commit,
            "--",
        ];
        let (diff, others) = tokio::try_join!(
            read(&root, &diff_args),
            read(&root, &["ls-files", "--others", "--exclude-standard", "-z"]),
        )?;
        let tracked = parse_tracked(&diff);
        // Nested repositories are listed as directories; they have no diff.
        let untracked_paths: Vec<&str> = others
            .split('\0')
            .filter(|entry| !entry.is_empty() && !entry.ends_with('/'))
            .collect();
        let listed = &untracked_paths[..untracked_paths.len().min(UNTRACKED_LIMIT)];
        // Owned items: borrowed ones trip the compiler's Send check on the
        // handler's future.
        let untracked_stats: Vec<_> = futures_util::stream::iter(
            listed
                .iter()
                .map(|path| (*path).to_owned())
                .collect::<Vec<_>>(),
        )
        .map(|path| {
            let root = &root;
            async move { self.untracked_file(root, &path).await }
        })
        .buffered(READ_CONCURRENCY)
        .collect()
        .await;
        let present: Vec<Option<PathBuf>> = tracked
            .iter()
            .map(|change| {
                (change.status != DiffFileStatus::Deleted).then(|| root.join(&change.path))
            })
            .collect();
        let tracked_stats: Vec<_> = futures_util::stream::iter(present)
            .map(|path| async move {
                match path {
                    Some(path) => tokio::fs::symlink_metadata(path).await.ok(),
                    None => None,
                }
            })
            .buffered(READ_CONCURRENCY)
            .collect()
            .await;

        let mut files: Vec<DiffFile> = tracked
            .iter()
            .zip(&tracked_stats)
            .map(|(change, stats)| {
                let (docs, tests) = classify(&change.path);
                DiffFile {
                    path: change.path.clone(),
                    previous_path: change.previous_path.clone(),
                    status: change.status,
                    additions: change.additions,
                    deletions: change.deletions,
                    binary: change.binary,
                    untracked: false,
                    docs,
                    tests,
                    version: format!("{}:{}", change.old_object, file_version(stats.as_ref())),
                }
            })
            .collect();
        for (path, stats) in listed.iter().zip(untracked_stats) {
            let Some((version, stats)) = stats else {
                continue;
            };
            let (docs, tests) = classify(path);
            files.push(DiffFile {
                path: (*path).to_owned(),
                previous_path: None,
                status: DiffFileStatus::Added,
                additions: stats.additions,
                deletions: 0,
                binary: stats.binary,
                untracked: true,
                docs,
                tests,
                version: format!("untracked:{version}"),
            });
        }
        // By UTF-8 bytes; the TS server's UTF-16 order differs only past
        // U+FFFF.
        files.sort_by(|a, b| a.path.cmp(&b.path).then(a.untracked.cmp(&b.untracked)));
        let totals = DiffTotals {
            files: files.len() as u64,
            additions: files.iter().map(|file| file.additions).sum(),
            deletions: files.iter().map(|file| file.deletions).sum(),
        };
        Ok(Loaded {
            summary: DiffSummary {
                worktree: Worktree {
                    branch: branch.or(worktree.branch),
                    ..worktree
                },
                scope,
                base,
                head,
                files,
                totals,
                truncated: untracked_paths.len() > UNTRACKED_LIMIT,
            },
            root,
            tracked: tracked
                .into_iter()
                .map(|change| (change.path.clone(), change))
                .collect(),
        })
    }

    /// The split point, cached by root and head until the head or the
    /// default branch's refs move.
    async fn branch_base(&self, root: &Path, head: &str) -> AppResult<DiffBase> {
        let key = root.to_string_lossy().into_owned();
        let common_dir = self.common_dir(root).await;
        let cached = lock(&self.branch_bases).get(&key).cloned();
        if let (Some(cached), Some(common_dir)) = (cached, &common_dir)
            && cached.head == head
            && cached.expires_at > Instant::now()
            && ref_fingerprint(common_dir, cached.remote_default.as_deref()).await
                == cached.fingerprint
        {
            return Ok(cached.base);
        }
        let origin_head = query(root, &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"])
            .await?
            .map(|head| head.trim().to_owned())
            .filter(|head| !head.is_empty());
        let remote_default = origin_head
            .as_deref()
            .and_then(|head| head.strip_prefix("refs/remotes/origin/"))
            .map(str::to_owned);
        let fingerprint = match &common_dir {
            Some(common_dir) => Some(ref_fingerprint(common_dir, remote_default.as_deref()).await),
            None => None,
        };
        let base = default_branch_base(root, head, remote_default.as_deref()).await?;
        if let Some(fingerprint) = fingerprint {
            let mut bases = lock(&self.branch_bases);
            if bases.len() >= MAX_BRANCH_BASES && !bases.contains_key(&key) {
                bases.clear();
            }
            bases.insert(
                key,
                CachedBase {
                    head: head.to_owned(),
                    remote_default,
                    fingerprint,
                    base: base.clone(),
                    expires_at: Instant::now() + BRANCH_BASE_TTL,
                },
            );
        }
        Ok(base)
    }

    /// Where the repository's refs live, shared by its worktrees.
    async fn common_dir(&self, root: &Path) -> Option<PathBuf> {
        if let Some(cached) = lock(&self.common_dirs).get(&*root.to_string_lossy()) {
            return Some(cached.clone());
        }
        let dot_git = root.join(".git");
        let metadata = tokio::fs::symlink_metadata(&dot_git).await.ok()?;
        let common_dir = if metadata.is_dir() {
            dot_git
        } else if metadata.is_file() {
            let content = tokio::fs::read_to_string(&dot_git)
                .await
                .unwrap_or_default();
            let git_dir = content
                .lines()
                .find_map(|line| line.strip_prefix("gitdir:"))
                .map(|dir| crate::paths::normalise(&root.join(dir.trim())))?;
            match tokio::fs::read_to_string(git_dir.join("commondir")).await {
                Ok(pointer) if !pointer.trim().is_empty() => {
                    crate::paths::normalise(&git_dir.join(pointer.trim()))
                }
                _ => git_dir,
            }
        } else {
            return None;
        };
        let mut common_dirs = lock(&self.common_dirs);
        if common_dirs.len() >= MAX_BRANCH_BASES {
            common_dirs.clear();
        }
        common_dirs.insert(root.to_string_lossy().into_owned(), common_dir.clone());
        Some(common_dir)
    }

    /// An untracked file's version and line count, or `None` when it isn't
    /// a file or symlink.
    async fn untracked_file(&self, root: &Path, path: &str) -> Option<(String, Untracked)> {
        let absolute = root.join(path);
        let metadata = tokio::fs::symlink_metadata(&absolute).await.ok()?;
        let version = file_version(Some(&metadata));
        // A new symlink adds one line: its target.
        if metadata.is_symlink() {
            return Some((
                version,
                Untracked {
                    additions: 1,
                    binary: false,
                },
            ));
        }
        if !metadata.is_file() {
            return None;
        }
        if let Some((cached_version, stats)) = lock(&self.untracked).get(&absolute)
            && *cached_version == version
        {
            return Some((version, *stats));
        }
        let size = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
        let large = size > MAX_TEXT_BYTES;
        let Ok(bytes) = read_prefix(&absolute, if large { BINARY_SNIFF_BYTES } else { size }).await
        else {
            return Some((
                version,
                Untracked {
                    additions: 0,
                    binary: false,
                },
            ));
        };
        let binary = is_binary(&bytes);
        let stats = Untracked {
            additions: if binary || large {
                0
            } else {
                count_lines(&bytes)
            },
            binary,
        };
        let mut cache = lock(&self.untracked);
        if cache.len() >= MAX_UNTRACKED_CACHED && !cache.contains_key(&absolute) {
            cache.clear();
        }
        cache.insert(absolute, (version.clone(), stats));
        Some((version, stats))
    }
}

/// The repository root, `HEAD`'s commit (none before the first) and branch.
async fn repo_head(cwd: &Path) -> AppResult<(PathBuf, Option<String>, Option<String>)> {
    if let Ok(raw) = read(
        cwd,
        &[
            "rev-parse",
            "--show-toplevel",
            "HEAD^{commit}",
            "--abbrev-ref",
            "HEAD",
        ],
    )
    .await
    {
        let lines: Vec<&str> = raw.trim_end().lines().collect();
        if let [toplevel, head, abbrev, ..] = lines[..] {
            let root = Some(toplevel.trim()).filter(|root| !root.is_empty());
            return Ok((
                root.map_or_else(|| cwd.to_path_buf(), PathBuf::from),
                Some(head.trim().to_owned()).filter(|head| !head.is_empty()),
                Some(abbrev.trim().to_owned())
                    .filter(|abbrev| !abbrev.is_empty() && abbrev != "HEAD"),
            ));
        }
    }
    // An unborn HEAD, before the first commit.
    let (toplevel, branch) = tokio::try_join!(
        read(cwd, &["rev-parse", "--show-toplevel"]),
        query(cwd, &["symbolic-ref", "-q", "--short", "HEAD"]),
    )?;
    let toplevel = toplevel.trim();
    Ok((
        if toplevel.is_empty() {
            cwd.to_path_buf()
        } else {
            PathBuf::from(toplevel)
        },
        None,
        branch
            .map(|branch| branch.trim().to_owned())
            .filter(|branch| !branch.is_empty()),
    ))
}

/// The default branch is origin/HEAD's branch, else main, else master. Its
/// local and origin refs are both candidates; the split point nearer `HEAD`
/// wins. With none, `HEAD` itself.
async fn default_branch_base(
    root: &Path,
    head: &str,
    remote_default: Option<&str>,
) -> AppResult<DiffBase> {
    let mut names: Vec<&str> = Vec::new();
    for name in remote_default.into_iter().chain(["main", "master"]) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let refs_for = |name: &str| {
        [
            format!("refs/heads/{name}"),
            format!("refs/remotes/origin/{name}"),
        ]
    };
    let all_refs: Vec<String> = names.iter().flat_map(|name| refs_for(name)).collect();
    let mut args = vec!["for-each-ref", "--format=%(refname)"];
    args.extend(all_refs.iter().map(String::as_str));
    let listed = read(root, &args).await?;
    let existing: Vec<&str> = listed.split('\n').collect();
    let candidates = names
        .iter()
        .map(|name| {
            refs_for(name)
                .into_iter()
                .filter(|reference| existing.contains(&reference.as_str()))
                .collect::<Vec<_>>()
        })
        .find(|refs| !refs.is_empty())
        .unwrap_or_default();
    let mut bases = Vec::new();
    for reference in &candidates {
        let commit = query(root, &["merge-base", head, reference])
            .await?
            .map(|commit| commit.trim().to_owned())
            .unwrap_or_default();
        if !commit.is_empty() {
            let name = reference
                .strip_prefix("refs/heads/")
                .or_else(|| reference.strip_prefix("refs/remotes/"))
                .unwrap_or(reference);
            bases.push(DiffBase {
                reference: Some(name.to_owned()),
                commit,
            });
        }
    }
    let mut bases = bases.into_iter();
    let Some(mut best) = bases.next() else {
        return Ok(DiffBase {
            reference: Some("HEAD".to_owned()),
            commit: head.to_owned(),
        });
    };
    for next in bases {
        if next.commit != best.commit
            && query(
                root,
                &["merge-base", "--is-ancestor", &best.commit, &next.commit],
            )
            .await?
            .is_some()
        {
            best = next;
        }
    }
    Ok(best)
}

/// Before the first commit, everything compares with the empty tree. Git
/// versions without `--show-object-format` only support SHA-1.
async fn empty_tree(root: &Path) -> String {
    let format = query(root, &["rev-parse", "--show-object-format"]).await;
    match format.ok().flatten().as_deref().map(str::trim) {
        Some("sha256") => EMPTY_TREE_SHA256,
        _ => EMPTY_TREE_SHA1,
    }
    .to_owned()
}

async fn base_side(root: &Path, change: &TrackedChange) -> AppResult<Side> {
    if change.old_mode == GITLINK_MODE {
        return Ok(Side::Text(format!(
            "Subproject commit {}\n",
            change.old_object
        )));
    }
    let size: usize = read(root, &["cat-file", "-s", &change.old_object])
        .await?
        .trim()
        .parse()
        .unwrap_or(usize::MAX);
    if size > MAX_TEXT_BYTES {
        return Ok(Side::TooLarge);
    }
    let mut args = GIT_READ.to_vec();
    args.extend(["cat-file", "blob", &change.old_object]);
    let bytes = git::blob(root, &args, MAX_TEXT_BYTES + 1)
        .await
        .map_err(GitError::into_http)?;
    Ok(text_or_binary(bytes))
}

/// Reads the working tree without following symlinks out of it. A
/// symlink's contents are its target, as Git diffs it.
async fn working_tree_side(
    root: &Path,
    path: &str,
    change: Option<&TrackedChange>,
) -> AppResult<Side> {
    let Some(target) = contained_path(root, path).await? else {
        return Ok(Side::Missing);
    };
    let Ok(metadata) = tokio::fs::symlink_metadata(&target).await else {
        return Ok(Side::Missing);
    };
    if let Some(change) = change
        && change.new_mode == GITLINK_MODE
    {
        return Ok(if metadata.is_dir() {
            submodule_side(&target, &change.new_object).await
        } else {
            Side::Missing
        });
    }
    if metadata.is_symlink() {
        let link = tokio::fs::read_link(&target).await?;
        return Ok(Side::Text(link.to_string_lossy().into_owned()));
    }
    if !metadata.is_file() {
        return Ok(Side::Missing);
    }
    if metadata.len() > MAX_TEXT_BYTES as u64 {
        return Ok(Side::TooLarge);
    }
    let bytes = read_prefix(&target, MAX_TEXT_BYTES + 1).await?;
    Ok(if bytes.len() > MAX_TEXT_BYTES {
        Side::TooLarge
    } else {
        text_or_binary(bytes)
    })
}

async fn submodule_side(directory: &Path, object: &str) -> Side {
    let commit = if object.bytes().all(|byte| byte == b'0') {
        query(directory, &["rev-parse", "-q", "--verify", "HEAD"])
            .await
            .ok()
            .flatten()
            .map(|commit| commit.trim().to_owned())
    } else {
        Some(object.to_owned())
    };
    match commit.filter(|commit| !commit.is_empty()) {
        Some(commit) => Side::Text(format!("Subproject commit {commit}\n")),
        None => Side::Missing,
    }
}

/// Whether Git normalises the file's line endings to LF when comparing it:
/// a `text` or `eol` attribute, or `core.autocrlf`, unless it is `-text`.
async fn converts_line_endings(root: &Path, path: &str) -> bool {
    static ATTRIBUTES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\battr/(.*?)\s*\t").expect("valid pattern"));
    static NOT_TEXT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(^|\s)-text\b").expect("valid pattern"));
    static TEXT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(^|\s)(text|eol=)").expect("valid pattern"));
    let eol = query(root, &["ls-files", "--eol", "--", path])
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let attributes = ATTRIBUTES
        .captures(&eol)
        .and_then(|captures| captures.get(1))
        .map_or("", |found| found.as_str());
    if NOT_TEXT.is_match(attributes) {
        return false;
    }
    if TEXT.is_match(attributes) {
        return true;
    }
    let autocrlf = query(root, &["config", "--get", "core.autocrlf"])
        .await
        .ok()
        .flatten()
        .map(|value| value.trim().to_lowercase());
    matches!(autocrlf.as_deref(), Some("true" | "input"))
}

/// Parses `git diff --raw --numstat -z`: every raw entry, then every
/// numstat entry. Renames and copies carry two paths in both.
fn parse_tracked(output: &str) -> Vec<TrackedChange> {
    static RAW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^:(\d{6}) (\d{6}) ([0-9a-f]+) ([0-9a-f]+) ([A-Z])\d*$").expect("valid pattern")
    });
    static NUMSTAT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)^(\d+|-)\t(\d+|-)\t(.*)$").expect("valid pattern"));
    let fields: Vec<&str> = output.split('\0').collect();
    let field = |index: usize| fields.get(index).copied().unwrap_or("");
    let mut changes = Vec::new();
    let mut index = 0;
    while let Some(entry) = RAW.captures(field(index)) {
        let letter = &entry[5];
        let paired = letter == "R" || letter == "C";
        let first = field(index + 1);
        changes.push(TrackedChange {
            path: if paired { field(index + 2) } else { first }.to_owned(),
            previous_path: paired.then(|| first.to_owned()),
            // Unmerged and unknown entries are still modifications.
            status: match letter {
                "A" => DiffFileStatus::Added,
                "D" => DiffFileStatus::Deleted,
                "R" => DiffFileStatus::Renamed,
                "C" => DiffFileStatus::Copied,
                "T" => DiffFileStatus::TypeChanged,
                _ => DiffFileStatus::Modified,
            },
            old_mode: entry[1].to_owned(),
            new_mode: entry[2].to_owned(),
            old_object: entry[3].to_owned(),
            new_object: entry[4].to_owned(),
            additions: 0,
            deletions: 0,
            binary: false,
        });
        index += if paired { 3 } else { 2 };
    }
    let mut stats = HashMap::new();
    while index < fields.len() {
        let Some(entry) = NUMSTAT.captures(field(index)) else {
            index += 1;
            continue;
        };
        let inline = &entry[3];
        let path = if inline.is_empty() {
            field(index + 2)
        } else {
            inline
        };
        index += if inline.is_empty() { 3 } else { 1 };
        // Git prints "-" for both counts of a binary file.
        stats.insert(
            path.to_owned(),
            (
                entry[1].parse().unwrap_or(0),
                entry[2].parse().unwrap_or(0),
                &entry[1] == "-" || &entry[2] == "-",
            ),
        );
    }
    for change in &mut changes {
        if let Some(&(additions, deletions, binary)) = stats.get(&change.path) {
            change.additions = additions;
            change.deletions = deletions;
            change.binary = binary;
        }
    }
    changes
}

/// `(docs, tests)`: flags for the review's "Exclude docs" and "Exclude
/// tests" filters. Directory names match case-insensitively; a file can be
/// both.
fn classify(path: &str) -> (bool, bool) {
    const TEST_SEGMENTS: [&str; 10] = [
        "test",
        "tests",
        "__tests__",
        "__test__",
        "spec",
        "specs",
        "e2e",
        "__mocks__",
        "__snapshots__",
        "testdata",
    ];
    const DOC_EXTENSIONS: [&str; 8] = [
        "md", "mdx", "markdown", "txt", "rst", "adoc", "asciidoc", "org",
    ];
    const DOC_DIRECTORIES: [&str; 3] = ["docs", "doc", "documentation"];
    static TEST_NAMES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\.(test|spec)\.[^.]+$|_test\.[^.]+$|^test_.+\.py$|Tests?\.(java|kt|cs|swift)$|\.snap$")
            .expect("valid pattern")
    });
    static DOC_NAMES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:license|licence|copying|notice|authors|changelog|changes)")
            .expect("valid pattern")
    });
    // Source files such as changelog.ts or Notice.vue aren't documentation.
    static CODE_EXTENSION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\.[a-z0-9]{1,4}$").expect("valid pattern"));
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let name = segments.last().copied().unwrap_or("");
    let extension = match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot + 1..].to_lowercase(),
        _ => String::new(),
    };
    let tests = segments
        .iter()
        .any(|segment| TEST_SEGMENTS.contains(&segment.to_lowercase().as_str()))
        || TEST_NAMES.is_match(name);
    let directories = &segments[..segments.len().saturating_sub(1)];
    let docs = DOC_EXTENSIONS.contains(&extension.as_str())
        || directories
            .iter()
            .any(|segment| DOC_DIRECTORIES.contains(&segment.to_lowercase().as_str()))
        || (DOC_NAMES.is_match(name) && !CODE_EXTENSION.is_match(name));
    (docs, tests)
}

/// A path relative to the worktree root, without `..`.
fn relative_path(path: &str) -> AppResult<&str> {
    let windows_absolute = path.starts_with('\\')
        || matches!(path.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic());
    if path.is_empty() || path.len() > 4096 {
        return Err(refused("path must be 1 to 4096 characters".to_owned()));
    }
    if path.contains('\0') || path.starts_with('/') || windows_absolute {
        return Err(refused(
            "path must be relative to the worktree root".to_owned(),
        ));
    }
    if path.split(['/', '\\']).any(|segment| segment == "..") {
        return Err(refused("path must not contain \"..\" segments".to_owned()));
    }
    Ok(path)
}

/// Resolves the parent directory, so a symlinked directory can't lead out
/// of the worktree. The last component is never followed.
async fn contained_path(root: &Path, path: &str) -> AppResult<Option<PathBuf>> {
    let real_root = tokio::fs::canonicalize(root).await?;
    let joined = real_root.join(path);
    let (Some(parent), Some(name)) = (joined.parent(), joined.file_name()) else {
        return Ok(None);
    };
    let parent = match tokio::fs::canonicalize(parent).await {
        Ok(parent) => parent,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    if !parent.starts_with(&real_root) {
        return Err(refused(format!("{path} resolves outside the worktree")));
    }
    Ok(Some(parent.join(name)))
}

/// Up to `length` bytes. `O_NOFOLLOW` refuses a symlink swapped in after
/// the caller's check, and `O_NONBLOCK` keeps a swapped-in FIFO from
/// blocking.
async fn read_prefix(path: &Path, length: usize) -> std::io::Result<Vec<u8>> {
    let file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits() | nix::fcntl::OFlag::O_NONBLOCK.bits())
        .open(path)
        .await?;
    let mut bytes = Vec::with_capacity(length.min(MAX_TEXT_BYTES + 1));
    file.take(length as u64).read_to_end(&mut bytes).await?;
    Ok(bytes)
}

/// `size:mtime in ms`, or `missing`.
fn file_version(metadata: Option<&std::fs::Metadata>) -> String {
    metadata.map_or_else(
        || "missing".to_owned(),
        |metadata| {
            let millis = metadata.mtime() * 1000 + metadata.mtime_nsec() / 1_000_000;
            format!("{}:{millis}", metadata.len())
        },
    )
}

/// Changes whenever a ref that decides the split point may have moved.
async fn ref_fingerprint(common_dir: &Path, remote_default: Option<&str>) -> String {
    let mut candidates: Vec<String> = [
        "packed-refs",
        "reftable/tables.list",
        "refs/heads",
        "refs/remotes/origin",
        "refs/remotes/origin/HEAD",
        "refs/heads/main",
        "refs/remotes/origin/main",
        "refs/heads/master",
        "refs/remotes/origin/master",
    ]
    .map(str::to_owned)
    .into();
    if let Some(name) = remote_default.filter(|name| !matches!(*name, "main" | "master")) {
        candidates.push(format!("refs/heads/{name}"));
        candidates.push(format!("refs/remotes/origin/{name}"));
    }
    let mut parts = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        parts.push(
            match tokio::fs::metadata(common_dir.join(candidate)).await {
                Ok(metadata) => format!(
                    "{}:{}:{}.{}:{}.{}",
                    metadata.ino(),
                    metadata.len(),
                    metadata.mtime(),
                    metadata.mtime_nsec(),
                    metadata.ctime(),
                    metadata.ctime_nsec()
                ),
                Err(_) => "-".to_owned(),
            },
        );
    }
    parts.join("|")
}

/// Git treats content as binary when its first 8000 bytes hold a NUL.
fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(BINARY_SNIFF_BYTES)].contains(&0)
}

fn text_or_binary(bytes: Vec<u8>) -> Side {
    if is_binary(&bytes) {
        Side::Binary
    } else {
        Side::Text(String::from_utf8_lossy(&bytes).into_owned())
    }
}

fn side_text(side: Side) -> Option<String> {
    match side {
        Side::Text(text) => Some(text),
        _ => None,
    }
}

fn count_lines(bytes: &[u8]) -> u64 {
    if bytes.is_empty() {
        return 0;
    }
    let lines = bytes.iter().filter(|&&byte| byte == b'\n').count() as u64;
    if bytes.last() == Some(&b'\n') {
        lines
    } else {
        lines + 1
    }
}

async fn read(cwd: &Path, args: &[&str]) -> AppResult<String> {
    let mut all = GIT_READ.to_vec();
    all.extend_from_slice(args);
    git::run(cwd, &all).await.map_err(GitError::into_http)
}

async fn query(cwd: &Path, args: &[&str]) -> AppResult<Option<String>> {
    let mut all = GIT_READ.to_vec();
    all.extend_from_slice(args);
    git::query(cwd, &all).await.map_err(GitError::into_http)
}

fn refused(message: String) -> AppError {
    AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
