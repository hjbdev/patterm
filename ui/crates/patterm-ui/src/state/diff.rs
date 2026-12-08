//! Worktree diff loading, scope/mode switching, and `FileDiff` assembly.

use patterm_protocol::diffs::{DiffFileContents, DiffFileStatus, DiffScope, DiffSummary};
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

    pub(crate) fn apply_diff_summary(&mut self, rest: &str, summary: DiffSummary) {
        self.diff_loading = false;
        self.diff_error = None;
        self.diff_summary_label = format!(
            "{} files  +{}  -{}{}",
            summary.totals.files,
            summary.totals.additions,
            summary.totals.deletions,
            if summary.truncated { " (truncated)" } else { "" }
        );
        self.diff_file_diffs.clear();

        let (wt_id, scope_str) = rest.split_once(':').unwrap_or((rest, "branch"));
        let Some(net) = &self.net else { return };

        let text_files: Vec<_> = summary
            .files
            .into_iter()
            .filter(|f| !f.binary)
            .take(12)
            .collect();
        if text_files.is_empty() {
            self.diff_state.set_files(Vec::new());
            self.diff_state.set_mode(self.diff_mode);
            return;
        }
        for f in text_files {
            net.send(NetCommand::HttpGet {
                id: format!("diff_file:{wt_id}:{}", f.path),
                path: format!(
                    "/api/worktrees/{}/diff/file?path={}&scope={scope_str}",
                    url_encode_component(wt_id),
                    url_encode_component(&f.path),
                ),
            });
        }
    }

    pub(crate) fn apply_diff_file(&mut self, file: DiffFileContents) {
        if file.binary || file.too_large {
            return;
        }
        let old = file.old_contents.as_deref().unwrap_or("");
        let new = file.new_contents.as_deref().unwrap_or("");
        let old_path = match file.status {
            DiffFileStatus::Added => None,
            _ => file.previous_path.or_else(|| Some(file.path.clone())),
        };
        let new_path = match file.status {
            DiffFileStatus::Deleted => None,
            _ => Some(file.path.clone()),
        };
        let diff = FileDiff::between(old_path, new_path, old, new);
        self.diff_file_diffs.retain(|(p, _)| p != &file.path);
        self.diff_file_diffs.push((file.path, diff));
        let files: Vec<FileDiff> = self.diff_file_diffs.iter().map(|(_, d)| d.clone()).collect();
        self.diff_state.set_files(files);
        self.diff_state.set_mode(self.diff_mode);
    }
}

fn fetch_diff(net: &NetClient, worktree_id: &str, scope: DiffScope) {
    let scope_str = match scope {
        DiffScope::Branch => "branch",
        DiffScope::Uncommitted => "uncommitted",
    };
    net.send(NetCommand::HttpGet {
        id: format!("diff:{worktree_id}:{scope_str}"),
        path: format!(
            "/api/worktrees/{}/diff?scope={scope_str}",
            url_encode_component(worktree_id)
        ),
    });
}
