//! Worktree diff review (`WorktreeDiffDrawer.vue`, Penpot Page 05): a collapsible `w-72`
//! changed-file tree (`DiffFileTree.vue`; a bottom sheet on phones), the open file's bar
//! (path, `2 of 4`, Previous / Next), the `Exclude docs` / `Exclude tests` filters
//! (`DiffViewOptions.vue`), and `rune_kit::diff::DiffView` in Unified & Split modes.

use patterm_protocol::diffs::{DiffFile, DiffFileStatus, DiffScope};
use rune::{Color, El, ScrollSpec, col, icon, row, spacer, text};
use rune_kit::Kit;
use rune_kit::diff::{DiffMode, DiffView};

use crate::components;
use crate::ds::{r, sz, ty};
use crate::state::diff::{TreeRow, dir_name, file_name, status_letter};
use crate::state::{AppState, ConnState};
use crate::theme::{self, icons};

/// `w-72` changed-file tree.
pub const TREE_W: f32 = 288.0;
/// `xl:w-80`: the tree widens on viewports at least [`TREE_XL_MIN`] wide.
pub const TREE_W_XL: f32 = 320.0;
/// Tailwind's `xl` breakpoint.
pub const TREE_XL_MIN: f32 = 1280.0;
/// `rune_kit::diff::DiffView` draws a 44pt header row above each file. Vue renders Pierre
/// with `disableFileHeader: true`, so the diff body is shifted up by this much and clipped:
/// the file bar above is the only file header.
const KIT_FILE_HEADER_H: f32 = 44.0;

/// The tree's width for a viewport `viewport_w` points wide (`w-72 xl:w-80`).
pub fn tree_width(viewport_w: f32) -> f32 {
    if viewport_w >= TREE_XL_MIN { TREE_W_XL } else { TREE_W }
}

pub fn view(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = theme::c();
    let deck = s.settings.appearance.diff_viewer == patterm_protocol::settings::DiffViewer::Deck;
    let active_wt = s.selected_worktree_id.as_deref();
    let wt_branch = active_wt
        .and_then(|id| s.worktrees.iter().find(|w| w.id == id))
        .map(|w| w.branch.clone())
        .unwrap_or_else(|| "worktree".into());
    let scope_label = match s.diff_scope {
        DiffScope::Branch => "since main",
        DiffScope::Uncommitted => "uncommitted changes",
    };
    let stat_label = s.diff_summary_label.replace('-', "−");

    // Vue `WorktreeDiffDrawer.vue:11`: `h-11` (44px), `border-b border-border/60`,
    // GitBranch 14px + branch name (`font-[440]` sans) + scope label + DiffStat (mono, U+2212).
    let mut title_group = row().grow(1.0).min_w(0.0).gap(8.0).center_y();
    if mobile {
        title_group = title_group.child(super::mobile_back_btn());
    } else if !deck {
        title_group = title_group.child(
            components::icon_button(
                "diff-tree-toggle",
                &icons::PANEL_LEFT,
                if s.diff_review.tree_hidden {
                    "Show changed files"
                } else {
                    "Hide changed files"
                },
                28.0,
                |st: &mut AppState| st.diff_review.tree_hidden = !st.diff_review.tree_hidden,
            )
            .help("Changed files"),
        );
    }
    title_group = title_group
        .child(icon(&icons::BRANCH, 14.0).color(c.text_muted))
        .child(
            text(wt_branch)
                .font(ty::ui_control())
                .color(c.primary)
                .shrink()
                .truncate(),
        )
        .children((!mobile).then(|| {
            text(scope_label)
                .font(ty::caption())
                .color(c.text_muted)
                .single_line()
        }))
        .child(
            text(stat_label)
                .font(ty::mono_xs())
                .color(c.text_muted)
                .single_line(),
        );

    let scope_groove = components::diff_seg_groove([
        components::seg_button(
            "Branch",
            s.diff_scope == DiffScope::Branch,
            |st: &mut AppState| {
                st.toggle_diff_scope(DiffScope::Branch);
            },
        ),
        components::seg_button(
            if mobile { "Local" } else { "Uncommitted" },
            s.diff_scope == DiffScope::Uncommitted,
            |st: &mut AppState| {
                st.toggle_diff_scope(DiffScope::Uncommitted);
            },
        ),
    ]);

    // Vue `DiffViewOptions.vue:73-77`: icon segments (`Columns2` / `Rows2`) in `rounded-tab` groove.
    let mode_groove = components::diff_seg_groove([
        row()
            .key("diff-mode-split")
            .role("tab")
            .label("Split diff")
            .help("Split")
            .focusable(true)
            .w(28.0)
            .h(24.0)
            .radius(r::SEG)
            .center()
            .fill(if s.diff_mode == DiffMode::Split {
                c.row_active
            } else {
                rune::Color::TRANSPARENT
            })
            .hover_fill(if s.diff_mode == DiffMode::Split {
                c.row_active
            } else {
                c.row_hover
            })
            .on_press(|st: &mut AppState| st.toggle_diff_mode(DiffMode::Split))
            .child(icon(&icons::COLUMNS_2, 14.0).color(if s.diff_mode == DiffMode::Split {
                c.primary
            } else {
                c.text_muted
            })),
        row()
            .key("diff-mode-unified")
            .role("tab")
            .label("Unified diff")
            .help("Unified")
            .focusable(true)
            .w(28.0)
            .h(24.0)
            .radius(r::SEG)
            .center()
            .fill(if s.diff_mode == DiffMode::Unified {
                c.row_active
            } else {
                rune::Color::TRANSPARENT
            })
            .hover_fill(if s.diff_mode == DiffMode::Unified {
                c.row_active
            } else {
                c.row_hover
            })
            .on_press(|st: &mut AppState| st.toggle_diff_mode(DiffMode::Unified))
            .child(icon(&icons::ROWS_2, 14.0).color(if s.diff_mode == DiffMode::Unified {
                c.primary
            } else {
                c.text_muted
            })),
    ]);

    let filters = exclude_groove(s);
    let mut controls = row().gap(6.0).center_y().child(scope_groove);
    if !mobile {
        controls = controls.child(filters.clone());
    }
    controls = controls.child(mode_groove);
    if mobile {
        controls = controls.w_full().child(spacer());
    }
    controls = controls.child(components::icon_button(
        "diff-refresh",
        &icons::REFRESH,
        if s.diff_loading {
            "Loading diff…"
        } else {
            "Refresh diff"
        },
        28.0,
        |st: &mut AppState| st.refresh_diff(),
    ));

    let toolbar = if mobile {
        col()
            .key("diff-toolbar")
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .py(8.0)
            .gap(8.0)
            .fill(c.surface)
            .border_sides([0.0, 0.0, 1.0, 0.0], c.border_60)
            .child(row().w_full().min_w(0.0).gap(8.0).center_y().child(title_group))
            .child(controls)
            .child(row().w_full().child(filters))
    } else {
        row()
            .key("diff-toolbar")
            .w_full()
            .min_w(0.0)
            .h(sz::DIFF_HEADER_H)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .fill(c.surface)
            .border_sides([0.0, 0.0, 1.0, 0.0], c.border_60)
            .child(title_group)
            .child(controls)
    };

    let main = col()
        .key("diff-main")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .children(file_bar(s, mobile || deck))
        .child(
            col()
                .key("diff-body")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .fill(c.surface)
                .child(diff_body(s, k)),
        );

    let mut body = row()
        .key("diff-split")
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0);
    if !mobile && !deck && !s.diff_review.tree_hidden {
        body = body.child(tree_panel(s, tree_width(s.diff_review.viewport_w)));
    }
    body = body.child(main);

    if (mobile || deck) && s.diff_review.sheet_open {
        layer.push(files_sheet(s));
    }

    col()
        .key("diff-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .on_layout(|st: &mut AppState, rect: [f32; 4]| st.diff_note_pane_rect(rect))
        .child(toolbar)
        .child(body)
}

/// `DiffViewOptions.vue:28-41`: `Exclude docs` / `Exclude tests` toggles (`aria-pressed`,
/// `Check` 12px when on) in a `rounded-tab bg-muted/40 p-0.5` groove.
fn exclude_groove(s: &AppState) -> El {
    components::diff_seg_groove([
        filter_toggle(
            "diff-exclude-docs",
            "Exclude docs",
            "Hide Markdown, text, and other documentation files",
            s.diff_review.exclude_docs,
            |st: &mut AppState| st.diff_toggle_exclude_docs(),
        ),
        filter_toggle(
            "diff-exclude-tests",
            "Exclude tests",
            "Hide tests, specs, fixtures, and snapshots",
            s.diff_review.exclude_tests,
            |st: &mut AppState| st.diff_toggle_exclude_tests(),
        ),
    ])
}

fn filter_toggle(
    key: &str,
    label: &str,
    help: &str,
    on: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = theme::c();
    row()
        .key(key.to_owned())
        .role("button")
        .focusable(true)
        .label(label.to_owned())
        .help(help.to_owned())
        .checked(on)
        .h(24.0)
        .px(8.0)
        .gap(4.0)
        .radius(r::SEG)
        .center()
        .fill(if on { c.row_active } else { Color::TRANSPARENT })
        .hover_fill(if on { c.row_active } else { c.row_hover })
        .press_scale(0.98)
        .on_press(on_press)
        .children(on.then(|| icon(&icons::CHECK, 12.0).color(c.primary)))
        .child(
            text(label.to_owned())
                .font(ty::caption())
                .color(if on { c.primary } else { c.text_muted })
                .single_line(),
        )
}

/// The open file's diff, or why there is none.
fn diff_body(s: &AppState, k: &Kit) -> El {
    let review = &s.diff_review;
    if let Some(note) = review.selected.as_ref().and_then(|p| review.notes.get(p)) {
        return components::empty_state("diff-empty", note.clone(), None, false);
    }
    if s.diff_state.files().is_empty() {
        let message = if s.diff_loading {
            "Loading diff..."
        } else if let Some(err) = &s.diff_error {
            return components::empty_state("diff-empty", err.clone(), None, true);
        } else if !review.files.is_empty() && review.visible().is_empty() {
            "Every changed file is hidden by the filters"
        } else if review.selected.is_some() {
            "Loading diff..."
        } else if s.conn == ConnState::Live || review.files.is_empty() {
            "No diff changes in this scope"
        } else {
            "Loading diff..."
        };
        return components::empty_state("diff-empty", message, None, false);
    }
    // One file header: ours. The kit's own header row (and its sticky copy) sits in the
    // clipped band above the body.
    col()
        .key("diff-kit-clip")
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .clip_rounded(0.0)
        .child(
            DiffView::new(
                |st: &AppState| &st.diff_state,
                |st: &mut AppState| &mut st.diff_state,
            )
            .file_header(|_: &AppState, _, _| rune::el())
            .scroll_bar(true)
            .build(s, k)
            .mt(-KIT_FILE_HEADER_H),
        )
}

/// `WorktreeDiffDrawer.vue` file bar: `h-9 border-b border-border/60`, status chip + path
/// (folder muted, name foreground, mono 12px) + DiffStat, `2 of 4`, Previous / Next.
fn file_bar(s: &AppState, mobile: bool) -> Option<El> {
    let c = theme::c();
    let review = &s.diff_review;
    let file = review.selected_file()?;
    let total = review.visible().len();
    let index = review.selected_index();
    let mut bar = row()
        .key("diff-file-bar")
        .w_full()
        .min_w(0.0)
        .h(sz::BTN_DEFAULT)
        .px(if mobile { 12.0 } else { 16.0 })
        .gap(8.0)
        .center_y()
        .fill(c.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_60);
    if mobile {
        bar = bar.child(
            row()
                .key("diff-files-btn")
                .role("button")
                .focusable(true)
                .label("Show changed files")
                .h(sz::BTN_XS)
                .ml(-4.0)
                .px(8.0)
                .gap(6.0)
                .radius(r::MD)
                .center_y()
                .hover_fill(c.row_hover)
                .press_scale(0.97)
                .on_press(|st: &mut AppState| st.diff_review.sheet_open = true)
                .child(icon(&icons::LIST_TREE, 14.0).color(c.text_muted))
                .child(
                    text(total.to_string())
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                ),
        );
    }
    let dir = dir_name(&file.path);
    let mut path = row()
        .key("diff-file-path")
        .label(file.path.clone())
        .help(file.path.clone())
        .min_w(0.0)
        .shrink()
        .center_y();
    if !dir.is_empty() {
        path = path.child(
            text(format!("{dir}/"))
                .font(ty::mono_xs())
                .color(c.text_muted)
                .min_w(0.0)
                .shrink()
                .truncate(),
        );
    }
    path = path.child(
        text(file_name(&file.path).to_owned())
            .font(ty::mono_xs())
            .color(c.primary)
            .single_line(),
    );
    bar = bar
        .child(status_chip(file.status))
        .child(path)
        .children((!file.binary).then(|| diff_stat(file.additions, file.deletions)))
        .child(spacer());
    if !mobile {
        bar = bar.child(
            text(format!("{} of {total}", index.map_or(0, |i| i + 1)))
                .key("diff-file-counter")
                .font(ty::caption())
                .color(c.text_muted)
                .mr(4.0)
                .single_line(),
        );
    }
    let at_start = index.is_none_or(|i| i == 0);
    let at_end = index.is_none_or(|i| i + 1 >= total);
    bar = bar
        .child(step_button(
            "diff-prev-file",
            &icons::CHEVRON_LEFT,
            "Previous file",
            at_start,
            -1,
        ))
        .child(step_button(
            "diff-next-file",
            &icons::CHEVRON_RIGHT,
            "Next file",
            at_end,
            1,
        ));
    Some(bar)
}

fn step_button(
    key: &str,
    glyph: &'static rune::Icon,
    label: &str,
    disabled: bool,
    delta: i32,
) -> El {
    let c = theme::c();
    let mut btn = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .focusable(!disabled)
        .w(sz::BTN_XS)
        .h(sz::BTN_XS)
        .radius(r::MD)
        .center()
        .opacity(if disabled { 0.5 } else { 1.0 })
        .child(icon(glyph, 16.0).color(c.text_muted));
    if !disabled {
        btn = btn
            .hover_fill(c.row_hover)
            .press_scale(0.95)
            .on_press(move |st: &mut AppState| st.diff_step(delta));
    }
    btn
}

/// `DiffFileStatus.vue`: `h-4 w-4 rounded-[4px]` letter chip tinted by status.
fn status_chip(status: DiffFileStatus) -> El {
    let c = theme::c();
    let tint = match status {
        DiffFileStatus::Added => c.success,
        DiffFileStatus::Deleted => c.diff_remove,
        DiffFileStatus::Renamed | DiffFileStatus::Copied => crate::ds::diff_c().modified,
        DiffFileStatus::Modified | DiffFileStatus::TypeChanged => c.warning,
    };
    let label = match status {
        DiffFileStatus::Added => "Added",
        DiffFileStatus::Deleted => "Deleted",
        DiffFileStatus::Renamed => "Renamed",
        DiffFileStatus::Copied => "Copied",
        DiffFileStatus::TypeChanged => "Type changed",
        DiffFileStatus::Modified => "Modified",
    };
    row()
        .role("img")
        .label(label)
        .w(16.0)
        .h(16.0)
        .radius(r::BASE)
        .center()
        .fill(tint.alpha(0.10))
        .child(
            text(status_letter(status))
                .font(ty::status_chip())
                .color(tint)
                .single_line(),
        )
}

/// `DiffStat.vue`: `+N` in diff-add, `−N` (U+2212) in diff-remove.
fn diff_stat(additions: u64, deletions: u64) -> El {
    let c = theme::c();
    row()
        .label(format!("{additions} additions, {deletions} deletions"))
        .gap(6.0)
        .center_y()
        .child(
            text(format!("+{additions}"))
                .font(ty::diff_stat())
                .color(c.success)
                .single_line(),
        )
        .child(
            text(format!("\u{2212}{deletions}"))
                .font(ty::diff_stat())
                .color(c.diff_remove)
                .single_line(),
        )
}

/// The desktop `aside` (`w-72 xl:w-80 border-r border-border/60`): `Files` + count, the tree, and
/// the filter footnote.
fn tree_panel(s: &AppState, width: f32) -> El {
    let c = theme::c();
    col()
        .key("diff-tree")
        .w(width)
        .h_full()
        .min_h(0.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], c.border_60)
        .child(
            row()
                .key("diff-tree-head")
                .w_full()
                .h(sz::BTN_DEFAULT)
                .px(12.0)
                .center_y()
                .child(text("Files").font(ty::caption()).color(c.text_muted).single_line())
                .child(spacer())
                .child(
                    text(s.diff_review.visible().len().to_string())
                        .key("diff-tree-count")
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                ),
        )
        .child(
            col()
                .key("diff-tree-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(tree_rows(s)),
        )
        .children(s.diff_review.footnote().map(|note| {
            text(note)
                .key("diff-tree-footnote")
                .w_full()
                .px(12.0)
                .py(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], c.border_60)
                .font(ty::caption())
                .color(c.text_muted)
                .wrap()
        }))
}

/// `DiffFileTree.vue`: `h-7` rows, `text-[13px]`, indent `depth * 12 + 10`, selected
/// `bg-primary/10`, deleted names struck through, folder chevrons turning `rotate-90` open.
fn tree_rows(s: &AppState) -> El {
    let c = theme::c();
    let selected = s.diff_review.selected.as_deref();
    col()
        .key("diff-tree-rows")
        .role("tree")
        .label("Changed files")
        .w_full()
        .py(4.0)
        .children(s.diff_review.tree_rows().into_iter().map(|row_kind| match row_kind {
            TreeRow::Dir { path, open } => {
                let toggle = path.clone();
                row()
                    .key(format!("diff-dir-{path}"))
                    .role("treeitem")
                    .focusable(true)
                    .label(path.clone())
                    .expanded(open)
                    .w_full()
                    .min_w(0.0)
                    .h(sz::BTN_XS)
                    .pl(10.0)
                    .pr(12.0)
                    .gap(6.0)
                    .center_y()
                    .hover_fill(c.muted.alpha(0.40))
                    .on_press(move |st: &mut AppState| st.diff_toggle_dir(&toggle))
                    .child(
                        icon(&icons::CHEVRON_RIGHT, 14.0)
                            .key("chevron")
                            .color(c.text_muted)
                            .rotate(if open { std::f32::consts::FRAC_PI_2 } else { 0.0 })
                            .rotate_motion(crate::motion::ACCORDION),
                    )
                    .child(
                        text(path)
                            .font(ty::tree_row())
                            .color(c.text_muted)
                            .min_w(0.0)
                            .shrink()
                            .truncate(),
                    )
            }
            TreeRow::File { file, depth } => tree_file_row(file, depth, selected == Some(file.path.as_str())),
        }))
}

fn tree_file_row(file: &DiffFile, depth: usize, selected: bool) -> El {
    let c = theme::c();
    let name = file_name(&file.path).to_owned();
    let deleted = file.status == DiffFileStatus::Deleted;
    let path = file.path.clone();
    let mut label = text(name.clone())
        .font(ty::tree_row())
        .color(if selected { c.primary } else { c.text_muted })
        .grow(1.0)
        .min_w(0.0)
        .truncate();
    if deleted {
        label = label.strike(0, name.len(), Some(c.text_muted.alpha(0.60)));
    }
    row()
        .key(format!("diff-file-{}", file.path))
        .role("treeitem")
        .focusable(true)
        .label(file.path.clone())
        .help(file.path.clone())
        .a11y_selected(selected)
        .w_full()
        .min_w(0.0)
        .h(sz::BTN_XS)
        .pl(depth as f32 * 12.0 + 10.0)
        .pr(12.0)
        .gap(6.0)
        .center_y()
        .fill(if selected { c.row_active } else { Color::TRANSPARENT })
        .hover_fill(if selected { c.row_active } else { c.muted.alpha(0.40) })
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.diff_select(&path);
        })
        .child(status_chip(file.status))
        .child(label)
        .child(if file.binary {
            text("binary")
                .font(ty::diff_stat())
                .color(c.text_muted)
                .single_line()
        } else {
            diff_stat(file.additions, file.deletions).opacity(0.8)
        })
}

/// Phones: the changed files in a bottom sheet (`Sheet side="left"` in Vue).
fn files_sheet(s: &AppState) -> El {
    let mut children = vec![tree_rows(s)];
    if let Some(note) = s.diff_review.footnote() {
        let c = theme::c();
        children.insert(
            0,
            text(note)
                .w_full()
                .font(ty::caption())
                .color(c.text_muted)
                .wrap(),
        );
    }
    components::bottom_sheet(
        "diff-files",
        "Changed files",
        s.sheet_bottom_inset(),
        |st: &mut AppState| st.diff_review.sheet_open = false,
        children,
    )
    .on_escape(|st: &mut AppState, tx| {
        tx.instant();
        st.diff_review.sheet_open = false;
    })
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use crate::state::{AppState, MobileScreen, MobileSection, Tab};

    const STAT: &str = "resources/js/Components/DiffStat.vue";
    const VUE: &str = "resources/js/Components/WorktreeFileDiff.vue";
    const THEME: &str = "resources/js/lib/diffTheme.ts";
    const DOCS: &str = "docs/diff-review.md";
    const TESTS: &str = "tests/worktreeDiff.test.ts";

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn live(rt: &Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn open(size: (f32, f32)) -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.tab = Tab::Diff;
        state.mobile_screen = MobileScreen::Detail;
        state.shell.mobile_section = MobileSection::Diff;
        let mut rt = Runtime::new(state, crate::views::view, size, Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    fn selected(rt: &Runtime<AppState>) -> Option<String> {
        rt.state.diff_review.selected.clone()
    }

    #[test]
    fn correctness_review_layout_switches_the_actual_tree() {
        use patterm_protocol::settings::DiffViewer;
        let mut rt = open((1280.0, 800.0));
        assert!(live(&rt, "diff-tree").is_some());
        rt.update(|s, _| s.settings_set_diff_viewer(DiffViewer::Deck));
        settle(&mut rt);
        assert!(live(&rt, "diff-tree").is_none());
        assert_eq!(selected(&rt).as_deref(), Some(VUE));
    }

    #[test]
    fn file_tree_selects_steps_and_collapses_folders() {
        let mut rt = open((1280.0, 800.0));
        let tree = live(&rt, "diff-tree").expect("the desktop tree is open");
        assert!((tree.target[2] - 320.0).abs() < 1.0, "xl:w-80 tree: {:?}", tree.target);
        assert_eq!(selected(&rt).as_deref(), Some(VUE));
        assert_eq!(rt.state.diff_review.visible().len(), 7);
        assert!(live(&rt, &format!("diff-file-{THEME}")).is_some(), "deleted files stay listed");

        rt.click(&format!("diff-file-{STAT}"));
        settle(&mut rt);
        assert_eq!(selected(&rt).as_deref(), Some(STAT));
        assert_eq!(rt.state.diff_review.selected_index(), Some(0));

        // Previous stops at the first file; Next walks the visible order.
        rt.click("diff-prev-file");
        settle(&mut rt);
        assert_eq!(selected(&rt).as_deref(), Some(STAT));
        rt.click("diff-next-file");
        settle(&mut rt);
        assert_eq!(selected(&rt).as_deref(), Some(VUE));

        // Collapsing a folder hides its files; selecting one reveals it again.
        let dir = "resources/js/lib";
        rt.click(&format!("diff-dir-{dir}"));
        settle(&mut rt);
        assert!(live(&rt, &format!("diff-file-{THEME}")).is_none());
        rt.update(|s, _| s.diff_select(THEME));
        settle(&mut rt);
        assert!(live(&rt, &format!("diff-file-{THEME}")).is_some());

        // The panel toggle hides the tree; the file bar keeps working.
        rt.click("diff-tree-toggle");
        settle(&mut rt);
        assert!(live(&rt, "diff-tree").is_none());
        assert!(live(&rt, "diff-file-bar").is_some());
    }

    #[test]
    fn tree_is_w72_below_the_xl_breakpoint() {
        let rt = open((1200.0, 800.0));
        let tree = live(&rt, "diff-tree").expect("the desktop tree is open");
        assert!((tree.target[2] - 288.0).abs() < 1.0, "w-72 tree: {:?}", tree.target);
    }

    #[test]
    fn one_file_header_sits_above_the_diff() {
        let mut rt = open((1280.0, 800.0));
        let toolbar = live(&rt, "diff-toolbar").expect("toolbar");
        assert!((toolbar.target[3] - 44.0).abs() < 0.5, "h-11 toolbar: {:?}", toolbar.target);
        let bar = live(&rt, "diff-file-bar").expect("file bar");
        assert!((bar.target[3] - 36.0).abs() < 0.5, "h-9 file bar: {:?}", bar.target);
        let clip = live(&rt, "diff-kit-clip").expect("diff body");
        let bar_bottom = bar.target[1] + bar.target[3];
        assert!((clip.target[1] - bar_bottom).abs() < 0.5, "body starts under the bar");
        // The kit's own 44pt header row is laid out in the clipped band above the body.
        let kit = live(&rt, "diff").expect("kit diff view");
        assert!((clip.target[1] - kit.target[1] - 44.0).abs() < 0.5, "{:?} {:?}", clip.target, kit.target);
        assert!((kit.target[1] + kit.target[3] - clip.target[1] - clip.target[3]).abs() < 0.5);

        let split = live(&rt, "diff-mode-split").expect("split segment");
        assert!((split.target[2] - 28.0).abs() < 0.5, "w-7 segment: {:?}", split.target);

        // No open file, no file bar.
        rt.update(|s, _| {
            s.diff_review.selected = None;
            s.show_selected_diff();
        });
        settle(&mut rt);
        assert!(live(&rt, "diff-file-bar").is_none());
    }

    #[test]
    fn exclude_toggles_filter_files_and_reselect_a_hidden_one() {
        let mut rt = open((1280.0, 800.0));
        rt.update(|s, _| s.diff_select(DOCS));
        settle(&mut rt);
        assert!(live(&rt, "diff-tree-footnote").is_none(), "nothing hidden yet");

        rt.click("diff-exclude-docs");
        settle(&mut rt);
        assert!(rt.state.diff_review.exclude_docs);
        assert_eq!(rt.state.diff_review.visible().len(), 6);
        assert_eq!(rt.state.diff_review.hidden_count(), 1);
        assert!(live(&rt, &format!("diff-file-{DOCS}")).is_none());
        let now = selected(&rt).expect("a file stays open");
        assert_ne!(now, DOCS, "hiding the open file opens one still shown");
        assert!(live(&rt, "diff-tree-footnote").is_some());

        rt.click("diff-exclude-tests");
        settle(&mut rt);
        assert_eq!(rt.state.diff_review.visible().len(), 5);
        assert!(live(&rt, &format!("diff-file-{TESTS}")).is_none());

        rt.click("diff-exclude-docs");
        rt.click("diff-exclude-tests");
        settle(&mut rt);
        assert_eq!(rt.state.diff_review.visible().len(), 7);
        assert!(live(&rt, "diff-tree-footnote").is_none());
    }

    #[test]
    fn live_state_starts_without_slice_demo_data() {
        let s = AppState::live();
        assert!(s.diff_review.files.is_empty() && s.diff_review.selected.is_none());
        assert!(s.diff_file_diffs.is_empty());
        assert!(s.conversation.attachments.is_empty());
        assert!(s.conversation.notifies.is_empty());
        assert!(s.conversation.commands().is_empty());
        assert!(!s.conversation.drawer.open);
    }

    #[test]
    fn phone_opens_the_file_list_as_a_sheet() {
        let mut rt = open((390.0, 844.0));
        assert!(live(&rt, "diff-tree").is_none(), "no side panel on a phone");
        rt.click("diff-files-btn");
        settle(&mut rt);
        assert!(rt.state.diff_review.sheet_open);
        assert!(live(&rt, &format!("diff-file-{STAT}")).is_some());
        rt.click(&format!("diff-file-{STAT}"));
        settle(&mut rt);
        assert!(!rt.state.diff_review.sheet_open, "choosing a file closes the sheet");
        assert_eq!(selected(&rt).as_deref(), Some(STAT));
        let bar = live(&rt, "diff-file-bar").expect("file bar");
        assert!(bar.target[0] >= 0.0 && bar.target[0] + bar.target[2] <= 390.5);
    }
}
