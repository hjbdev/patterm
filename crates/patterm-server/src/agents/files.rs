//! The files an Integrated agent's prompt can name (TypeScript
//! `WorktreeFileService`): the @ picker's search, and resolving a prompt's
//! file references and uploaded attachments before it's sent.
//!
//! The picker lists files and directories from the agent's working
//! directory. Directory paths end in `/`, as native @ references write
//! them. The walk is breadth-first and bounded. It honours `.gitignore` and
//! `.ignore` whether or not the directory is a repository, plus the
//! repository's `info/exclude`, including from a linked worktree. It skips
//! heavy build directories and never follows symlinks. Listings are cached
//! and refreshed in the background, so typing never waits for a rescan.

mod fuzzy;

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use axum::http::StatusCode;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use patterm_protocol::agents::{AgentAttachment, WorktreeFile};

use super::prompts::{ResolvedAttachment, ResolvedReference};
use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};

const IGNORED_DIRECTORIES: [&str; 15] = [
    ".git",
    ".hg",
    ".svn",
    ".cache",
    ".next",
    ".turbo",
    ".venv",
    ".pnpm-store",
    "__pycache__",
    "build",
    "dist",
    "node_modules",
    "out",
    "target",
    "venv",
];
/// Tier 0 is the repository's `info/exclude`.
const IGNORE_FILES: [(&str, u8); 2] = [(".gitignore", 1), (".ignore", 2)];
const MAX_TIER: u8 = 2;
const MAX_FILES: usize = 50_000;
const MAX_DEPTH: usize = 24;
const CACHE_TTL: Duration = Duration::from_secs(5);
const MAX_CACHED_ROOTS: usize = 8;
const MAX_REFERENCE_BYTES: u64 = 10 * 1024 * 1024;
/// References and attachments past these are dropped, as in TypeScript.
const MAX_PROMPT_FILES: usize = 20;
const MAX_QUERY: usize = 200;

#[derive(Clone, Debug)]
struct Listed {
    path: String,
    name: String,
    /// Milliseconds since the epoch; 0 for directories.
    modified_at: f64,
    directory: bool,
}

type Listing = Arc<Vec<Listed>>;

#[derive(Default)]
struct Cache {
    /// Oldest first, so the first is evicted.
    listings: Vec<(PathBuf, Instant, Listing)>,
    walking: HashSet<PathBuf>,
}

/// The picker's cached listings, one per working directory. Held as an
/// application instance.
#[derive(Default)]
pub struct WorktreeFiles {
    cache: Arc<Mutex<Cache>>,
}

fn refused(message: impl Into<String>) -> AppError {
    AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}

/// The agent's working directory, resolved through symlinks.
pub async fn root(db: &Database, process_id: &str) -> AppResult<PathBuf> {
    let cwd: Option<String> = sqlx::query_scalar(
        "select coalesce(processes.cwd, sessions.cwd, worktrees.worktree_path) from processes
         join sessions on sessions.process_id = processes.id
         left join worktrees on worktrees.id = sessions.worktree_id
         where (sessions.process_id = ? or sessions.id = ?)
           and coalesce(processes.cwd, sessions.cwd, worktrees.worktree_path) is not null
         order by sessions.exited_at is null desc, sessions.started_at desc limit 1",
    )
    .bind(process_id)
    .bind(process_id)
    .fetch_optional(db.read())
    .await?;
    let Some(cwd) = cwd else {
        return Err(AppError::http(
            StatusCode::NOT_FOUND,
            "Integrated agent session not found",
        ));
    };
    let root = tokio::fs::canonicalize(&cwd)
        .await
        .map_err(|_| refused("Agent working directory is unavailable"))?;
    let metadata = tokio::fs::metadata(&root)
        .await
        .map_err(|_| refused("Agent working directory is unavailable"))?;
    if !metadata.is_dir() {
        return Err(refused("Agent working directory is not a directory"));
    }
    Ok(root)
}

impl WorktreeFiles {
    /// Files matching `query`, best first. An empty query lists the most
    /// recently modified files, which are usually the ones being worked
    /// on; directories appear only for a typed query.
    pub async fn search(
        &self,
        db: &Database,
        process_id: &str,
        query: &str,
        limit: Option<u32>,
    ) -> AppResult<Vec<WorktreeFile>> {
        let root = root(db, process_id).await?;
        let files = self.list(root).await?;
        let needle: String = utf16_prefix(query.trim(), MAX_QUERY);
        let bounded = limit.unwrap_or(20).clamp(1, 50) as usize;
        Ok(search(&files, &needle, bounded))
    }

    /// Serves the previous listing while a stale one refreshes, so only the
    /// first search in a worktree waits for the walk.
    async fn list(&self, root: PathBuf) -> AppResult<Listing> {
        let (cached, walk) = {
            let mut cache = lock(&self.cache);
            let cached = cache
                .listings
                .iter()
                .find(|(listed, _, _)| *listed == root)
                .map(|(_, at, files)| (*at, Arc::clone(files)));
            let stale = cached
                .as_ref()
                .is_none_or(|(at, _)| at.elapsed() >= CACHE_TTL);
            let walk = stale && cache.walking.insert(root.clone());
            (cached.map(|(_, files)| files), walk)
        };
        if walk {
            let cache = Arc::clone(&self.cache);
            let walked_root = root.clone();
            let walking = tokio::task::spawn_blocking(move || {
                let files = Arc::new(list_worktree(&walked_root));
                let mut cache = lock(&cache);
                cache.walking.remove(&walked_root);
                cache
                    .listings
                    .retain(|(listed, _, _)| *listed != walked_root);
                cache
                    .listings
                    .push((walked_root, Instant::now(), Arc::clone(&files)));
                while cache.listings.len() > MAX_CACHED_ROOTS {
                    cache.listings.remove(0);
                }
                files
            });
            if cached.is_none() {
                return walking.await.map_err(AppError::internal);
            }
        }
        match cached {
            Some(files) => Ok(files),
            // Another search is walking this root for the first time; this
            // one walks too rather than wait on it.
            None => Ok(Arc::new(
                tokio::task::spawn_blocking(move || list_worktree(&root))
                    .await
                    .map_err(AppError::internal)?,
            )),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The first `max` UTF-16 units of `text`, as JavaScript's `slice`.
fn utf16_prefix(text: &str, max: usize) -> String {
    let mut units = 0;
    text.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= max
        })
        .collect()
}

/// A character index in `text` as a UTF-16 index, which the client uses.
fn utf16_index(text: &[char], index: usize) -> u32 {
    text[..index.min(text.len())]
        .iter()
        .map(|c| c.len_utf16())
        .sum::<usize>() as u32
}

/// JavaScript's `localeCompare` (ICU's root collation) near enough for
/// paths: punctuation in ICU's order before digits before letters, case
/// ignored first, then lower case before upper.
fn locale_cmp(left: &str, right: &str) -> Ordering {
    let primary = |text: &str| text.chars().map(collation_rank).collect::<Vec<u32>>();
    primary(left)
        .cmp(&primary(right))
        .then_with(|| {
            let case = |text: &str| text.chars().map(char::is_uppercase).collect::<Vec<bool>>();
            case(left).cmp(&case(right))
        })
        .then_with(|| left.cmp(right))
}

/// ASCII punctuation and symbols in ICU's root order.
const ICU_PUNCTUATION: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

fn collation_rank(character: char) -> u32 {
    if let Some(index) = ICU_PUNCTUATION.find(character) {
        index as u32
    } else if let Some(digit) = character.to_digit(10) {
        100 + digit
    } else {
        200 + lower_char(character) as u32
    }
}

fn lower_char(character: char) -> char {
    fuzzy::lower(character.encode_utf8(&mut [0; 4]))
        .first()
        .copied()
        .unwrap_or(character)
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn found(file: &Listed, matches: Option<Vec<u32>>) -> WorktreeFile {
    WorktreeFile {
        path: file.path.clone(),
        name: file.name.clone(),
        matches,
    }
}

fn search(files: &[Listed], needle: &str, limit: usize) -> Vec<WorktreeFile> {
    if needle.is_empty() {
        let mut recent: Vec<&Listed> = files.iter().filter(|file| !file.directory).collect();
        recent.sort_by(|left, right| {
            right
                .modified_at
                .total_cmp(&left.modified_at)
                .then_with(|| locale_cmp(&left.path, &right.path))
        });
        return recent
            .into_iter()
            .take(limit)
            .map(|file| found(file, None))
            .collect();
    }
    // When the query starts with a listed directory, as after completing
    // into it, only that directory's contents are candidates. Nothing typed
    // after the slash lists its direct children, directories first.
    let needle_chars: Vec<char> = needle.chars().collect();
    let lower: Vec<char> = fuzzy::lower(needle);
    let directory_length = lower
        .iter()
        .rposition(|c| *c == '/')
        .map_or(0, |slash| slash + 1);
    let directory: String = lower[..directory_length].iter().collect();
    let scoped = directory_length > 0
        && files.iter().any(|file| {
            file.directory && fuzzy::lower(&file.path).iter().collect::<String>() == directory
        });
    let rest: String = if scoped {
        needle_chars[directory_length..].iter().collect()
    } else {
        needle.to_owned()
    };
    let candidates: Vec<(&Listed, Vec<char>)> = files
        .iter()
        .map(|file| (file, file.path.chars().collect::<Vec<char>>()))
        .filter(|(_, path)| {
            !scoped
                || (path.len() > directory_length
                    && fuzzy::lower_chars(path).starts_with(&lower[..directory_length]))
        })
        .collect();
    if scoped && rest.is_empty() {
        let mut children: Vec<&Listed> = candidates
            .iter()
            .filter(|(_, path)| !path[directory_length..path.len() - 1].contains(&'/'))
            .map(|(file, _)| *file)
            .collect();
        children.sort_by(|left, right| {
            right
                .directory
                .cmp(&left.directory)
                .then_with(|| locale_cmp(&left.path, &right.path))
        });
        return children
            .into_iter()
            .take(limit)
            .map(|file| found(file, None))
            .collect();
    }
    let offset = if scoped { directory_length } else { 0 };
    let mut ranked: Vec<(&Listed, i32, Vec<u32>)> = candidates
        .iter()
        .filter_map(|(file, path)| {
            let matched = fuzzy::match_path(&path[offset..], &rest)?;
            let positions = matched
                .positions
                .iter()
                .map(|position| utf16_index(path, position + offset))
                .collect();
            Some((*file, matched.score, positions))
        })
        .collect();
    ranked.sort_by(|(left, left_score, _), (right, right_score, _)| {
        right_score
            .cmp(left_score)
            .then_with(|| utf16_len(&left.name).cmp(&utf16_len(&right.name)))
            .then_with(|| utf16_len(&left.path).cmp(&utf16_len(&right.path)))
            .then_with(|| right.modified_at.total_cmp(&left.modified_at))
            .then_with(|| locale_cmp(&left.path, &right.path))
    });
    ranked
        .into_iter()
        .take(limit)
        .map(|(file, _, positions)| found(file, Some(positions)))
        .collect()
}

// ---------------------------------------------------------------------------
// The walk

#[derive(Clone)]
struct IgnoreScope {
    /// The directory the rules came from, relative to the root.
    base: String,
    lines: Arc<Vec<String>>,
    rules: Arc<Gitignore>,
    tier: u8,
}

impl IgnoreScope {
    fn new(base: &str, lines: Vec<String>, tier: u8) -> Self {
        Self {
            base: base.to_owned(),
            rules: Arc::new(build_rules(&lines)),
            lines: Arc::new(lines),
            tier,
        }
    }

    fn local<'a>(&self, relative: &'a str) -> &'a str {
        if self.base.is_empty() {
            relative
        } else {
            relative.get(self.base.len() + 1..).unwrap_or_default()
        }
    }

    /// As the npm `ignore` package's `test`: an ignored parent directory
    /// ignores everything beneath it; otherwise the path's own last
    /// matching rule decides. `(ignored, unignored)`.
    fn test(&self, local: &str, directory: bool) -> (bool, bool) {
        let mut parent = String::new();
        let mut segments = local.split('/').peekable();
        while let Some(segment) = segments.next() {
            if segments.peek().is_none() {
                break;
            }
            if !parent.is_empty() {
                parent.push('/');
            }
            parent.push_str(segment);
            if self.rules.matched(&parent, true).is_ignore() {
                return (true, false);
            }
        }
        let matched = self.rules.matched(local, directory);
        (matched.is_ignore(), matched.is_whitelist())
    }
}

/// Rules case-sensitive, as git and ripgrep read them on Linux. A line the
/// parser refuses is skipped, as the npm package skipped it.
fn build_rules(lines: &[String]) -> Gitignore {
    let mut builder = GitignoreBuilder::new("");
    builder.case_insensitive(false).ok();
    for line in lines {
        let _ = builder.add_line(None, line);
    }
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}

/// Precedence follows ripgrep: any `.ignore` match beats any `.gitignore`
/// match, which beats `info/exclude`. Within one kind, the deepest file with
/// a matching rule decides, so a negated pattern can re-include what a
/// shallower file of the same kind excluded.
fn is_ignored(scopes: &[IgnoreScope], relative: &str, directory: bool) -> bool {
    let mut ignored = false;
    for tier in 0..=MAX_TIER {
        for scope in scopes.iter().filter(|scope| scope.tier == tier) {
            let (matched, unmatched) = scope.test(scope.local(relative), directory);
            if matched {
                ignored = true;
            } else if unmatched {
                ignored = false;
            }
        }
    }
    ignored
}

/// A rule such as `foo/` also excludes everything beneath `foo`. When a
/// higher tier re-includes `foo/`, each scope that still excludes it gets a
/// copy with an exact negation for that directory, so its other rules, such
/// as `*.log`, still judge the children. Copies leave siblings unaffected.
fn admit_directory(scopes: &[IgnoreScope], relative: &str) -> Vec<IgnoreScope> {
    scopes
        .iter()
        .map(|scope| {
            let local = scope.local(relative);
            if !scope.test(local, true).0 {
                return scope.clone();
            }
            let mut lines = scope.lines.as_ref().clone();
            lines.push(format!("!/{}/", escape_pattern(local)));
            IgnoreScope::new(&scope.base, lines, scope.tier)
        })
        .collect()
}

/// Escapes glob syntax and a trailing space so a name matches literally.
fn escape_pattern(value: &str) -> String {
    let mut escaped = String::new();
    for character in value.chars() {
        if matches!(character, '\\' | '*' | '?' | '[' | ']') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    if escaped.ends_with(' ') {
        escaped.pop();
        escaped.push_str("\\ ");
    }
    escaped
}

fn read_lines(file: &Path) -> Option<Vec<String>> {
    let content = fs::read_to_string(file)
        .ok()
        .filter(|content| !content.is_empty())?;
    Some(content.lines().map(str::to_owned).collect())
}

fn read_ignore_scopes(root: &Path, relative: &str, exclude: Option<&Path>) -> Vec<IgnoreScope> {
    let directory = root.join(relative);
    let sources = exclude
        .map(|exclude| (exclude.to_path_buf(), 0))
        .into_iter()
        .chain(
            IGNORE_FILES
                .iter()
                .map(|(name, tier)| (directory.join(name), *tier)),
        );
    sources
        .filter_map(|(file, tier)| Some(IgnoreScope::new(relative, read_lines(&file)?, tier)))
        .collect()
}

/// A linked worktree's `.git` is a file pointing at its git directory,
/// whose `commondir` names the shared repository that holds `info/exclude`.
fn git_exclude_file(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    let metadata = fs::metadata(&dot_git).ok()?;
    let git_directory = if metadata.is_file() {
        let pointer = fs::read_to_string(&dot_git).ok()?;
        let target = pointer
            .lines()
            .find_map(|line| line.strip_prefix("gitdir:"))
            .map(str::trim)
            .filter(|target| !target.is_empty())?;
        lexical_resolve(root, Path::new(target))
    } else {
        dot_git
    };
    let common = fs::read_to_string(git_directory.join("commondir"))
        .map(|common| common.trim().to_owned())
        .unwrap_or_default();
    let repository = if common.is_empty() {
        git_directory
    } else {
        lexical_resolve(&git_directory, Path::new(&common))
    };
    Some(repository.join("info").join("exclude"))
}

struct Directory {
    relative: String,
    scopes: Vec<IgnoreScope>,
}

fn list_worktree(root: &Path) -> Vec<Listed> {
    let mut files = Vec::new();
    let exclude = git_exclude_file(root);
    let mut level = vec![Directory {
        relative: String::new(),
        scopes: read_ignore_scopes(root, "", exclude.as_deref()),
    }];
    let mut depth = 0;
    // The cap counts directories too, so shallower entries are kept when a
    // worktree is too large to list. Nothing is read past the budget.
    while !level.is_empty() && depth <= MAX_DEPTH && files.len() < MAX_FILES {
        let mut next = Vec::new();
        for directory in &level {
            if files.len() >= MAX_FILES {
                break;
            }
            let (listed, directories) = read_directory(root, directory);
            for child in directories {
                if files.len() >= MAX_FILES {
                    break;
                }
                let name = child.relative.rsplit('/').next().unwrap_or_default();
                files.push(Listed {
                    path: format!("{}/", child.relative),
                    name: format!("{name}/"),
                    modified_at: 0.0,
                    directory: true,
                });
                next.push(child);
            }
            let budget = MAX_FILES.saturating_sub(files.len());
            files.extend(stat_files(root, listed.into_iter().take(budget)));
        }
        level = next;
        depth += 1;
    }
    files
}

fn read_directory(root: &Path, directory: &Directory) -> (Vec<String>, Vec<Directory>) {
    let entries: Vec<(String, fs::FileType)> = fs::read_dir(root.join(&directory.relative))
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| {
                    Some((
                        entry.file_name().into_string().ok()?,
                        entry.file_type().ok()?,
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let has_ignore_file = entries
        .iter()
        .any(|(name, kind)| kind.is_file() && IGNORE_FILES.iter().any(|(file, _)| file == name));
    let own = if !directory.relative.is_empty() && has_ignore_file {
        read_ignore_scopes(root, &directory.relative, None)
    } else {
        Vec::new()
    };
    let scopes: Vec<IgnoreScope> = directory.scopes.iter().cloned().chain(own).collect();
    let mut files = Vec::new();
    let mut directories = Vec::new();
    for (name, kind) in entries {
        // A linked worktree's `.git` is a pointer file, not a directory.
        if kind.is_symlink() || name == ".git" {
            continue;
        }
        let child = if directory.relative.is_empty() {
            name.clone()
        } else {
            format!("{}/{name}", directory.relative)
        };
        if kind.is_dir() {
            if !IGNORED_DIRECTORIES.contains(&name.as_str()) && !is_ignored(&scopes, &child, true) {
                directories.push(Directory {
                    scopes: admit_directory(&scopes, &child),
                    relative: child,
                });
            }
        } else if kind.is_file() && !is_ignored(&scopes, &child, false) {
            files.push(child);
        }
    }
    files.sort_by(|left, right| locale_cmp(left, right));
    directories.sort_by(|left, right| locale_cmp(&left.relative, &right.relative));
    (files, directories)
}

fn stat_files(root: &Path, relatives: impl Iterator<Item = String>) -> Vec<Listed> {
    relatives
        .filter_map(|relative| {
            let metadata = fs::symlink_metadata(root.join(&relative)).ok()?;
            if !metadata.is_file() {
                return None;
            }
            let modified_at = metadata
                .modified()
                .ok()
                .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                .map_or(0.0, |elapsed| elapsed.as_secs_f64() * 1000.0);
            let name = relative.rsplit('/').next().unwrap_or_default().to_owned();
            Some(Listed {
                path: relative,
                name,
                modified_at,
                directory: false,
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Prompts

/// A prompt's file references and uploads, checked for its agent. At most
/// 20 of each are kept, and a path named twice counts once.
pub async fn resolve(
    app: &App,
    process_id: &str,
    references: &[String],
    attachments: &[AgentAttachment],
) -> AppResult<(Vec<ResolvedReference>, Vec<ResolvedAttachment>)> {
    let mut resolved_references: Vec<ResolvedReference> = Vec::new();
    if !references.is_empty() {
        let root = root(&app.db, process_id).await?;
        for reference in references.iter().take(MAX_PROMPT_FILES) {
            let resolved = resolve_reference(&root, reference).await?;
            upsert(&mut resolved_references, resolved, |item| &item.path);
        }
    }
    let mut resolved_attachments: Vec<ResolvedAttachment> = Vec::new();
    if !attachments.is_empty() {
        for attachment in attachments.iter().take(MAX_PROMPT_FILES) {
            if attachment.path.is_empty() || attachment.path.contains('\0') {
                return Err(refused("Invalid attachment"));
            }
            let stored = app
                .uploads
                .describe(&attachment.path, attachment.name.as_deref())
                .await
                .map_err(|error| refused(error.to_string()))?;
            let resolved = ResolvedAttachment {
                path: stored.path.to_string_lossy().into_owned(),
                name: stored.name,
                mime: stored.mime.to_owned(),
                size: stored.size,
            };
            upsert(&mut resolved_attachments, resolved, |item| &item.path);
        }
    }
    Ok((resolved_references, resolved_attachments))
}

/// As a JavaScript `Map` keyed by path: a repeat replaces the earlier value
/// in its place.
fn upsert<T>(items: &mut Vec<T>, item: T, key: impl Fn(&T) -> &String) {
    match items
        .iter()
        .position(|existing| key(existing) == key(&item))
    {
        Some(index) => items[index] = item,
        None => items.push(item),
    }
}

/// Only files and directories inside the agent's own working directory
/// resolve, after symlinks, so a picked path can't escape through `..` or a
/// link. A directory reference must end in `/`, so the token in the prompt
/// text and the resolved reference always agree.
async fn resolve_reference(root: &Path, reference: &str) -> AppResult<ResolvedReference> {
    if reference.is_empty() || reference.contains('\0') {
        return Err(refused("Invalid file reference"));
    }
    let outside = || refused("File reference is outside the agent working directory");
    let given = Path::new(reference);
    let relative = if given.is_absolute() {
        relative_path(root, &lexical_resolve(root, given))
    } else {
        reference.to_owned()
    };
    if relative.is_empty() || relative.starts_with("..") || Path::new(&relative).is_absolute() {
        return Err(outside());
    }
    let real = tokio::fs::canonicalize(lexical_resolve(root, Path::new(&relative)))
        .await
        .map_err(|_| refused(format!("File reference not found: {relative}")))?;
    let inside = relative_path(root, &real);
    if inside.starts_with("..") || Path::new(&inside).is_absolute() {
        return Err(outside());
    }
    // `./`, `src/../`, or a link back to the root name the working
    // directory itself.
    if inside.is_empty() {
        return Err(refused(
            "File reference names the agent working directory itself",
        ));
    }
    let metadata = tokio::fs::metadata(&real)
        .await
        .map_err(|_| refused(format!("File reference not found: {relative}")))?;
    let base = real
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let path = real.to_string_lossy().into_owned();
    if reference.ends_with('/') {
        if !metadata.is_dir() {
            return Err(refused(format!(
                "File reference is not a directory: {relative}"
            )));
        }
        return Ok(ResolvedReference {
            path,
            name: format!("{base}/"),
            relative_path: format!("{inside}/"),
            directory: true,
        });
    }
    if metadata.is_dir() {
        return Err(refused(format!(
            "Directory references must end with /: {relative}"
        )));
    }
    if !metadata.is_file() {
        return Err(refused(format!("File reference is not a file: {relative}")));
    }
    if metadata.len() > MAX_REFERENCE_BYTES {
        return Err(refused(format!("File reference is too large: {relative}")));
    }
    Ok(ResolvedReference {
        path,
        name: base,
        relative_path: inside,
        directory: false,
    })
}

/// `path.resolve(base, path)`: joined and normalised without touching the
/// filesystem.
fn lexical_resolve(base: &Path, path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in base.join(path).components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    resolved
}

/// `path.relative(from, to)` for normalised absolute paths, with `/`
/// separators; empty when they're the same.
fn relative_path(from: &Path, to: &Path) -> String {
    let from: Vec<Component> = from.components().collect();
    let to: Vec<Component> = to.components().collect();
    let common = from
        .iter()
        .zip(&to)
        .take_while(|(left, right)| left == right)
        .count();
    let mut parts: Vec<String> = vec!["..".to_owned(); from.len() - common];
    parts.extend(
        to[common..]
            .iter()
            .map(|component| component.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(root: &Path) -> Vec<String> {
        let mut paths: Vec<String> = list_worktree(root)
            .into_iter()
            .map(|file| file.path)
            .collect();
        paths.sort();
        paths
    }

    #[test]
    fn the_walk_follows_ignore_rules_by_tier_and_depth() {
        let root = tempfile::tempdir().expect("root");
        let write = |relative: &str, content: &str| {
            let path = root.path().join(relative);
            fs::create_dir_all(path.parent().expect("parent")).expect("directory");
            fs::write(path, content).expect("file");
        };
        write(".gitignore", "*.log\nlogs/\nsecret.txt\n");
        write(".ignore", "!logs/\n");
        write("app.log", "");
        write("logs/keep.txt", "");
        write("logs/drop.log", "");
        write("src/main.rs", "");
        write("src/.gitignore", "generated/\n!/secret.txt\n");
        write("src/generated/a.rs", "");
        write("src/secret.txt", "");
        write("secret.txt", "");
        write("node_modules/x/index.js", "");
        fs::create_dir_all(root.path().join(".git/info")).expect("git");
        fs::write(root.path().join(".git/info/exclude"), "local.txt\n").expect("exclude");
        write("local.txt", "");
        std::os::unix::fs::symlink(root.path().join("src"), root.path().join("link"))
            .expect("link");

        assert_eq!(
            listing(root.path()),
            [
                ".gitignore",
                ".ignore",
                "logs/",
                "logs/keep.txt",
                "src/",
                "src/.gitignore",
                "src/main.rs",
                "src/secret.txt"
            ]
        );
    }

    #[test]
    fn searches_rank_names_and_scope_to_a_completed_directory() {
        let file = |path: &str, modified_at: f64| Listed {
            path: path.to_owned(),
            name: path
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_owned()
                + if path.ends_with('/') { "/" } else { "" },
            modified_at,
            directory: path.ends_with('/'),
        };
        let files = vec![
            file("src/", 0.0),
            file("src/main.rs", 2.0),
            file("src/lib/", 0.0),
            file("src/lib/mainline.rs", 1.0),
            file("docs/main.md", 3.0),
        ];
        let paths =
            |found: Vec<WorktreeFile>| found.into_iter().map(|file| file.path).collect::<Vec<_>>();
        assert_eq!(
            paths(search(&files, "", 2)),
            ["docs/main.md", "src/main.rs"]
        );
        assert_eq!(
            paths(search(&files, "src/", 10)),
            ["src/lib/", "src/main.rs"]
        );
        let ranked = search(&files, "main", 10);
        // Equal names: the shorter path wins.
        assert_eq!(ranked[0].path, "src/main.rs");
        assert_eq!(ranked[0].matches.as_deref(), Some(&[4, 5, 6, 7][..]));
        assert_eq!(
            paths(search(&files, "src/mainl", 10)),
            ["src/lib/mainline.rs"]
        );
    }

    #[test]
    fn relative_paths_match_node() {
        assert_eq!(
            relative_path(Path::new("/a/b"), Path::new("/a/b/c/d")),
            "c/d"
        );
        assert_eq!(relative_path(Path::new("/a/b"), Path::new("/a/x")), "../x");
        assert_eq!(relative_path(Path::new("/a/b"), Path::new("/a/b")), "");
        assert_eq!(
            lexical_resolve(Path::new("/a/b"), Path::new("../c/./d")),
            Path::new("/a/c/d")
        );
    }
}
