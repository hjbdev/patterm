//! Streaming agent conversation view styled after Patterm's Vue transcript & floating composer.

use patterm_protocol::context::TodoStatus;
use rune::{Color, Cx, El, GrowthSpec, Icon, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::{Kit, Placement, Popover};

use crate::components;
use crate::components::transcript::{self, SendDelivery, TranscriptHooks, TranscriptItem};
use crate::ds::{r, sz, ty};
use crate::state::palette::ContextPopover;
use crate::state::{AppState, Tab};
use crate::theme::{self, icons};
use crate::views::composer;
use crate::views::conversation_cards;

pub fn view(
    s: &AppState,
    k: &Kit,
    cx: &mut Cx<AppState>,
    mobile: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = theme::c();
    let session = s.active_session();
    let title = session
        .map(|it| it.title.clone())
        .unwrap_or_else(|| "Conversation".into());
    let host = session.and_then(|it| it.host.clone());
    let status_label = session.and_then(|it| it.status_label.clone());

    let active_proj_id = s.selected_project_id.as_deref();
    let proc_count = s
        .processes
        .iter()
        .filter(|p| active_proj_id.is_none_or(|pid| p.project_id == pid))
        .count();

    let h_pad = if mobile { 12.0 } else { 24.0 };

    // Vue `ContextHeader.vue:7-15`: borderless on `#151515`, title `15.5/500` (phone `16/500`)
    // + optional HostBadge + full StatusLabelPill (no status dot beside title).
    let mut title_row = row()
        .key("conv-title-row")
        .w_full()
        .gap(8.0)
        .center_y();
    if mobile {
        title_row = title_row.child(super::mobile_back_btn());
    }
    title_row = title_row
        .child(
            text(title)
                .font(if mobile {
                    ty::context_header_mobile()
                } else {
                    ty::context_header()
                })
                .color(c.primary)
                .shrink()
                .truncate(),
        )
        .children(host.as_ref().map(|h| components::host_badge(h)))
        .children(
            status_label
                .as_ref()
                .map(|label| components::status_label_pill(label, false)),
        );

    let mut chips = row()
        .key("conv-context-chips")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y();
    // Wrapping keeps a 390px phone's strip inside the header instead of clipping its last
    // chip; the agent's state shows in the composer and the docked card, not as a chip.
    chips = chips.flex_wrap();
    let wt_items = popover_worktrees(s);
    if !wt_items.is_empty() {
        let label = if wt_items.len() == 1 {
            "1 worktree".to_owned()
        } else {
            format!("{} worktrees", wt_items.len())
        };
        let open = s.nav.popover == Some(ContextPopover::Worktrees);
        let chip = theme::context_chip(&icons::FOLDER_GIT_2, label, open, |st: &mut AppState| {
            st.toggle_context_popover(ContextPopover::Worktrees)
        })
        .key("conv-chip-worktrees");
        chips = chips.child(context_popover(
            ContextPopover::Worktrees,
            open,
            chip,
            worktree_rows(&wt_items),
            k,
            mobile,
            layer,
        ));
    }
    if proc_count > 0 {
        let label = if proc_count == 1 {
            s.processes
                .iter()
                .find(|p| active_proj_id.is_none_or(|pid| p.project_id == pid))
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "1 server".to_owned())
        } else {
            format!("{proc_count} servers")
        };
        chips = chips.child(theme::context_chip(
            &icons::MONITOR_PLAY,
            label,
            false,
            |st: &mut AppState| {
                st.open_tab(Tab::Terminal);
            },
        ));
    }
    let todo_items = popover_todos(s);
    if !todo_items.is_empty() {
        let label = if todo_items.len() == 1 {
            "1 todo".to_owned()
        } else {
            format!("{} todos", todo_items.len())
        };
        let open = s.nav.popover == Some(ContextPopover::Todos);
        let chip = theme::context_chip(&icons::LIST_TODO, label, open, |st: &mut AppState| {
            st.toggle_context_popover(ContextPopover::Todos)
        })
        .key("conv-chip-todos");
        chips = chips.child(context_popover(
            ContextPopover::Todos,
            open,
            chip,
            todo_rows(&todo_items),
            k,
            mobile,
            layer,
        ));
    }
    chips = chips.child(theme::context_chip(
        &icons::CUBE,
        if s.inline_figure_open {
            "Hide figure"
        } else {
            "Figure"
        },
        s.inline_figure_open,
        |st: &mut AppState| {
            st.inline_figure_open = !st.inline_figure_open;
        },
    ));
    chips = chips.child(add_chip(s.context.sidebar_open));

    let header = col()
        .key("conv-header")
        .w_full()
        .max_w(sz::CONVERSATION_MAX_W)
        .self_center()
        .px(h_pad)
        .pt(if mobile { 6.0 } else { 16.0 })
        .pb(12.0)
        .gap(if mobile { 8.0 } else { 6.0 })
        .fill(c.surface)
        .child(title_row)
        .children(goal_line(s, mobile))
        .child(chips);

    let md_style = theme::patterm_markdown_style(k);
    let items: Vec<TranscriptItem<'_>> = s
        .messages
        .iter()
        .map(|row| {
            let send = if let Some(err) = s.conversation.send_failure(&row.id) {
                SendDelivery::Failed(err)
            } else if s.conversation.is_send_pending(&row.id) {
                SendDelivery::Pending
            } else {
                SendDelivery::Sent
            };
            TranscriptItem { row, send }
        })
        .collect();
    let grouped_rows = transcript::render_grouped(
        &items,
        &s.expanded_rows,
        &md_style,
        mobile,
        TranscriptHooks {
            key_prefix: "",
            show_working_dot: true,
            bot_bubbles: false,
            on_toggle_expand: AppState::toggle_row_expanded,
            on_retry_send: AppState::retry_send,
        },
    );

    let empty_notice = s.messages.is_empty().then(|| {
        let (msg, color) = if s.conversation_loading {
            ("Loading conversation...".to_owned(), c.text_muted)
        } else if let Some(err) = &s.conversation_error {
            (err.clone(), c.danger)
        } else {
            ("No messages yet".to_owned(), c.text_muted)
        };
        col()
            .key("conv-empty")
            .w_full()
            .py(36.0)
            .center()
            .child(
                text(msg)
                    .font(ty::body())
                    .color(color)
                    .wrap(),
            )
    });

    let transcript = col()
        .key("conv-transcript-scroll")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec::stick_bottom())
        .child(
            col()
                .key("conv-transcript-col")
                .w_full()
                .max_w(sz::CONVERSATION_MAX_W)
                .self_center()
                .px(if mobile { 14.0 } else { 24.0 })
                .pt(8.0)
                .pb(20.0)
                .gap(16.0)
                .animated_changes()
                .growth(GrowthSpec::default())
                .children(empty_notice)
                .children(grouped_rows)
                .children(s.inline_figure_open.then(|| {
                    col()
                        .key("conv-inline-figure")
                        .w_full()
                        .min_w(0.0)
                        .pt(4.0)
                        .arrives_whole()
                        .child(s.figure.view(cx))
                })),
        );

    let composer_region = {
        let (window_w, window_h) = cx.window_size();
        let cards_max_h = if conversation_cards::docked(s, mobile) {
            // A docked card stands in for the composer: `max-sm:max-h-[calc(75vh-1rem)]`.
            (window_h * 0.75 - 16.0).max(340.0)
        } else if mobile {
            340.0
        } else {
            (window_h - 320.0).clamp(280.0, 900.0)
        };
        composer::region(s, k, mobile, cards_max_h, window_w < 1080.0, layer)
    };

    col()
        .key("conv-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(header)
        .child(transcript)
        .child(composer_region)
}

/// `ContextHeader.vue` goal line: the recap's one line in `13.5px` muted with a 14px chevron at
/// 50%; pressing it shows the whole line.
fn goal_line(s: &AppState, mobile: bool) -> Option<El> {
    if mobile {
        return None;
    }
    let c = theme::c();
    let goal = s.active_session()?.goal.clone()?;
    let open = s.nav.goal_open;
    let label = text(goal)
        .font(ty::sub_135())
        .color(if open { c.text_soft } else { c.text_muted })
        .shrink()
        .min_w(0.0);
    Some(
        row()
            .key("conv-goal")
            .role("button")
            .label("Goal")
            .focusable(true)
            .min_w(0.0)
            .gap(4.0)
            .items_start()
            .radius(r::BASE)
            .on_press(|st: &mut AppState| st.nav.goal_open = !st.nav.goal_open)
            .child(if open { label.wrap() } else { label.truncate() })
            .child(
                col()
                    .pt(3.0)
                    .child(icon(&icons::CHEVRON_DOWN, 14.0).color(c.text_muted.alpha(0.50))),
            ),
    )
}

/// The `+` chip that adds context (`w-7 h-[30px] rounded-md`).
fn add_chip(open: bool) -> El {
    let c = theme::c();
    row()
        .key("conv-chip-add")
        .role("button")
        .label("Add context")
        .help("Add a todo, scratchpad, link or worktree")
        .focusable(true)
        .w(28.0)
        .h(sz::CONTEXT_CHIP_H)
        .radius(r::MD)
        .center()
        .fill(if open { c.chip_active } else { c.chip_bg })
        .hover_fill(c.chip_hover)
        .press_fill(c.chip_active)
        .press_scale(0.96)
        .on_press(|st: &mut AppState| {
            st.context.sidebar_open = !st.context.sidebar_open;
            if st.context.sidebar_open {
                st.ensure_session_context_loaded();
                st.ensure_context_loaded();
            }
        })
        .child(icon(&icons::PLUS, 14.0).color(c.text_muted))
}

struct WorktreeItem {
    id: String,
    name: String,
    stats: Option<(u64, u64)>,
}

/// The agent's worktrees from its session context, else the project's.
fn popover_worktrees(s: &AppState) -> Vec<WorktreeItem> {
    let short = |branch: &str| branch.rsplit('/').next().unwrap_or(branch).to_owned();
    if !s.context.session_worktrees.is_empty() {
        return s
            .context
            .session_worktrees
            .iter()
            .map(|w| WorktreeItem {
                id: w.id.clone(),
                name: w
                    .branch
                    .as_deref()
                    .map(short)
                    .unwrap_or_else(|| "Detached HEAD".into()),
                stats: s.nav.worktree_stats.get(&w.id).copied(),
            })
            .collect();
    }
    let pid = s.selected_project_id.as_deref();
    s.worktrees
        .iter()
        .filter(|w| pid.is_none_or(|p| w.project_id == p))
        .map(|w| WorktreeItem {
            id: w.id.clone(),
            name: short(&w.branch),
            stats: s.nav.worktree_stats.get(&w.id).copied(),
        })
        .collect()
}

struct TodoItem {
    id: String,
    title: String,
    status: TodoStatus,
    waiting_on: Option<String>,
}

/// The agent's open todos, else the project's open todos.
fn popover_todos(s: &AppState) -> Vec<TodoItem> {
    let source = if s.context.session_todos.is_empty() {
        &s.context.todos
    } else {
        &s.context.session_todos
    };
    source
        .iter()
        .filter(|t| t.status != TodoStatus::Completed)
        .map(|t| TodoItem {
            id: t.id.clone(),
            title: t.title.clone(),
            status: t.status,
            waiting_on: t
                .blocked
                .then(|| t.blockers.iter().find(|b| b.status != TodoStatus::Completed))
                .flatten()
                .map(|b| format!("Waiting on {}", b.title)),
        })
        .collect()
}

fn pop_row(key: String, glyph: El, label: String, sub: Option<String>, trailing: Option<El>) -> El {
    let c = theme::c();
    row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .w_full()
        .min_h(sz::BTN_SM)
        .px(8.0)
        .py(5.0)
        .gap(10.0)
        .radius(r::SM)
        .items_start()
        .hover_fill(c.muted.alpha(0.60))
        .child(col().h(20.0).center().child(glyph))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    text(label)
                        .font(ty::ui_row())
                        .color(c.text_soft)
                        .w_full()
                        .truncate(),
                )
                .children(sub.map(|sub| {
                    text(sub)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .w_full()
                        .truncate()
                })),
        )
        .children(trailing)
}

fn diff_stat(adds: u64, dels: u64) -> El {
    let c = theme::c();
    row()
        .h(20.0)
        .gap(6.0)
        .center_y()
        .child(
            text(format!("+{adds}"))
                .font(ty::mono_xs())
                .color(c.success)
                .single_line(),
        )
        .child(
            text(format!("-{dels}"))
                .font(ty::mono_xs())
                .color(c.diff_remove)
                .single_line(),
        )
}

fn action_row(key: &str, label: &str, on_press: impl Fn(&mut AppState) + 'static) -> El {
    let c = theme::c();
    row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .w_full()
        .h(sz::BTN_SM)
        .px(8.0)
        .gap(10.0)
        .radius(r::SM)
        .center_y()
        .hover_fill(c.muted.alpha(0.60))
        .on_press(on_press)
        .child(icon(&icons::PLUS, 14.0).color(c.text_muted))
        .child(
            text(label.to_owned())
                .font(ty::ui_row())
                .color(c.text_muted)
                .single_line(),
        )
}

fn worktree_rows(items: &[WorktreeItem]) -> Vec<El> {
    let c = theme::c();
    let mut rows: Vec<El> = items
        .iter()
        .map(|w| {
            let id = w.id.clone();
            pop_row(
                format!("ctx-pop-wt-{}", w.id),
                icon(&icons::GIT_BRANCH, 14.0).color(c.text_muted),
                w.name.clone(),
                None,
                w.stats.map(|(a, d)| diff_stat(a, d)),
            )
            .on_press_tx(move |st: &mut AppState, tx| {
                tx.instant();
                st.close_context_popover();
                st.open_session_worktree(&id);
            })
        })
        .collect();
    rows.push(el().w_full().h(1.0).my(4.0).fill(c.border_shell).a11y_hidden());
    rows.push(action_row("ctx-pop-wt-link", "Link a worktree", |st: &mut AppState| {
        st.tab_context_popover(ContextPopover::Worktrees)
    }));
    rows
}

fn todo_glyph(status: TodoStatus, blocked: bool) -> El {
    let c = theme::c();
    let (glyph, color): (&'static Icon, Color) = if blocked {
        (&icons::CIRCLE_SLASH, c.warning)
    } else {
        match status {
            TodoStatus::InProgress => (&icons::CIRCLE_DOT, c.primary),
            TodoStatus::Completed => (&icons::CIRCLE_CHECK, c.success),
            TodoStatus::Backlog | TodoStatus::Open => (&icons::CIRCLE, c.text_muted),
        }
    };
    icon(glyph, 16.0).color(color)
}

fn todo_rows(items: &[TodoItem]) -> Vec<El> {
    let c = theme::c();
    let mut rows: Vec<El> = items
        .iter()
        .map(|t| {
            let id = t.id.clone();
            pop_row(
                format!("ctx-pop-todo-{}", t.id),
                todo_glyph(t.status, t.waiting_on.is_some()),
                t.title.clone(),
                t.waiting_on.clone(),
                None,
            )
            .on_press_tx(move |st: &mut AppState, tx| {
                tx.instant();
                st.close_context_popover();
                st.open_session_todo(&id);
                st.open_tab(Tab::ProjectPages);
            })
        })
        .collect();
    rows.push(el().w_full().h(1.0).my(4.0).fill(c.border_shell).a11y_hidden());
    rows.push(action_row("ctx-pop-todo-add", "Add a todo", |st: &mut AppState| {
        st.tab_context_popover(ContextPopover::Todos)
    }));
    rows
}

/// `ContextPinBar.vue`: the list's name, then Pin and Tab (`h-9`, `border-b white/6%`).
fn pin_bar(which: ContextPopover) -> El {
    let c = theme::c();
    let title = match which {
        ContextPopover::Worktrees => "Worktrees",
        ContextPopover::Todos => "Todos",
    };
    let action = |key: &str, glyph: &'static Icon, label: &str| {
        row()
            .key(key.to_owned())
            .role("button")
            .label(format!("{label} {}", title.to_lowercase()))
            .focusable(true)
            .h(28.0)
            .px(8.0)
            .gap(6.0)
            .radius(r::MD)
            .center_y()
            .hover_fill(c.chip_hover)
            .child(icon(glyph, 14.0).color(c.text_muted))
            .child(
                text(label.to_owned())
                    .font(ty::compact_125())
                    .color(c.text_muted)
                    .single_line(),
            )
    };
    row()
        .key(format!("ctx-pin-bar-{}", title.to_lowercase()))
        .w_full()
        .h(36.0)
        .pl(10.0)
        .pr(0.0)
        .mb(4.0)
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(
            text(title)
                .font(ty::compact_125())
                .color(c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(spacer())
        .child(
            action("ctx-pin", &icons::PIN, "Pin")
                .on_press(|st: &mut AppState| st.pin_context_popover()),
        )
        .child(
            action("ctx-tab", &icons::PANEL_TOP, "Tab")
                .on_press(move |st: &mut AppState| st.tab_context_popover(which)),
        )
}

/// A chip's `w-[22rem]` popover (`bg-popover`, `1px border`, `shadow-md`), or a bottom sheet
/// on a phone (`ResponsivePopover.vue`).
fn context_popover(
    which: ContextPopover,
    is_open: bool,
    chip: El,
    rows: Vec<El>,
    k: &Kit,
    mobile: bool,
    layer: &mut Vec<El>,
) -> El {
    let c = theme::c();
    let key = match which {
        ContextPopover::Worktrees => "ctx-pop-worktrees",
        ContextPopover::Todos => "ctx-pop-todos",
    };
    let title = match which {
        ContextPopover::Worktrees => "Worktrees",
        ContextPopover::Todos => "Todos",
    };
    if mobile {
        if is_open {
            layer.push(components::bottom_sheet(
                key,
                title,
                0.0,
                AppState::close_context_popover,
                rows,
            ));
        }
        return chip;
    }
    Popover::new(key)
        .trigger(chip)
        .open(is_open)
        .placement(Placement::BottomStart)
        .gutter(6.0)
        .width(sz::CONTEXT_POPOVER_W)
        .padding(6.0)
        .surface_fill(c.popover)
        .backdrop_blur(0.0)
        .label(title)
        .child(
            col()
                .key(format!("{key}-body"))
                .w_full()
                .min_h(0.0)
                .shrink()
                .child(pin_bar(which))
                .child(
                    col()
                        .w_full()
                        .min_h(0.0)
                        .shrink()
                        .max_h(360.0)
                        .gap(1.0)
                        .scroll(ScrollSpec::default())
                        .children(rows),
                ),
        )
        .on_close(|st: &mut AppState| st.close_context_popover())
        .build(k, layer)
}
