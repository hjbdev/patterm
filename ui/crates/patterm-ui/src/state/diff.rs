//! Worktree diff loading, scope/mode switching, and `FileDiff` assembly.

use std::collections::{HashMap, HashSet};

use patterm_protocol::diffs::{DiffFile, DiffFileContents, DiffFileStatus, DiffScope, DiffSummary};
use rune_kit::diff::{DiffMode, FileDiff};

use super::types::ConnState;
use super::{AppState, url_encode_component};
use crate::net::{NetClient, NetCommand};

impl AppState {
    pub fn ensure_diff_loaded(&mut self) {
        let Some(net) = self.net.clone() else { return };
        if self.conn != ConnState::Live {
            return;
        }
        let Some(wt_id) = self.selected_worktree_id.clone() else {
            return;
        };
        if self.diff_loaded_for.as_ref() == Some(&(wt_id.clone(), self.diff_scope)) {
            return;
        }
        self.diff_loaded_for = Some((wt_id.clone(), self.diff_scope));
        self.diff_loading = true;
        self.diff_error = None;
        fetch_diff(&net, &wt_id, self.diff_scope);
    }

    pub fn toggle_diff_scope(&mut self, scope: DiffScope) {
        if self.diff_scope == scope {
            return;
        }
        self.diff_scope = scope;
        self.diff_loaded_for = None;
        self.diff_error = None;
        if let (Some(net), Some(wt)) = (&self.net, &self.selected_worktree_id) {
            if self.conn == ConnState::Live {
                self.diff_loaded_for = Some((wt.clone(), scope));
                fetch_diff(net, wt, scope);
                self.diff_loading = true;
            }
        }
    }

    pub fn toggle_diff_mode(&mut self, mode: DiffMode) {
        self.diff_mode = mode;
        self.diff_state.set_mode(mode);
    }

    pub fn refresh_diff(&mut self) {
        self.diff_error = None;
        if let (Some(net), Some(wt)) = (&self.net, &self.selected_worktree_id) {
            if self.conn == ConnState::Live {
                self.diff_loaded_for = Some((wt.clone(), self.diff_scope));
                fetch_diff(net, wt, self.diff_scope);
                self.diff_loading = true;
            }
        }
    }

    pub(super) fn expects_diff(&self, rest: &str) -> bool {
        self.diff_loaded_for.as_ref().is_some_and(|(worktree, scope)| {
            rest.rsplit_once(':') == Some((worktree.as_str(), scope_name(*scope)))
        })
    }

    pub(crate) fn apply_diff_summary(&mut self, rest: &str, summary: DiffSummary) {
        self.diff_loading = false;
        self.diff_error = None;
        self.diff_summary_label = format!(
            "{} files  +{}  -{}{}",
            summary.totals.files,
            summary.totals.additions,
            summary.totals.deletions,
            if summary.truncated {
                " (truncated)"
            } else {
                ""
            }
        );
        self.diff_file_diffs.clear();
        self.diff_review.notes.clear();
        self.diff_review.truncated = summary.truncated;
        self.diff_review.base =
            summary.base.reference.filter(|_| summary.scope == DiffScope::Branch);
        let (wt_id, scope_str) = rest.rsplit_once(':').unwrap_or((rest, "branch"));
        self.diff_review.source = Some((wt_id.to_owned(), scope_str.to_owned()));
        self.diff_review.files = summary.files;
        let keep = self
            .diff_review
            .selected
            .clone()
            .filter(|path| self.diff_review.visible().iter().any(|f| &f.path == path));
        self.diff_review.selected =
            keep.or_else(|| self.diff_review.visible().first().map(|f| f.path.clone()));
        self.show_selected_diff();
    }

    fn diff_file_reply_matches<'a>(&self, rest: &'a str) -> Option<&'a str> {
        let (worktree, scope) = self.diff_review.source.as_ref()?;
        // Both a paired worktree ID and a file path can contain colons.
        rest.strip_prefix(worktree)?
            .strip_prefix(':')?
            .strip_prefix(scope)?
            .strip_prefix(':')
    }

    pub(crate) fn on_diff_file_failed(&mut self, rest: &str, error: String) {
        let Some(path) = self.diff_file_reply_matches(rest).map(str::to_owned) else {
            return;
        };
        self.diff_review.notes.insert(path.clone(), error);
        if self.diff_review.selected.as_deref() == Some(path.as_str()) {
            self.diff_state.set_files(Vec::new());
        }
    }

    pub(crate) fn apply_diff_file(&mut self, rest: &str, file: DiffFileContents) {
        if self.diff_file_reply_matches(rest).is_none() {
            return;
        }
        if file.binary {
            self.diff_review.notes.insert(file.path.clone(), "Binary file not shown".into());
        } else if file.too_large {
            self.diff_review
                .notes
                .insert(file.path.clone(), "This file is too large to show".into());
        } else {
            let old = file.old_contents.as_deref().unwrap_or("");
            let new = file.new_contents.as_deref().unwrap_or("");
            let old_path = match file.status {
                DiffFileStatus::Added => None,
                _ => file.previous_path.clone().or_else(|| Some(file.path.clone())),
            };
            let new_path = match file.status {
                DiffFileStatus::Deleted => None,
                _ => Some(file.path.clone()),
            };
            let diff = FileDiff::between(old_path, new_path, old, new);
            self.diff_file_diffs.retain(|(p, _)| p != &file.path);
            self.diff_file_diffs.push((file.path.clone(), diff));
        }
        if self.diff_review.selected.as_deref() == Some(file.path.as_str()) {
            self.show_selected_diff();
        }
    }

    /// Shows the selected file in the diff body, fetching its contents the first time.
    pub(crate) fn show_selected_diff(&mut self) {
        let Some(path) = self.diff_review.selected.clone() else {
            self.diff_state.set_files(Vec::new());
            return;
        };
        if let Some((_, diff)) = self.diff_file_diffs.iter().find(|(p, _)| p == &path) {
            self.diff_state.set_files(vec![diff.clone()]);
            self.diff_state.set_mode(self.diff_mode);
            return;
        }
        self.diff_state.set_files(Vec::new());
        if self.diff_review.notes.contains_key(&path) {
            return;
        }
        let binary = self.diff_review.files.iter().any(|f| f.path == path && f.binary);
        if binary {
            self.diff_review.notes.insert(path, "Binary file not shown".into());
            return;
        }
        let (Some(net), Some((wt_id, scope))) = (&self.net, &self.diff_review.source) else {
            return;
        };
        if self.conn != ConnState::Live {
            return;
        }
        net.send(NetCommand::HttpGet {
            id: format!("diff_file:{wt_id}:{scope}:{path}"),
            path: format!(
                "/api/worktrees/{}/diff/file?path={}&scope={scope}",
                url_encode_component(wt_id),
                url_encode_component(&path),
            ),
        });
    }

    /// Opens `path` from the file tree or file bar.
    pub fn diff_select(&mut self, path: &str) {
        self.diff_review.selected = Some(path.to_owned());
        self.diff_review.sheet_open = false;
        // Reveal it when it sits in a collapsed folder.
        let dir = dir_name(path).to_owned();
        self.diff_review.collapsed_dirs.remove(&dir);
        self.show_selected_diff();
    }

    /// Previous (`-1`) or next (`1`) visible file.
    pub fn diff_step(&mut self, delta: i32) {
        let visible: Vec<String> =
            self.diff_review.visible().iter().map(|f| f.path.clone()).collect();
        if visible.is_empty() {
            return;
        }
        let current = self.diff_review.selected_index().unwrap_or(0) as i32;
        let next = (current + delta).clamp(0, visible.len() as i32 - 1) as usize;
        if Some(next) != self.diff_review.selected_index() {
            self.diff_select(&visible[next]);
        }
    }

    pub fn diff_toggle_exclude_docs(&mut self) {
        self.diff_review.exclude_docs = !self.diff_review.exclude_docs;
        self.diff_reselect_after_filter();
    }

    pub fn diff_toggle_exclude_tests(&mut self) {
        self.diff_review.exclude_tests = !self.diff_review.exclude_tests;
        self.diff_reselect_after_filter();
    }

    /// A filter hid the open file: open the first file still shown.
    fn diff_reselect_after_filter(&mut self) {
        if self.diff_review.selected_index().is_none() {
            self.diff_review.selected = self.diff_review.visible().first().map(|f| f.path.clone());
            self.show_selected_diff();
        }
    }

    /// Records where the diff pane sits, to size the file tree for the window (`xl:w-80`).
    /// The pane ends 8pt before the window edge, or before the 304pt context sidebar.
    pub fn diff_note_pane_rect(&mut self, [x, _, w, _]: [f32; 4]) {
        let sidebar = if self.context.sidebar_open {
            304.0
        } else {
            0.0
        };
        let viewport = x + w + 8.0 + sidebar;
        if (viewport - self.diff_review.viewport_w).abs() > 0.5 {
            self.diff_review.viewport_w = viewport;
        }
    }

    pub fn diff_toggle_dir(&mut self, dir: &str) {
        if !self.diff_review.collapsed_dirs.remove(dir) {
            self.diff_review.collapsed_dirs.insert(dir.to_owned());
        }
    }

    /// Clears every loaded diff, as on a worktree switch or live hydration.
    pub(crate) fn reset_diff(&mut self) {
        self.diff_loaded_for = None;
        self.diff_loading = false;
        self.diff_file_diffs.clear();
        self.diff_summary_label = "No changes".into();
        self.diff_error = None;
        self.diff_state.set_files(Vec::new());
        let review = std::mem::take(&mut self.diff_review);
        // View preferences outlive the data.
        self.diff_review = DiffReview {
            exclude_docs: review.exclude_docs,
            exclude_tests: review.exclude_tests,
            tree_hidden: review.tree_hidden,
            viewport_w: review.viewport_w,
            ..DiffReview::default()
        };
    }
}

/// The changed-file list beside the diff (`DiffFileTree.vue`), its filters
/// (`DiffViewOptions.vue`) and the open file (`WorktreeDiffDrawer.vue`).
#[derive(Default)]
pub struct DiffReview {
    /// Every changed file the summary listed, sorted by path.
    pub files: Vec<DiffFile>,
    /// The open file's path.
    pub selected: Option<String>,
    pub exclude_docs: bool,
    pub exclude_tests: bool,
    /// The desktop file tree is collapsed.
    pub tree_hidden: bool,
    /// The phone changed-files sheet is open.
    pub sheet_open: bool,
    /// The window width the pane was last laid out in, for the tree's `xl:w-80`.
    pub viewport_w: f32,
    pub collapsed_dirs: HashSet<String>,
    /// Why a file's contents are not shown (binary, too large).
    pub notes: HashMap<String, String>,
    /// Some untracked files were not listed.
    pub truncated: bool,
    /// The branch a Branch diff starts from, when the server found one.
    pub base: Option<String>,
    /// The worktree and scope the files came from, for per-file fetches.
    source: Option<(String, String)>,
}

/// One row of the file tree: a folder heading or a file under it.
pub enum TreeRow<'a> {
    Dir { path: String, open: bool },
    File { file: &'a DiffFile, depth: usize },
}

impl DiffReview {
    /// The files the filters leave.
    pub fn visible(&self) -> Vec<&DiffFile> {
        self.files
            .iter()
            .filter(|f| !(self.exclude_docs && f.docs) && !(self.exclude_tests && f.tests))
            .collect()
    }

    pub fn hidden_count(&self) -> usize {
        self.files.len() - self.visible().len()
    }

    /// The open file's place among the visible files.
    pub fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_deref()?;
        self.visible().iter().position(|f| f.path == selected)
    }

    pub fn selected_file(&self) -> Option<&DiffFile> {
        let selected = self.selected.as_deref()?;
        self.files.iter().find(|f| f.path == selected)
    }

    /// Visible files grouped under their folders, in path order.
    pub fn tree_rows(&self) -> Vec<TreeRow<'_>> {
        let mut visible = self.visible();
        visible.sort_by(|a, b| {
            (dir_name(&a.path), file_name(&a.path)).cmp(&(dir_name(&b.path), file_name(&b.path)))
        });
        let mut rows = Vec::new();
        let mut current: Option<&str> = None;
        for file in visible {
            let dir = dir_name(&file.path);
            if dir.is_empty() {
                rows.push(TreeRow::File { file, depth: 0 });
                continue;
            }
            if current != Some(dir) {
                current = Some(dir);
                rows.push(TreeRow::Dir {
                    path: dir.to_owned(),
                    open: !self.collapsed_dirs.contains(dir),
                });
            }
            if !self.collapsed_dirs.contains(dir) {
                rows.push(TreeRow::File { file, depth: 1 });
            }
        }
        rows
    }

    /// `"3 hidden by filters · some untracked files not listed"`.
    pub fn footnote(&self) -> Option<String> {
        let mut parts = Vec::new();
        let hidden = self.hidden_count();
        if hidden > 0 {
            parts.push(format!("{hidden} hidden by filters"));
        }
        if self.truncated {
            parts.push("some untracked files not listed".to_owned());
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// Offline fixture matching Penpot Page 05: modified, deleted and added files, plus a
    /// doc and a test the filters hide. Returns the review and every file's diff.
    pub fn demo() -> (DiffReview, Vec<(String, FileDiff)>) {
        let specs: [(&str, DiffFileStatus, &str, &str, bool, bool); 7] = [
            (
                "resources/js/Components/DiffStat.vue",
                DiffFileStatus::Modified,
                DIFFSTAT_OLD,
                DIFFSTAT_NEW,
                false,
                false,
            ),
            (
                "resources/js/Components/WorktreeFileDiff.vue",
                DiffFileStatus::Modified,
                FILE_DIFF_OLD,
                FILE_DIFF_NEW,
                false,
                false,
            ),
            (
                "resources/js/lib/diffTheme.ts",
                DiffFileStatus::Deleted,
                DIFF_THEME_OLD,
                "",
                false,
                false,
            ),
            (
                "resources/js/lib/worktreeDiff.ts",
                DiffFileStatus::Added,
                "",
                WORKTREE_DIFF_NEW,
                false,
                false,
            ),
            (
                "docs/diff-review.md",
                DiffFileStatus::Added,
                "",
                DOCS_NEW,
                true,
                false,
            ),
            (
                "tests/worktreeDiff.test.ts",
                DiffFileStatus::Added,
                "",
                TESTS_NEW,
                false,
                true,
            ),
            (
                "ui/crates/patterm-ui/src/terminal/compositor.rs",
                DiffFileStatus::Modified,
                COMPOSITOR_OLD,
                COMPOSITOR_NEW,
                false,
                false,
            ),
        ];
        let mut files = Vec::new();
        let mut diffs = Vec::new();
        for (path, status, old, new, docs, tests) in specs {
            let old_path = (status != DiffFileStatus::Added).then(|| path.to_owned());
            let new_path = (status != DiffFileStatus::Deleted).then(|| path.to_owned());
            let diff = FileDiff::between(old_path, new_path, old, new);
            files.push(DiffFile {
                path: path.to_owned(),
                previous_path: None,
                status,
                additions: diff.additions() as u64,
                deletions: diff.deletions() as u64,
                binary: false,
                untracked: false,
                docs,
                tests,
                version: format!("demo-{path}"),
            });
            diffs.push((path.to_owned(), diff));
        }
        let review = DiffReview {
            files,
            selected: Some("resources/js/Components/WorktreeFileDiff.vue".into()),
            base: Some("main".into()),
            ..DiffReview::default()
        };
        (review, diffs)
    }
}

/// The folder part of a path (`""` at the root).
pub fn dir_name(path: &str) -> &str {
    path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
}

pub fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map(|(_, name)| name).unwrap_or(path)
}

/// `M`/`A`/`D`/`R`/`C`/`T` for a file's status chip.
pub fn status_letter(status: DiffFileStatus) -> &'static str {
    match status {
        DiffFileStatus::Added => "A",
        DiffFileStatus::Modified => "M",
        DiffFileStatus::Deleted => "D",
        DiffFileStatus::Renamed => "R",
        DiffFileStatus::Copied => "C",
        DiffFileStatus::TypeChanged => "T",
    }
}

const DIFFSTAT_OLD: &str = "<template>\n  <span class=\"inline-flex items-center gap-1.5 font-mono\">\n    <span class=\"text-diff-add\">+{{ additions }}</span>\n    <span class=\"text-diff-remove\">-{{ deletions }}</span>\n  </span>\n</template>\n";
const DIFFSTAT_NEW: &str = "<template>\n  <span class=\"inline-flex shrink-0 items-center gap-1.5 font-mono tabular-nums\">\n    <span class=\"text-diff-add\" aria-hidden=\"true\">+{{ formatDiffCount(additions) }}</span>\n    <span class=\"text-diff-remove\" aria-hidden=\"true\">−{{ formatDiffCount(deletions) }}</span>\n  </span>\n</template>\n";
const FILE_DIFF_OLD: &str = "<style scoped>\n.worktree-file-diff :deep(diffs-container) {\n  --diffs-bg: hsl(var(--background));\n  --diffs-font-size: 12px;\n  --diffs-line-height: 18px;\n}\n</style>\n";
const FILE_DIFF_NEW: &str = "<style scoped>\n.worktree-file-diff :deep(diffs-container) {\n  --diffs-bg: hsl(var(--background));\n  --diffs-font-size: 12.5px;\n  --diffs-line-height: 20px;\n  --diffs-header-font-family: var(--patterm-ui-font-family);\n}\n</style>\n";
const DIFF_THEME_OLD: &str = "// Pierre's colours, copied before the theme shipped them.\nexport const diffTheme = {\n  addition: '#1f3428',\n  deletion: '#40201d',\n  additionWord: '#1a513a',\n  deletionWord: '#662324',\n};\n";
const WORKTREE_DIFF_NEW: &str = "export interface DiffFilters { excludeDocs: boolean; excludeTests: boolean }\n\nexport function filterDiffFiles<T extends { docs: boolean; tests: boolean }>(files: T[], filters: DiffFilters): T[] {\n  return files.filter((file) => !(filters.excludeDocs && file.docs) && !(filters.excludeTests && file.tests));\n}\n\nexport function directoryName(path: string): string {\n  const index = path.lastIndexOf('/');\n  return index < 0 ? '' : path.slice(0, index);\n}\n\nexport function fileName(path: string): string {\n  return path.slice(path.lastIndexOf('/') + 1);\n}\n";
const DOCS_NEW: &str = "# Diff review\n\nThe review lists changed files beside the open file.\nExclude docs and Exclude tests hide those files.\n";
const TESTS_NEW: &str = "import { filterDiffFiles } from '../resources/js/lib/worktreeDiff';\n\ntest('hides docs', () => {\n  expect(filterDiffFiles([{ docs: true, tests: false }], { excludeDocs: true, excludeTests: false })).toEqual([]);\n});\n";
const COMPOSITOR_OLD: &str = "impl Compositor<AppState> for TerminalCompositor {\n    fn animating(&self) -> bool {\n        true\n    }\n}\n";
const COMPOSITOR_NEW: &str = "impl<S: TerminalProvider + 'static> Compositor<S> for TerminalCompositor {\n    fn animating(&self) -> bool {\n        false // 0% idle GPU & CPU when terminal is at rest\n    }\n    fn draws_own(&self) -> bool {\n        self.drew_terminal\n    }\n}\n";

fn scope_name(scope: DiffScope) -> &'static str {
    match scope {
        DiffScope::Branch => "branch",
        DiffScope::Uncommitted => "uncommitted",
    }
}

fn fetch_diff(net: &NetClient, worktree_id: &str, scope: DiffScope) {
    let scope_str = scope_name(scope);
    net.send(NetCommand::HttpGet {
        id: format!("diff:{worktree_id}:{scope_str}"),
        path: format!(
            "/api/worktrees/{}/diff?scope={scope_str}",
            url_encode_component(worktree_id)
        ),
    });
}
