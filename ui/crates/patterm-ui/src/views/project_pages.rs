//! Project pages: Todos, Scratchpads, Worktrees and imported History.
//!
//! The sidebar's Projects mode chips are the navigation (as in Vue), so each page draws its
//! own header and content without a shared tab strip. Phones keep a compact back header.
//! Every page reads `AppState::context` and works offline with the demo fixtures.
//!
//! - Todos: `TodosPage.vue` (centred `max-w-[960px]`, status groups, `TodoDetail` dialog).
//! - Scratchpads: `ScratchpadsPage.vue` (`max-w-3xl` list, `max-w-[72ch]` document).
//! - Worktrees: `ProjectResourcesView.vue` (`rounded-xl` cards, Create / Link dialogs).
//! - History: `HistoryTree.vue` day groups beside `HistoryTranscriptPane.vue`.

use patterm_protocol::context::{Scratchpad, ScratchpadStatus, Todo, TodoPriority, TodoStatus};
use patterm_protocol::worktrees::Worktree;
use rune::{Color, El, Icon, ScrollSpec, Span, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Placement, SelectOption,
    TextArea, TextInput,
};

use crate::components;
use crate::components::transcript::{self, SendDelivery, TranscriptHooks, TranscriptItem};
use crate::ds::{r, sz, ty};
use crate::state::context::{
    HISTORY_PROVIDERS, HISTORY_ROW_PREFIX, HistoryEntry, ProjectPageKind, ScratchTab, WorktreeForm,
    today_days, todo_status_label,
};
use crate::state::{AppState, ConnState};
use crate::theme::{self, icons};

/// `max-w-[960px]` Todos column.
pub const TODOS_MAX_W: f32 = 960.0;
/// `max-w-3xl` Scratchpads list.
pub const SCRATCH_LIST_MAX_W: f32 = 768.0;
/// `max-w-[72ch]` scratchpad document at 14px mono-ish body.
pub const SCRATCH_DOC_MAX_W: f32 = 648.0;
/// `max-w-6xl` Worktrees column.
pub const WORKTREES_MAX_W: f32 = 1152.0;
/// The History list beside the reader (the sidebar panel's width in Vue).
pub const HISTORY_LIST_W: f32 = 320.0;
/// `sm:max-w-2xl` todo dialog.
const TODO_DIALOG_W: f32 = 672.0;
/// `FieldMetrics::padding_x` in the Patterm kit: a plain field's text starts this far in, so
/// plain fields pull left by it to line their text up with the labels around them.
const FIELD_PAD_X: f32 = 12.0;
/// `sm:max-w-lg` worktree dialog.
const WORKTREE_DIALOG_W: f32 = 512.0;

mod glyphs {
    use rune::Icon;

    macro_rules! lucide {
        ($name:ident, $id:literal, $body:literal) => {
            pub static $name: Icon = Icon {
                name: $id,
                view: 24.0,
                body: concat!(
                    r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
                    $body,
                    "</g>"
                ),
            };
        };
    }

    lucide!(
        ARCHIVE,
        "archive",
        r#"<rect width="20" height="5" x="2" y="3" rx="1"/><path d="M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8"/><path d="M10 12h4"/>"#
    );
    lucide!(
        ARCHIVE_RESTORE,
        "archive-restore",
        r#"<rect width="20" height="5" x="2" y="3" rx="1"/><path d="M4 8v11a2 2 0 0 0 2 2h2"/><path d="M20 8v11a2 2 0 0 1-2 2h-2"/><path d="m9 15 3-3 3 3"/><path d="M12 12v9"/>"#
    );
    lucide!(
        NOTEBOOK_TEXT,
        "notebook-text",
        r#"<path d="M2 6h4"/><path d="M2 10h4"/><path d="M2 14h4"/><path d="M2 18h4"/><rect width="16" height="20" x="4" y="2" rx="2"/><path d="M9.5 8h5"/><path d="M9.5 12H16"/><path d="M9.5 16H14"/>"#
    );
    lucide!(PLAY, "play", r#"<polygon points="6 3 20 12 6 21 6 3"/>"#);
}

/// The page, with its dialogs mounted inside it. Prefer [`view_layered`], which mounts them
/// at the window root like every other dialog.
pub fn view(s: &AppState, k: &Kit, mobile: bool) -> El {
    let mut dialogs = Vec::new();
    let page = view_layered(s, k, mobile, &mut dialogs);
    el().key("project-pages-stack")
        .grow(1.0)
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(page.w_full().h_full())
        .children(dialogs)
}

/// The page, pushing its dialogs (todo detail, Create / Link worktree) into `layer`.
pub fn view_layered(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = theme::c();
    let body = match s.context.page {
        ProjectPageKind::Todos => todos_page(s, k, mobile, layer),
        ProjectPageKind::Scratchpads => scratchpads_page(s, k, mobile),
        ProjectPageKind::Worktrees => worktrees_page(s, k, mobile, layer),
        ProjectPageKind::History => history_page(s, k, mobile, layer),
        ProjectPageKind::Media => super::gallery::view(s, k, mobile),
    };
    col()
        .key("project-pages")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .children(mobile.then(|| phone_header(s)))
        .child(body)
}

/// Phones: `h-11` back + page title; the page itself follows.
fn phone_header(s: &AppState) -> El {
    let c = theme::c();
    row()
        .key("project-phone-header")
        .w_full()
        .h(sz::TOUCH_MIN_H)
        .px(4.0)
        .gap(4.0)
        .center_y()
        .child(super::mobile_back_btn())
        .child(
            text(s.context.page.label())
                .font(ty::context_header_mobile())
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(components::icon_button(
            "project-refresh",
            &icons::REFRESH,
            "Refresh project context",
            sz::TOUCH_MIN_H,
            |st: &mut AppState| st.refresh_context(),
        ))
}

/// A scrolling page with a centred column (`p-4 md:p-6`, `mx-auto max-w-*`).
fn centred_page(key: &str, max_w: f32, mobile: bool, content: El) -> El {
    col()
        .key(key.to_owned())
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .key(format!("{key}-column"))
                .w_full()
                .max_w(max_w)
                .self_center()
                .px(if mobile { 16.0 } else { 24.0 })
                .pt(if mobile { 8.0 } else { 24.0 })
                .pb(40.0)
                .child(content),
        )
}

fn error_line(s: &AppState) -> Option<El> {
    s.context.error.clone().map(|error| alert_line("project-error", error))
}

fn alert_line(key: &'static str, message: String) -> El {
    let c = theme::c();
    text(message)
        .key(key)
        .role("alert")
        .mt(8.0)
        .px(8.0)
        .font(ty::caption())
        .color(c.danger)
        .wrap()
}

/// `SearchField.vue`: a search icon, `h-8`/`h-9`, filling `width` (or the parent).
fn search_field(
    value: &rune::TextEdit,
    label: &str,
    width: Option<f32>,
    height: f32,
    edit: fn(&mut AppState) -> &mut rune::TextEdit,
    k: &Kit,
) -> El {
    TextInput::new(value)
        .placeholder("Search")
        .label(label.to_owned())
        .leading_icon(&icons::SEARCH)
        .leading_icon_size(14.0)
        .width(width)
        .height(height)
        .on_edit(edit)
        .build(k)
        .min_w(0.0)
}

/// The history search field runs the server's search after a short debounce, as Vue's `HistorySearchField` does.
fn history_search_field(value: &rune::TextEdit, k: &Kit) -> El {
    TextInput::new(value)
        .placeholder("Search history")
        .label("Search history")
        .leading_icon(&icons::SEARCH)
        .leading_icon_size(14.0)
        .width(None)
        .height(sz::BTN_SM)
        .on_edit(|st: &mut AppState| &mut st.context.history_query)
        .on_change(|st: &mut AppState, tx| st.history_query_changed(tx))
        .on_submit(|st: &mut AppState, _| st.history_search_now())
        .build(k)
        .key("history-search-field")
        .min_w(0.0)
}

// ---------------------------------------------------------------------------
// Todos
// ---------------------------------------------------------------------------

fn todos_page(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = theme::c();
    // `TodoQuickAdd.vue`: `h-9 rounded-md px-2`, Plus + bare input, `hover:bg-muted/30`.
    let quick_add = row()
        .key("todo-quick-add")
        .grow(1.0)
        .min_w(0.0)
        .h(sz::BTN_DEFAULT)
        .px(8.0)
        .gap(8.0)
        .radius(r::MD)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.30))
        .child(icon(&icons::PLUS, 16.0).color(c.text_muted))
        .child(
            TextInput::new(&s.context.todo_draft)
                .plain()
                .placeholder("Add a todo")
                .label("New todo title")
                .width(None)
                .height(sz::BTN_DEFAULT)
                .on_edit(|st: &mut AppState| &mut st.context.todo_draft)
                .on_submit(|st: &mut AppState, _| st.create_todo(false))
                .build(k)
                .grow(1.0)
                .min_w(0.0)
                .ml(-FIELD_PAD_X),
        )
        .children(
            (!s.context.todo_draft.text.is_empty())
                .then(|| text("Enter").font(ty::meta_11()).color(c.text_muted).single_line()),
        );

    let top = row().key("todos-top").w_full().gap(8.0).center_y().child(quick_add).children(
        (!mobile).then(|| {
            search_field(
                &s.context.todo_query,
                "Search todos",
                Some(192.0),
                sz::BTN_DEFAULT,
                |st| &mut st.context.todo_query,
                k,
            )
        }),
    );

    let groups = s.context.todo_groups();
    let mut column = col().w_full().child(top);
    if groups.is_empty() {
        let filtered = !s.context.todo_query.text.trim().is_empty();
        column = column.child(
            text(if filtered {
                "No matching todos."
            } else {
                "No todos yet."
            })
            .key("todos-empty")
            .w_full()
            .px(8.0)
            .py(40.0)
            .font(ty::ui_row())
            .color(c.text_muted)
            .align(rune::Align::Center),
        );
    }
    for group in groups {
        let status = group.status;
        let open = s.context.todo_group_open(status);
        let key = status.as_str();
        // Group heading: `h-7 rounded-md px-2 text-xs`, chevron `rotate-90` when open.
        column = column.child(
            row()
                .key(format!("todo-group-{key}"))
                .role("button")
                .focusable(true)
                .label(format!("{} {}", group.label, group.items.len()))
                .expanded(open)
                .mt(20.0)
                .h(sz::BTN_XS)
                .px(8.0)
                .gap(6.0)
                .radius(r::MD)
                .center_y()
                .hover_group()
                .fill(Color::TRANSPARENT)
                .on_press(move |st: &mut AppState| st.context.toggle_todo_group(status))
                .child(
                    icon(&icons::CHEVRON_RIGHT, 12.0)
                        .key("chevron")
                        .color(c.text_muted)
                        .group_color(c.primary)
                        .rotate(if open {
                            std::f32::consts::FRAC_PI_2
                        } else {
                            0.0
                        })
                        .rotate_motion(crate::motion::ACCORDION),
                )
                .child(
                    text(group.label)
                        .font(ty::caption())
                        .color(c.text_muted)
                        .group_color(c.primary)
                        .single_line(),
                )
                .child(
                    text(group.items.len().to_string())
                        .font(ty::caption())
                        .color(c.text_muted.alpha(0.70))
                        .single_line(),
                ),
        );
        if open {
            column = column.child(
                col()
                    .key(format!("todo-group-{key}-rows"))
                    .role("list")
                    .w_full()
                    .children(group.items.into_iter().map(|todo| todo_row(s, todo, mobile))),
            );
        }
    }
    if s.context.more.contains("todo_list") && !s.context.pending_lists.contains("todo_list") {
        column = column.child(components::forms::xs_ghost_button(
            "Load more",
            |st: &mut AppState| st.more_context("todo_list"),
            k,
        ));
    }
    column = column.children(error_line(s));

    todo_dialog(s, k, mobile, layer);
    centred_page("todos-page", TODOS_MAX_W, mobile, column)
}

/// `TODO_STATUSES` / `TODO_BLOCKED` icon and colour.
fn todo_status_glyph(todo: &Todo) -> (&'static Icon, Color) {
    let c = theme::c();
    if todo.blocked && todo.status != TodoStatus::Completed {
        return (&icons::CIRCLE_SLASH, c.warning);
    }
    match todo.status {
        TodoStatus::Backlog => (&icons::CIRCLE_DASHED, c.text_muted),
        TodoStatus::Open => (&icons::CIRCLE, c.text_muted),
        TodoStatus::InProgress => (&icons::CIRCLE_DOT, c.primary),
        TodoStatus::Completed => (&icons::CIRCLE_CHECK, c.success),
    }
}

fn assignee_name(s: &AppState, id: &str) -> String {
    if id == "user" {
        return "You".into();
    }
    s.sessions
        .iter()
        .find(|sess| sess.id == id)
        .map(|sess| sess.title.clone())
        .unwrap_or_else(|| id.to_owned())
}

fn priority_label(priority: TodoPriority) -> &'static str {
    match priority {
        TodoPriority::High => "High",
        TodoPriority::Medium => "Medium",
        TodoPriority::Low => "Low",
    }
}

/// `PriorityIcon.vue`: three rising bars, the first `level` solid, the rest at 25%.
fn priority_bars(priority: TodoPriority, color: Color) -> El {
    let level = match priority {
        TodoPriority::High => 3,
        TodoPriority::Medium => 2,
        TodoPriority::Low => 1,
    };
    row()
        .role("img")
        .label(format!("{} priority", priority_label(priority)))
        .w(14.0)
        .h(14.0)
        .gap(1.25)
        .items_end()
        .children((1..=3).map(|bar| {
            el().w(3.0)
                .h(1.75 + bar as f32 * 3.0)
                .radius(1.0)
                .fill(color.alpha(if bar <= level { 1.0 } else { 0.25 }))
        }))
}

/// `TodosPage.vue` row: `h-9`-tall grid of status, title (+ waiting on), assignees (`10rem`),
/// priority (`4.5rem`) and time (`5rem`); `hover:bg-muted/40`, open `bg-muted/60`.
fn todo_row(s: &AppState, todo: &Todo, mobile: bool) -> El {
    let c = theme::c();
    let id = todo.id.clone();
    let status_id = todo.id.clone();
    let open = s.context.selected_todo.as_deref() == Some(todo.id.as_str());
    let completed = todo.status == TodoStatus::Completed;
    let (glyph, tint) = todo_status_glyph(todo);
    let waiting: Vec<&str> = todo
        .blockers
        .iter()
        .filter(|b| b.status != TodoStatus::Completed)
        .map(|b| b.title.as_str())
        .collect();

    let mut title = col().grow(1.0).min_w(0.0).child(
        text(todo.title.clone())
            .font(ty::ui_row())
            .color(if completed { c.text_muted } else { c.primary })
            .truncate(),
    );
    if !waiting.is_empty() && !completed {
        title = title.child(
            text(format!("Waiting on {}", waiting.join(", ")))
                .font(ty::caption())
                .color(c.text_muted)
                .truncate(),
        );
    }

    let mut list_row = row()
        .key(format!("todo-{}", todo.id))
        .role("listitem")
        .focusable(true)
        .label(todo.title.clone())
        .w_full()
        .min_w(0.0)
        .min_h(sz::BTN_DEFAULT)
        .px(8.0)
        .py(4.0)
        .gap(12.0)
        .radius(r::MD)
        .center_y()
        .hover_group()
        .fill(if open {
            c.muted.alpha(0.60)
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if open {
            c.muted.alpha(0.60)
        } else {
            c.muted.alpha(0.40)
        })
        .on_press(move |st: &mut AppState| st.select_todo(&id))
        .child(
            row()
                .key(format!("todo-status-{}", todo.id))
                .role("button")
                .focusable(true)
                .label(format!(
                    "Status: {}. Toggle completion of {}",
                    if todo.blocked && !completed {
                        "Blocked"
                    } else {
                        todo_status_label(todo.status)
                    },
                    todo.title
                ))
                .help(todo_status_label(todo.status))
                .w(20.0)
                .h(20.0)
                .radius(r::BASE)
                .center()
                .fill(Color::TRANSPARENT)
                .hover_fill(c.muted.alpha(0.60))
                .press_scale(0.92)
                .on_press(move |st: &mut AppState| st.toggle_todo_status(&status_id))
                .child(icon(glyph, 16.0).color(tint)),
        )
        .child(title);
    if !mobile {
        let assignees = todo
            .assignments
            .iter()
            .map(|a| assignee_name(s, a))
            .collect::<Vec<_>>()
            .join(", ");
        list_row = list_row
            .child(
                text(assignees)
                    .key("assignees")
                    .w(160.0)
                    .font(ty::caption())
                    .color(c.text_muted)
                    .truncate(),
            )
            .child(
                row()
                    .key("priority")
                    .w(72.0)
                    .gap(6.0)
                    .center_y()
                    .children((todo.priority != TodoPriority::Medium).then(|| {
                        priority_bars(
                            todo.priority,
                            if todo.priority == TodoPriority::High {
                                c.primary.alpha(0.80)
                            } else {
                                c.text_muted
                            },
                        )
                    }))
                    .children((todo.priority != TodoPriority::Medium).then(|| {
                        text(priority_label(todo.priority))
                            .font(ty::caption())
                            .color(c.text_muted)
                            .single_line()
                    })),
            );
    }
    list_row.child(
        text(crate::state::context::short_time(&todo.updated_at))
            .key("time")
            .w(if mobile { 64.0 } else { 80.0 })
            .font(ty::caption())
            .color(c.text_muted.alpha(0.80))
            .align(rune::Align::End)
            .single_line(),
    )
}

/// `TodoDetail.vue` in a `sm:max-w-2xl` dialog: title, Status / Priority / Assignees
/// properties, notes, what it waits on, and Save.
fn todo_dialog(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let c = theme::c();
    let Some(todo) = s.context.selected_todo_record() else {
        return;
    };
    let id = todo.id.clone();

    let property = |label: &str, value: El| {
        row()
            .w_full()
            .min_w(0.0)
            .min_h(sz::BTN_SM)
            .gap(12.0)
            .center_y()
            .child(
                text(label.to_owned())
                    .w(104.0)
                    .font(ty::ui_row())
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(value.grow(1.0).min_w(0.0))
    };

    let status = row().gap(2.0).flex_wrap().children(
        [
            TodoStatus::Backlog,
            TodoStatus::Open,
            TodoStatus::InProgress,
            TodoStatus::Completed,
        ]
        .map(|value| {
            let target = id.clone();
            let probe = Todo {
                status: value,
                blocked: false,
                ..todo.clone()
            };
            let (glyph, tint) = todo_status_glyph(&probe);
            property_option(
                format!("todo-detail-status-{}", value.as_str()),
                todo_status_label(value),
                todo.status == value,
                icon(glyph, 16.0).color(tint),
                move |st: &mut AppState| st.set_todo_status(&target, value),
            )
        }),
    );
    let priority =
        row()
            .gap(2.0)
            .children(
                [TodoPriority::High, TodoPriority::Medium, TodoPriority::Low].map(|value| {
                    let target = id.clone();
                    property_option(
                        format!("todo-detail-priority-{}", value.as_str()),
                        priority_label(value),
                        todo.priority == value,
                        priority_bars(value, c.text_muted),
                        move |st: &mut AppState| st.set_todo_priority(&target, value),
                    )
                }),
            );
    let assignees = if todo.assignments.is_empty() {
        text("Unassigned").font(ty::ui_row()).color(c.text_muted).single_line()
    } else {
        text(
            todo.assignments
                .iter()
                .map(|a| assignee_name(s, a))
                .collect::<Vec<_>>()
                .join(", "),
        )
        .font(ty::ui_row())
        .color(c.primary)
        .grow(1.0)
        .min_w(0.0)
        .truncate()
    };

    let waiting: Vec<El> = todo
        .blockers
        .iter()
        .filter(|b| b.status != TodoStatus::Completed)
        .map(|b| {
            row()
                .gap(8.0)
                .center_y()
                .child(icon(&icons::CIRCLE_SLASH, 14.0).color(c.warning))
                .child(text(b.title.clone()).font(ty::ui_row()).color(c.primary).truncate())
        })
        .collect();

    let loaded = s.context.todo_edit.opened().is_some();
    let title_style = TextStyle::new(20.0, 600.0).lh(27.5);
    let mut body = col()
        .key(format!("todo-detail-{}", todo.id))
        .w_full()
        .min_w(0.0)
        .gap(24.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_start()
                .child(if loaded {
                    TextInput::new(&s.context.todo_edit.title)
                        .plain()
                        .placeholder("Untitled todo")
                        .label("Title")
                        .width(None)
                        .text_style(title_style)
                        .on_edit(|st: &mut AppState| &mut st.context.todo_edit.title)
                        .on_submit(|st: &mut AppState, _| st.save_todo_edits())
                        .build(k)
                        .grow(1.0)
                        .min_w(0.0)
                        .ml(-FIELD_PAD_X)
                } else {
                    text(todo.title.clone())
                        .font(title_style)
                        .color(c.primary)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                })
                .child(components::icon_button(
                    "todo-detail-close",
                    &icons::CLOSE,
                    "Close",
                    sz::BTN_XS,
                    |st: &mut AppState| st.close_todo(),
                )),
        )
        .child(
            col()
                .w_full()
                .gap(4.0)
                .child(property("Status", status))
                .child(property("Priority", priority))
                .child(property("Assignees", assignees)),
        )
        .child(if loaded {
            TextArea::new(&s.context.todo_edit.body)
                .label("Notes")
                .placeholder("Add notes…")
                .width(None)
                .auto_grow(4, 14)
                .on_edit(|st: &mut AppState| &mut st.context.todo_edit.body)
                .build(k)
        } else {
            text("Loading…").font(ty::ui_row()).color(c.text_muted)
        });
    if !waiting.is_empty() {
        body = body.child(
            col()
                .w_full()
                .gap(6.0)
                .child(text("Waiting on").font(ty::caption_medium()).color(c.text_muted))
                .children(waiting),
        );
    }
    let edit = &s.context.todo_edit;
    body = body
        .children(error_line(s))
        .children(edit.error.clone().map(|error| alert_line("todo-edit-error", error)));

    let footer = row()
        .gap(8.0)
        .center_y()
        .children(edit.can_discard().then(|| {
            components::forms::ghost_button(
                "Discard edits",
                |st: &mut AppState| st.discard_todo_edits(),
                k,
            )
        }))
        .child(components::forms::ghost_button(
            "Close",
            |st: &mut AppState| st.close_todo(),
            k,
        ))
        .child(components::forms::compact_primary_button(
            if edit.saving() { "Saving…" } else { "Save" },
            !edit.dirty() || edit.saving(),
            |st: &mut AppState| st.save_todo_edits(),
            k,
        ));

    let mut dlg = rune_kit::Dialog::new("todo-dialog", "Todo")
        .open(true)
        .fit()
        .header(false)
        .width(if mobile { 360.0 } else { TODO_DIALOG_W })
        .on_close(|st: &mut AppState| st.close_todo())
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .shrink()
                .min_h(0.0)
                .padding(24.0)
                .gap(16.0)
                .scroll(ScrollSpec::default())
                .on_any_press(crate::state::telemetry::observe_press)
                .child(body)
                .child(row().w_full().child(spacer()).child(footer)),
        );
    dlg = dlg.description("Edit this todo.");
    dlg.build(k, layer);
}

/// `.property-value`: a quiet `h-7` option chip, `bg-muted/60` when chosen.
fn property_option(
    key: String,
    label: &str,
    active: bool,
    glyph: El,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = theme::c();
    row()
        .key(key)
        .role("radio")
        .focusable(true)
        .label(label.to_owned())
        .checked(active)
        .h(sz::BTN_XS)
        .px(8.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .fill(if active {
            c.muted.alpha(0.60)
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if active {
            c.muted.alpha(0.60)
        } else {
            c.muted.alpha(0.40)
        })
        .on_press(on_press)
        .child(glyph)
        .child(
            text(label.to_owned())
                .font(ty::ui_row())
                .color(if active { c.primary } else { c.text_muted })
                .single_line(),
        )
}

// ---------------------------------------------------------------------------
// Scratchpads
// ---------------------------------------------------------------------------

fn scratchpads_page(s: &AppState, k: &Kit, mobile: bool) -> El {
    if s.context.scratch_open {
        return scratchpad_document(s, k, mobile);
    }
    let c = theme::c();
    let active_n = s
        .context
        .scratchpads
        .iter()
        .filter(|p| p.status == ScratchpadStatus::Active)
        .count();
    let archived_n = s.context.scratchpads.len() - active_n;

    // `h-8 rounded-md bg-muted/40 p-0.5` tablist; the chosen tab `bg-background shadow-sm`.
    let tabs = row()
        .key("scratch-tabs")
        .role("tablist")
        .label("Show scratchpads")
        .h(sz::BTN_SM)
        .padding(2.0)
        .gap(2.0)
        .radius(r::MD)
        .center_y()
        .fill(c.muted.alpha(0.40))
        .children(
            [
                (ScratchTab::Active, "Active", active_n),
                (ScratchTab::Archived, "Archived", archived_n),
            ]
            .map(|(tab, label, count)| {
                let selected = s.context.scratch_tab == tab;
                row()
                    .key(format!("scratch-tab-{}", label.to_ascii_lowercase()))
                    .role("tab")
                    .focusable(true)
                    .label(format!("{label} {count}"))
                    .a11y_selected(selected)
                    .h(sz::BTN_XS)
                    .px(10.0)
                    .gap(6.0)
                    .radius(r::SEG)
                    .center_y()
                    .hover_group()
                    .fill(if selected {
                        c.surface
                    } else {
                        Color::TRANSPARENT
                    })
                    .shadow(
                        if selected { 1.0 } else { 0.0 },
                        if selected { 2.0 } else { 0.0 },
                        Color::BLACK.alpha(if selected { 0.05 } else { 0.0 }),
                    )
                    .on_press(move |st: &mut AppState| st.context.scratch_tab = tab)
                    .child(
                        text(label)
                            .font(ty::caption())
                            .color(if selected { c.primary } else { c.text_muted })
                            .group_color(c.primary)
                            .single_line(),
                    )
                    .child(
                        text(count.to_string())
                            .font(ty::caption())
                            .color(c.text_muted.alpha(0.70))
                            .single_line(),
                    )
            }),
        );

    let new_btn = Button::new("New")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .icon(&icons::PLUS)
        .on_press(|st: &mut AppState| {
            if st.context.scratchpad_draft.text.trim().is_empty() {
                st.context.scratchpad_draft.replace_text("Untitled scratchpad");
            }
            st.create_scratchpad(false);
        })
        .build(k)
        .key("scratch-new");
    let search = search_field(
        &s.context.scratch_query,
        "Search scratchpads",
        if mobile { None } else { Some(224.0) },
        sz::BTN_SM,
        |st| &mut st.context.scratch_query,
        k,
    );
    let top = if mobile {
        col()
            .key("scratch-top")
            .w_full()
            .gap(8.0)
            .child(row().w_full().center_y().child(tabs).child(spacer()).child(new_btn))
            .child(search)
    } else {
        row()
            .key("scratch-top")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(tabs)
            .child(spacer())
            .child(search)
            .child(new_btn)
    };

    let shown = s.context.visible_scratchpads();
    let mut list = col().key("scratch-list").w_full().mt(16.0);
    if shown.is_empty() {
        let message = if !s.context.scratch_query.text.trim().is_empty() {
            "No matching scratchpads."
        } else if s.context.scratch_tab == ScratchTab::Archived {
            "Nothing archived."
        } else {
            "No scratchpads yet."
        };
        list = list.child(
            text(message)
                .key("scratchpads-empty")
                .w_full()
                .px(8.0)
                .py(40.0)
                .font(ty::ui_row())
                .color(c.text_muted)
                .align(rune::Align::Center),
        );
    }
    list = list.children(shown.into_iter().map(scratchpad_row));
    if s.context.more.contains("scratchpad_list")
        && !s.context.pending_lists.contains("scratchpad_list")
    {
        list = list.child(components::forms::xs_ghost_button(
            "Load more",
            |st: &mut AppState| st.more_context("scratchpad_list"),
            k,
        ));
    }

    centred_page(
        "scratchpads-page",
        SCRATCH_LIST_MAX_W,
        mobile,
        col().w_full().child(top).child(list).children(error_line(s)),
    )
}

/// `h-10` row (`py-2.5`): NotebookText, title, relative time, and the Archive / Restore
/// action revealed on hover.
fn scratchpad_row(pad: &Scratchpad) -> El {
    let c = theme::c();
    let id = pad.id.clone();
    let archive_id = pad.id.clone();
    let archived = pad.status == ScratchpadStatus::Archived;
    let action = if archived { "Restore" } else { "Archive" };
    row()
        .key(format!("pad-{}", pad.id))
        .role("button")
        .focusable(true)
        .label(format!("Open {}", pad.title))
        .w_full()
        .min_w(0.0)
        .h(sz::BTN_LG)
        .px(8.0)
        .gap(12.0)
        .radius(r::MD)
        .center_y()
        .hover_group()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.40))
        .on_press(move |st: &mut AppState| st.select_scratchpad(&id))
        .child(icon(&glyphs::NOTEBOOK_TEXT, 16.0).color(c.text_muted))
        .child(
            text(pad.title.clone())
                .font(ty::ui_row())
                .color(if archived { c.text_muted } else { c.primary })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            text(crate::state::context::short_time(&pad.updated_at))
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        )
        .child(
            row()
                .key(format!("pad-action-{}", pad.id))
                .role("button")
                .focusable(true)
                .label(format!("{action} {}", pad.title))
                .help(action)
                .w(sz::BTN_XS)
                .h(sz::BTN_XS)
                .radius(r::MD)
                .center()
                .fill(Color::TRANSPARENT)
                .hover_fill(c.muted)
                .group_opacity(0.0, 1.0)
                .press_scale(0.94)
                .on_press(move |st: &mut AppState| {
                    st.set_scratchpad_archived(&archive_id, !archived)
                })
                .child(
                    icon(
                        if archived {
                            &glyphs::ARCHIVE_RESTORE
                        } else {
                            &glyphs::ARCHIVE
                        },
                        14.0,
                    )
                    .color(c.text_muted),
                ),
        )
}

/// The scratchpad as a `max-w-[72ch]` document: back, title, meta, then the Markdown body,
/// which turns into an editor on Edit.
fn scratchpad_document(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let Some(pad) = s.context.selected_scratchpad_record() else {
        return components::empty_state(
            "scratchpad-detail-empty",
            "No scratchpad selected",
            None,
            false,
        );
    };
    let id = pad.id.clone();
    let archived = pad.status == ScratchpadStatus::Archived;
    let body_text = s.context.scratch_edit.body.text.clone();
    let edit = &s.context.scratch_edit;
    let loaded = edit.opened().is_some();
    let editing = s.context.scratch_editing || body_text.trim().is_empty();
    let lines = if body_text.trim().is_empty() {
        0
    } else {
        body_text.lines().count()
    };

    let bar = row()
        .key("scratch-doc-bar")
        .w_full()
        .h(sz::BTN_SM)
        .gap(4.0)
        .center_y()
        .child(
            Button::new("Scratchpads")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .icon(&icons::CHEVRON_LEFT)
                .on_press(|st: &mut AppState| {
                    let archived = st
                        .context
                        .selected_scratchpad_record()
                        .is_some_and(|p| p.status == ScratchpadStatus::Archived);
                    st.context.scratch_tab = if archived {
                        ScratchTab::Archived
                    } else {
                        ScratchTab::Active
                    };
                    st.close_scratchpad();
                })
                .build(k)
                .key("scratch-back")
                .ml(-8.0),
        )
        .child(spacer())
        .children(edit.can_discard().then(|| {
            components::forms::xs_ghost_button(
                if mobile { "Discard" } else { "Discard edits" },
                |st: &mut AppState| st.discard_scratchpad_edits(),
                k,
            )
        }))
        .children((s.context.scratch_editing && !edit.dirty()).then(|| {
            text("Editing")
                .font(ty::caption())
                .color(c.text_muted.alpha(0.80))
                .single_line()
        }))
        .child(if s.context.scratch_editing {
            components::forms::xs_ghost_button(
                "Preview",
                |st: &mut AppState| st.context.scratch_editing = false,
                k,
            )
        } else {
            components::forms::xs_ghost_button(
                "Edit",
                |st: &mut AppState| st.context.scratch_editing = true,
                k,
            )
        })
        .child(components::icon_button(
            "scratch-doc-archive",
            if archived {
                &glyphs::ARCHIVE_RESTORE
            } else {
                &glyphs::ARCHIVE
            },
            if archived { "Restore" } else { "Archive" },
            sz::BTN_XS,
            move |st: &mut AppState| st.set_scratchpad_archived(&id, !archived),
        ))
        .child(components::forms::xs_secondary_button(
            if edit.saving() { "Saving…" } else { "Save" },
            !edit.dirty() || edit.saving(),
            |st: &mut AppState| st.save_scratchpad(),
            k,
        ));

    let title_style = TextStyle::new(30.0, 600.0).lh(37.5).tracking(-0.4);
    let title = if loaded {
        TextInput::new(&s.context.scratch_edit.title)
            .plain()
            .placeholder("Untitled")
            .label("Title")
            .width(None)
            .text_style(title_style)
            .on_edit(|st: &mut AppState| &mut st.context.scratch_edit.title)
            .build(k)
            .ml(-FIELD_PAD_X)
    } else {
        text(pad.title.clone()).font(title_style).color(c.primary).truncate()
    }
    .key("scratch-doc-title");

    let body = if !loaded {
        text("Loading…").font(ty::ui_row()).color(c.text_muted)
    } else if editing {
        TextArea::new(&s.context.scratch_edit.body)
            .label("Content")
            .placeholder("Click to start writing…")
            .width(None)
            .auto_grow(12, 60)
            .on_edit(|st: &mut AppState| &mut st.context.scratch_edit.body)
            .build(k)
    } else {
        crate::components::overlay::markdown(&body_text, mobile)
            .selectable(true)
            .scroll_wide(true)
            .wrap_anywhere(true)
            .render(&theme::patterm_markdown_style(k))
    };

    let mut doc = col()
        .key(format!("scratchpad-detail-{}", pad.id))
        .w_full()
        .min_w(0.0)
        .child(bar);
    if archived {
        let restore_id = pad.id.clone();
        doc = doc.child(
            row()
                .key("scratch-doc-archived")
                .mt(24.0)
                .gap(6.0)
                .center_y()
                .child(icon(&glyphs::ARCHIVE, 14.0).color(c.text_muted))
                .child(text("Archived ·").font(ty::caption()).color(c.text_muted).single_line())
                .child(
                    row()
                        .key("scratch-doc-restore")
                        .role("button")
                        .focusable(true)
                        .label("Restore")
                        .hover_group()
                        .on_press(move |st: &mut AppState| {
                            st.set_scratchpad_archived(&restore_id, false)
                        })
                        .child(
                            text("Restore")
                                .font(ty::caption())
                                .color(c.text_muted)
                                .group_color(c.primary)
                                .single_line(),
                        ),
                ),
        );
    }
    // Beside the Save button, not below text that can fill many screens.
    doc = doc
        .children(error_line(s))
        .children(edit.error.clone().map(|error| alert_line("scratch-edit-error", error)))
        .child(title.mt(if archived { 12.0 } else { 24.0 }))
        .child(
            text(format!(
                "Edited {}{}",
                crate::state::context::short_time(&pad.updated_at),
                match lines {
                    0 => String::new(),
                    1 => " · 1 line".into(),
                    n => format!(" · {n} lines"),
                }
            ))
            .key("scratch-doc-meta")
            .mt(8.0)
            .font(ty::caption())
            .color(c.text_muted),
        )
        .child(col().key("scratch-doc-body").w_full().mt(32.0).child(body));

    centred_page("scratchpad-doc", SCRATCH_DOC_MAX_W, mobile, doc)
}

// ---------------------------------------------------------------------------
// Worktrees
// ---------------------------------------------------------------------------

fn worktrees_page(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = theme::c();
    let actions = row()
        .gap(4.0)
        .child(components::icon_button(
            "worktree-link-open",
            &icons::LINK_2,
            "Link worktree",
            sz::BTN_SM,
            |st: &mut AppState| st.open_worktree_form(WorktreeForm::Link),
        ))
        .child(components::icon_button(
            "worktree-create-open",
            &icons::PLUS,
            "Create worktree",
            sz::BTN_SM,
            |st: &mut AppState| st.open_worktree_form(WorktreeForm::Create),
        ));
    let mut head = row().key("worktrees-head").w_full().gap(12.0).center_y();
    if !mobile {
        head = head.child(
            text("Worktrees")
                .font(TextStyle::new(20.0, 600.0).lh(28.0).tracking(-0.4))
                .color(c.primary)
                .single_line(),
        );
    }
    head = head.child(spacer()).child(actions);

    let worktrees = &s.context.worktrees;
    let mut column = col().w_full().gap(20.0).child(head).children(error_line(s));
    if worktrees.is_empty() {
        column = column.child(components::empty_state(
            "worktrees-empty",
            "No linked worktrees",
            Some("Create a worktree or link an existing one to this project.".into()),
            false,
        ));
    }
    column = column.children(worktrees.iter().map(|wt| worktree_card(s, wt, k)));

    worktree_dialog(s, k, mobile, layer);
    centred_page("worktrees-page", WORKTREES_MAX_W, mobile, column)
}

/// `rounded-xl border border-border/70 bg-card/40 p-4`: branch, mono path, diff stats,
/// badges and actions.
fn worktree_card(s: &AppState, wt: &Worktree, k: &Kit) -> El {
    let c = theme::c();
    let id = wt.id.clone();
    let shell_id = wt.id.clone();
    let unlink_id = wt.id.clone();
    let current = s.selected_worktree_id.as_deref() == Some(wt.id.as_str());
    let stats = s.nav.worktree_stats.get(&wt.id).copied();

    let mut title = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(icon(&icons::GIT_BRANCH, 14.0).color(c.text_muted))
        .child(
            text(wt.branch.clone().unwrap_or_else(|| "Detached HEAD".into()))
                .font(TextStyle::new(14.0, 500.0).mono().lh(20.0))
                .color(c.primary)
                .min_w(0.0)
                .shrink()
                .truncate(),
        );
    if let Some((add, del)) = stats {
        title = title.child(
            row()
                .key("stats")
                .label(format!("{add} additions, {del} deletions"))
                .gap(6.0)
                .center_y()
                .child(text(format!("+{add}")).font(ty::diff_stat()).color(c.success).single_line())
                .child(
                    text(format!("\u{2212}{del}"))
                        .font(ty::diff_stat())
                        .color(c.diff_remove)
                        .single_line(),
                ),
        );
    }
    title = title.child(spacer());
    if current {
        title = title.child(Badge::new("Current").variant(BadgeVariant::Subtle).build(k));
    }
    if let Some(host) = &wt.host {
        title = title.child(components::host_badge(host));
    }

    col()
        .key(format!("wt-{}", wt.id))
        .w_full()
        .min_w(0.0)
        .padding(16.0)
        .radius(r::XL)
        .border(1.0, c.border.alpha(0.70))
        .fill(Color::TRANSPARENT)
        .child(title)
        .child(
            text(wt.worktree_path.clone())
                .key("path")
                .mt(4.0)
                .font(ty::mono_xs())
                .color(c.text_muted)
                .wrap_anywhere(),
        )
        .child(
            row()
                .key("actions")
                .mt(12.0)
                .gap(8.0)
                .child(
                    components::forms::compact_outline_button(
                        "Open terminal",
                        false,
                        move |st: &mut AppState| st.open_worktree_terminal(&shell_id),
                        k,
                    )
                    .key(format!("wt-open-terminal-{}", wt.id)),
                )
                .child(
                    components::forms::compact_outline_button(
                        "Open diff",
                        false,
                        move |st: &mut AppState| st.select_worktree(&id),
                        k,
                    )
                    .key(format!("wt-open-diff-{}", wt.id)),
                )
                .child(
                    Button::new("Unlink")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .on_press(move |st: &mut AppState| st.unlink_worktree(&unlink_id))
                        .build(k),
                ),
        )
}

/// `Create worktree` / `Link worktree` dialog (`sm:max-w-lg`).
fn worktree_dialog(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(form) = s.context.worktree_form else {
        return;
    };
    let remote = s.active_project().and_then(|p| p.host.clone());
    let description = match &remote {
        Some(host) => format!("Paths refer to directories on {host}."),
        None if cfg!(target_arch = "wasm32") => "Paths refer to directories on the server.".into(),
        None => "Worktrees belong to this project.".into(),
    };
    let path_label = format!(
        "{}{}",
        match &remote {
            Some(host) => format!("Path on {host}"),
            None if cfg!(target_arch = "wasm32") => "Server path".into(),
            None => "Path".into(),
        },
        if form == WorktreeForm::Create {
            " (optional)"
        } else {
            ""
        }
    );
    let create = form == WorktreeForm::Create;
    let mut body = col().w_full().gap(16.0);
    if create {
        body = body.child(
            col().w_full().gap(6.0).child(components::forms::field_label("Name")).child(
                TextInput::new(&s.context.worktree_draft)
                    .placeholder("feature-name")
                    .label("Name")
                    .width(None)
                    .height(sz::BTN_DEFAULT)
                    .on_edit(|st: &mut AppState| &mut st.context.worktree_draft)
                    .on_submit(|st: &mut AppState, _| st.submit_worktree_form())
                    .build(k)
                    .key("worktree-name"),
            ),
        );
    }
    body = body
        .child(
            col().w_full().gap(6.0).child(components::forms::field_label(path_label)).child(
                TextInput::new(&s.context.worktree_path_draft)
                    .placeholder("/path/to/worktree")
                    .label("Path")
                    .width(None)
                    .height(sz::BTN_DEFAULT)
                    .text_style(ty::mono_sm())
                    .on_edit(|st: &mut AppState| &mut st.context.worktree_path_draft)
                    .on_submit(|st: &mut AppState, _| st.submit_worktree_form())
                    .build(k)
                    .key("worktree-path"),
            ),
        )
        .children(error_line(s));
    let ready = if create {
        !s.context.worktree_draft.text.trim().is_empty()
    } else {
        !s.context.worktree_path_draft.text.trim().is_empty()
    };
    let footer = components::forms::compact_primary_button(
        if create { "Create" } else { "Link" },
        !ready || s.conn == ConnState::Connecting,
        |st: &mut AppState| st.submit_worktree_form(),
        k,
    );
    components::modal_dialog(
        "worktree-dialog",
        if create {
            "Create worktree"
        } else {
            "Link worktree"
        },
        Some(description),
        true,
        if mobile { 356.0 } else { WORKTREE_DIALOG_W },
        body,
        Some(footer),
        |st: &mut AppState| st.close_worktree_form(),
        k,
        layer,
    );
}

// ---------------------------------------------------------------------------
// History
// ---------------------------------------------------------------------------

fn harness_name(provider: &str) -> &'static str {
    match provider {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "agy" | "antigravity" => "Antigravity",
        _ => "Agent",
    }
}

fn history_provider_access(st: &mut AppState) -> &mut rune_kit::SelectState {
    &mut st.context.history_provider_select
}

fn history_choose_provider(st: &mut AppState, value: &str, _: &mut rune::Tx) {
    let provider = (value != "all").then(|| value.to_owned());
    st.set_history_provider(provider);
}

fn history_page(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let reading = s.context.history_open.is_some();
    if mobile {
        return if reading {
            history_reader(s, k, true)
        } else {
            history_list(s, k, true, layer)
        };
    }
    row()
        .key("history-page")
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(history_list(s, k, false, layer))
        .child(history_reader(s, k, false))
}

/// `HistoryTree.vue`: day headings (`h-7 text-[12.5px] font-medium` + count) over `34px`
/// rows of harness icon, title and corner time.
fn history_list(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) -> El {
    let c = theme::c();
    let today = today_days();
    let groups = s.context.history_groups(today);
    let mut rows = col().key("history-groups").w_full().px(6.0).pb(16.0);
    if s.conn == crate::state::ConnState::Live && !s.context.history_query.text.trim().is_empty() {
        if s.context.history_search_pending() {
            rows = rows.child(text("Searching…").font(ty::caption()));
        } else if s.context.showing_search() {
            rows = rows.child(text("Search · up to 50 results per host").font(ty::caption()));
        }
    }
    rows = rows.children(error_line(s));
    if s.context.history_open.is_none()
        && let Some(error) = s.history_resume_error()
    {
        rows = rows.child(
            text(error.to_owned())
                .key("history-resume-error")
                .role("alert")
                .px(10.0)
                .py(6.0)
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        );
    }
    if groups.is_empty() && !s.context.pending_lists.contains("search") {
        let searching = !s.context.history_query.text.trim().is_empty();
        rows = rows.child(
            text(if s.context.history_loading {
                "Loading…".to_owned()
            } else if searching {
                format!(
                    "No conversations match “{}”{}",
                    s.context.history_query.text.trim(),
                    if s.context.more.contains("history") && !s.context.showing_search() {
                        " in loaded rows"
                    } else {
                        ""
                    }
                )
            } else {
                "No conversations yet".to_owned()
            })
            .key("history-empty")
            .px(10.0)
            .py(8.0)
            .font(ty::sub_135())
            .color(c.text_muted)
            .wrap(),
        );
    }
    for (index, group) in groups.into_iter().enumerate() {
        rows = rows
            .child(
                row()
                    .key(format!("history-day-{}", group.label))
                    .role("heading")
                    .w_full()
                    .h(sz::BTN_XS)
                    .mt(if index > 0 { 12.0 } else { 0.0 })
                    .pl(10.0)
                    .pr(6.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(group.label.clone())
                            .font(ty::compact_125())
                            .color(c.text_muted)
                            .grow(1.0)
                            .single_line(),
                    )
                    .child(
                        text(group.items.len().to_string())
                            .font(ty::compact_125())
                            .color(c.text_muted.alpha(0.60))
                            .single_line(),
                    ),
            )
            .child(
                col()
                    .w_full()
                    .gap(2.0)
                    .children(group.items.into_iter().map(|entry| history_row(s, entry, today))),
            );
    }

    if s.context.more.contains("history")
        && !s.context.pending_lists.contains("history")
        && !s.context.showing_search()
    {
        rows = rows.child(components::forms::xs_ghost_button(
            "Load more",
            |st: &mut AppState| st.more_context("history"),
            k,
        ));
    }
    let mut provider_options = vec![SelectOption::new("all", "All harnesses")];
    provider_options
        .extend(HISTORY_PROVIDERS.iter().map(|(value, label)| SelectOption::new(*value, *label)));
    let current_provider = s.context.history_provider.as_deref().unwrap_or("all");
    let provider_select = if mobile {
        components::inline_select_mobile(
            "history-provider-filter",
            &s.context.history_provider_select,
            &provider_options,
            history_provider_access,
            Some(current_provider),
            "Filter history",
            Placement::BottomStart,
            history_choose_provider,
            k,
            layer,
            s.sheet_bottom_inset(),
        )
    } else {
        components::inline_select(
            "history-provider-filter",
            &s.context.history_provider_select,
            &provider_options,
            history_provider_access,
            Some(current_provider),
            "Filter history",
            Placement::BottomStart,
            history_choose_provider,
            k,
            layer,
        )
    };
    let filters = row()
        .key("history-filters")
        .w_full()
        .min_w(0.0)
        .px(if mobile { 4.0 } else { 8.0 })
        .pb(6.0)
        .gap(8.0)
        .center_y()
        .child(provider_select)
        .child(spacer())
        .child(components::forms::checkbox(
            s.context.history_search_reviews,
            "Approval reviews",
            None,
            |st: &mut AppState| {
                let enabled = !st.context.history_search_reviews;
                st.set_history_search_reviews(enabled);
            },
            k,
        ));
    let list = col()
        .key("history-list")
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .child(
            row()
                .key("history-search")
                .w_full()
                .px(if mobile { 4.0 } else { 8.0 })
                .pt(8.0)
                .pb(6.0)
                .child(history_search_field(&s.context.history_query, k)),
        )
        .child(filters)
        .child(
            col()
                .key("history-scroll")
                .grow(1.0)
                .w_full()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(rows),
        );
    if mobile {
        list.grow(1.0).w_full()
    } else {
        list.w(HISTORY_LIST_W).border_sides([0.0, 1.0, 0.0, 0.0], theme::c().border_60)
    }
}

fn history_row(s: &AppState, entry: &HistoryEntry, today: i64) -> El {
    let c = theme::c();
    let id = entry.id.clone();
    let resume_id = entry.id.clone();
    let active = s.context.history_open.as_deref() == Some(entry.id.as_str());
    let provider = if entry.provider.is_empty() {
        "agent"
    } else {
        entry.provider.as_str()
    };
    let title = entry.display_title();
    let can_resume = s.history_entry_resumable(entry);
    let resume_busy = s.history_resume_busy(&entry.id);
    let mut preview_text = String::new();
    let mut preview_spans = Vec::new();
    if let Some(raw) = entry.preview() {
        // Search previews mark matches with control characters; only spans carry the mark.
        for (index, part) in raw.split(['\u{2}', '\u{3}']).enumerate() {
            if part.is_empty() {
                continue;
            }
            let start = preview_text.len();
            preview_text.push_str(part);
            let end = preview_text.len();
            if index % 2 == 1 {
                preview_spans.push(Span::new(start, end).bg(c.warning.alpha(0.22), 1.0));
            }
        }
    }
    let has_preview = !preview_text.is_empty();
    let title_line = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(
            text(title.clone())
                .font(ty::ui_row())
                .color(if active {
                    c.primary
                } else {
                    c.primary.alpha(0.85)
                })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(entry.host_label().map(|host| {
            text(host.to_owned())
                .key(format!("history-host-{}", entry.id))
                .font(ty::meta_11())
                .color(c.text_muted)
                .single_line()
        }));
    let mut body = col().grow(1.0).min_w(0.0).gap(2.0).child(title_line);
    if has_preview {
        let mut preview = text(preview_text)
            .key(format!("history-preview-{}", entry.id))
            .font(ty::caption())
            .color(c.text_muted)
            .w_full()
            .min_w(0.0)
            .truncate();
        if !preview_spans.is_empty() {
            preview = preview.spans(preview_spans);
        }
        body = body.child(preview);
    }
    let base = row()
        .key(format!("history-{}", entry.id))
        .role("button")
        .focusable(true)
        .label(title.clone())
        .help(title.clone())
        .a11y_selected(active)
        .w_full()
        .min_w(0.0)
        .pl(8.0)
        .pr(6.0)
        .gap(10.0);
    let base = if has_preview {
        base.min_h(34.0).py(5.0)
    } else {
        base.h(34.0)
    };
    let mut time_text = text(entry.corner_time(today))
        .font(TextStyle::new(12.0, 400.0).lh(20.0))
        .color(c.text_muted.alpha(0.80))
        .align(rune::Align::End)
        .w_full()
        .single_line();
    if can_resume {
        time_text = time_text.group_opacity(1.0, 0.0);
    }
    let mut corner = el().key("corner").min_w(38.0).h(20.0).child(time_text);
    if can_resume {
        let mut resume = row()
            .key(format!("history-resume-{}", entry.id))
            .role("button")
            .label(format!("Resume {}", entry.display_title()))
            .help(format!("Resume in a new {} agent", harness_name(provider)))
            .pin(None, Some(0.0), Some(0.0), Some(0.0))
            .w(24.0)
            .radius(r::BASE)
            .center()
            .fill(Color::TRANSPARENT)
            .hover_fill(c.chip_hover)
            .group_opacity(0.0, 1.0)
            .child(icon(&glyphs::PLAY, 12.0).color(c.text_muted));
        if resume_busy {
            resume = resume.opacity(0.5);
        } else {
            resume = resume.on_press(move |st: &mut AppState| st.resume_from_history(&resume_id));
        }
        corner = corner.child(resume);
    }
    base.radius(r::TAB)
        .center_y()
        .hover_group()
        .fill(if active {
            c.row_active
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if active {
            c.row_active
        } else {
            c.muted.alpha(0.50)
        })
        .on_press(move |st: &mut AppState| st.open_history(&id))
        .child(icon(icons::harness_icon(provider), 14.0).color(c.text_muted))
        .child(body)
        .child(corner)
}

/// `HistoryTranscriptPane.vue`: title and Resume, a meta line, then the read-only transcript.
fn history_reader(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let Some(open) = s.context.history_open.as_deref() else {
        return col().key("history-reader").grow(1.0).min_w(0.0).h_full().center().child(
            text("Choose a conversation to read it.")
                .font(ty::body())
                .color(c.text_muted)
                .single_line(),
        );
    };
    // Search can open a conversation the list doesn't hold. Until it loads, only its ID is known.
    let unknown = HistoryEntry {
        id: open.to_owned(),
        ..HistoryEntry::default()
    };
    let entry = s.context.history_entry(open).unwrap_or(&unknown);
    let provider = if entry.provider.is_empty() {
        "agent"
    } else {
        entry.provider.as_str()
    };
    let resume_id = entry.id.clone();
    let can_resume = s.history_entry_resumable(entry);
    let resume_busy = s.history_resume_busy(&entry.id);
    let resume_error = s.history_resume_error().map(str::to_owned);

    let mut title_row = row().w_full().h(41.0).gap(12.0).center_y();
    if mobile {
        title_row = title_row.child(components::icon_button(
            "history-back",
            &icons::CHEVRON_LEFT,
            "Back to history",
            sz::BTN_SM,
            |st: &mut AppState| st.context.close_history(),
        ));
    }
    title_row = title_row.child(
        text(entry.display_title())
            .font(ty::context_header())
            .color(c.primary)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
    );
    if can_resume {
        title_row = title_row.child(
            Button::new(if resume_busy { "Resuming…" } else { "Resume" })
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .icon(&glyphs::PLAY)
                .disabled(resume_busy)
                .on_press(move |st: &mut AppState| st.resume_from_history(&resume_id))
                .build(k)
                .key("history-reader-resume"),
        );
    }

    let mut meta = row()
        .key("history-reader-meta")
        .w_full()
        .min_w(0.0)
        .h(sz::BTN_SM)
        .gap(6.0)
        .center_y()
        .child(icon(icons::harness_icon(provider), 14.0).color(c.text_muted))
        .child(
            text(harness_name(provider))
                .font(ty::tool_row())
                .color(c.text_muted)
                .single_line(),
        );
    if let Some(host) = entry.host_label() {
        meta = meta
            .child(text("·").font(ty::tool_row()).color(c.text_muted).single_line())
            .child(
                text(host.to_owned())
                    .key("history-reader-host")
                    .font(ty::tool_row())
                    .color(c.text_muted)
                    .single_line(),
            );
    }
    let started = crate::state::context::short_time(entry.started_at.as_deref().unwrap_or(""));
    let mut first = !started.is_empty();
    for part in [
        started,
        if entry.message_count > 0 {
            format!("{} messages", entry.message_count)
        } else {
            String::new()
        },
        entry.cwd.clone().unwrap_or_default(),
    ] {
        if part.is_empty() {
            continue;
        }
        meta = meta.child(text("·").font(ty::tool_row()).color(c.text_muted).single_line());
        if first {
            meta =
                meta.child(icon(&super::context_sidebar::icons::CLOCK, 12.0).color(c.text_muted));
            first = false;
        }
        meta = meta.child(
            text(part)
                .font(ty::tool_row())
                .color(c.text_muted)
                .min_w(0.0)
                .shrink()
                .truncate(),
        );
    }
    let header = col()
        .key("history-reader-header")
        .w_full()
        .max_w(sz::CONVERSATION_MAX_W)
        .self_center()
        .px(16.0)
        .pb(12.0)
        .child(title_row)
        .child(meta)
        .children(resume_error.map(|error| {
            text(error)
                .key("history-resume-error")
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .wrap()
        }))
        .children(
            s.context
                .notice
                .clone()
                .map(|notice| text(notice).font(ty::caption()).color(c.text_muted).wrap()),
        );

    let md_style = theme::patterm_markdown_style(k);
    let items: Vec<TranscriptItem<'_>> = s
        .context
        .history_rows
        .iter()
        .map(|row| TranscriptItem {
            row,
            send: SendDelivery::Sent,
        })
        .collect();
    let rows = transcript::render_grouped(
        &items,
        &s.context.history_expanded,
        &md_style,
        mobile,
        TranscriptHooks {
            native_owner: None,
            copied_key: s.shell.copied_key(),
            media: None,
            cx: None,
            key_prefix: HISTORY_ROW_PREFIX,
            show_working_dot: false,
            bot_bubbles: false,
            tool_names: s.settings.appearance.conversation_tool_names,
            breakout: patterm_protocol::settings::ConversationBreakout::Off,
            prose_width: None,
            on_toggle_expand: AppState::toggle_history_row,
            on_retry_send: |_, _| {},
        },
    );
    let status = if s.context.history_rows_loading {
        Some((false, "Loading conversation…".to_owned()))
    } else if let Some(err) = &s.context.history_rows_error {
        Some((true, err.clone()))
    } else if s.context.history_rows.is_empty() {
        Some((false, "Nothing to show in this conversation.".to_owned()))
    } else {
        None
    };

    let older = if s.context.history_older_loading {
        Some(
            text("Loading older messages…")
                .key("history-older-loading")
                .py(16.0)
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        )
    } else if let Some(error) = &s.context.history_older_error {
        Some(
            text(error.clone())
                .key("history-older-error")
                .role("alert")
                .py(16.0)
                .font(ty::caption())
                .color(c.danger)
                .wrap(),
        )
    } else if s.context.history_window_offset > 0 {
        Some(
            components::forms::xs_ghost_button(
                "Load older messages",
                |st: &mut AppState| st.load_older_history(),
                k,
            )
            .key("history-load-older"),
        )
    } else {
        None
    };

    col()
        .key("history-reader")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .child(header)
        .child(
            col()
                .key("history-transcript")
                .grow(1.0)
                .w_full()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .key("history-transcript-col")
                        .w_full()
                        .max_w(sz::CONVERSATION_MAX_W)
                        .self_center()
                        .px(16.0)
                        .pt(8.0)
                        .pb(24.0)
                        .children(status.map(|(danger, message)| {
                            text(message)
                                .key("history-transcript-status")
                                .py(24.0)
                                .font(ty::body())
                                .color(if danger { c.danger } else { c.text_muted })
                                .wrap()
                        }))
                        .children(older)
                        .children(rows),
                ),
        )
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use crate::state::context::{ProjectPageKind, WorktreeForm};
    use crate::state::{AppState, MobileScreen, Tab};

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn live(rt: &Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn open(page: ProjectPageKind, size: (f32, f32)) -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.tab = Tab::ProjectPages;
        state.mobile_screen = MobileScreen::Detail;
        state.context.page = page;
        state.context.sidebar_open = false;
        state.ensure_context_loaded();
        let mut rt = Runtime::new(state, crate::views::view, size, Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    #[test]
    fn an_unlisted_conversation_opens_at_its_matched_message() {
        use crate::net::{NetClient, NetEvent};
        for size in [(1280.0, 800.0), (390.0, 844.0)] {
            let mut rt = open(ProjectPageKind::History, size);
            rt.state.conn = crate::state::ConnState::Live;
            let net = NetClient::connect("http://127.0.0.1:9".into(), std::sync::Arc::new(|_| {}));
            rt.state.net = Some(net);
            rt.state.open_history_at("conv_old", Some("msg_151"));
            settle(&mut rt);
            assert!(
                live(&rt, "history-transcript-status").is_some(),
                "it says it's loading"
            );

            // The match is a folded step, so the message before it is shown.
            let messages: Vec<_> = (50..250)
                .map(|i| {
                    let (role, kind) = if i == 151 {
                        ("assistant", "tool")
                    } else {
                        ("user", "text")
                    };
                    serde_json::json!({
                        "id": format!("msg_{i}"), "role": role, "kind": kind,
                        "text": format!("Message {i}"),
                    })
                })
                .collect();
            let page = serde_json::json!({
                "conversation": { "id": "conv_old", "title": "Old work", "messageCount": 300 },
                "offset": 50, "messages": messages,
            });
            let id = format!("ctxh:{}:conv_old", rt.state.context.history_read_seq);
            rt.update(|st, tx| {
                let reply = NetEvent::RpcReply {
                    id,
                    ok: true,
                    result: Some(page),
                    error: None,
                };
                st.on_net_event(reply, tx);
            });
            settle(&mut rt);
            let view = live(&rt, "history-transcript").expect("the reader").rect;
            let row = live(&rt, "history-row-msg_150").expect("the message").rect;
            assert!(
                row[1] >= view[1] && row[1] + row[3] <= view[1] + view[3],
                "{row:?} in {view:?}"
            );
            assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some("Old work")));
        }
    }

    #[test]
    fn pages_have_no_shared_tab_strip() {
        for page in ProjectPageKind::all() {
            let rt = open(page, (1280.0, 800.0));
            assert!(live(&rt, "project-toolbar").is_none(), "{page:?}");
            assert!(live(&rt, "project-page-tabs").is_none(), "{page:?}");
            assert!(live(&rt, "project-pages").is_some(), "{page:?}");
        }
    }

    #[test]
    fn todos_group_by_status_and_open_in_a_dialog() {
        let mut rt = open(ProjectPageKind::Todos, (1280.0, 800.0));
        let column = live(&rt, "todos-page-column").expect("todos column");
        assert!(column.target[2] <= 960.5, "max-w-[960px]: {:?}", column.target);
        assert!(live(&rt, "todo-group-in_progress").is_some());
        let first = rt.state.context.todo_groups()[0].items[0].id.clone();
        let row = live(&rt, &format!("todo-{first}")).expect("todo row");
        assert!((row.target[3] - 36.0).abs() < 4.5, "h-9 row: {:?}", row.target);

        // Completed starts folded; its heading toggles it.
        let done = rt
            .state
            .context
            .todos
            .iter()
            .find(|t| t.status == patterm_protocol::context::TodoStatus::Completed)
            .map(|t| t.id.clone())
            .expect("a completed demo todo");
        assert!(live(&rt, &format!("todo-{done}")).is_none());
        rt.click("todo-group-completed");
        settle(&mut rt);
        assert!(live(&rt, &format!("todo-{done}")).is_some());

        rt.click(&format!("todo-{first}"));
        settle(&mut rt);
        assert_eq!(rt.state.context.selected_todo.as_deref(), Some(first.as_str()));
        assert!(
            live(&rt, &format!("todo-detail-{first}")).is_some(),
            "dialog shows the todo"
        );
        rt.click("todo-detail-close");
        settle(&mut rt);
        assert!(rt.state.context.selected_todo.is_none());
        assert!(live(&rt, &format!("todo-detail-{first}")).is_none());
    }

    #[test]
    fn worktree_dialogs_create_and_link() {
        let mut rt = open(ProjectPageKind::Worktrees, (1280.0, 800.0));
        assert!(live(&rt, "worktree-dialog").is_none(), "no inline form");
        let card = live(&rt, "wt-wt_ctx").expect("worktree card");
        assert!(card.target[2] > 400.0);
        assert!(live(&rt, "wt-open-terminal-wt_ctx").is_some());
        rt.click("wt-open-terminal-wt_ctx");
        settle(&mut rt);
        assert!(rt.state.shell.terminal_drawer_open, "opens the drawer");
        assert!(
            rt.state.processes.iter().any(|p| p.worktree_id.as_deref() == Some("wt_ctx")),
            "a shell for the worktree"
        );
        rt.click("worktree-create-open");
        settle(&mut rt);
        assert_eq!(rt.state.context.worktree_form, Some(WorktreeForm::Create));
        assert!(live(&rt, "worktree-name").is_some());
        rt.update(|s, _| {
            s.context.worktree_draft.replace_text("dialog-made");
            s.submit_worktree_form();
        });
        settle(&mut rt);
        assert!(rt.state.context.worktree_form.is_none());
        assert!(
            rt.state
                .context
                .worktrees
                .iter()
                .any(|w| w.branch.as_deref() == Some("patterm/dialog-made"))
        );

        rt.click("worktree-link-open");
        settle(&mut rt);
        assert_eq!(rt.state.context.worktree_form, Some(WorktreeForm::Link));
        assert!(live(&rt, "worktree-name").is_none(), "Link asks only for a path");
        assert!(live(&rt, "worktree-path").is_some());
    }

    #[test]
    fn scratchpads_tabs_count_and_document_is_capped() {
        let mut rt = open(ProjectPageKind::Scratchpads, (1280.0, 800.0));
        assert!(live(&rt, "scratch-tab-active").is_some());
        assert!(live(&rt, "scratch-tab-archived").is_some());
        let pad = rt.state.context.visible_scratchpads()[0].id.clone();
        let row = live(&rt, &format!("pad-{pad}")).expect("pad row");
        assert!((row.target[3] - 40.0).abs() < 0.5, "h-10 row: {:?}", row.target);
        rt.click(&format!("pad-{pad}"));
        settle(&mut rt);
        let doc = live(&rt, "scratchpad-doc-column").expect("document");
        assert!(doc.target[2] <= 648.5, "72ch document: {:?}", doc.target);
        rt.click("scratch-back");
        settle(&mut rt);
        assert!(!rt.state.context.scratch_open);
    }

    #[test]
    fn history_rows_open_a_transcript() {
        let mut rt = open(ProjectPageKind::History, (1280.0, 800.0));
        assert!(live(&rt, "history-filters").is_some());
        let row = live(&rt, "history-conv_ctx").expect("history row");
        assert!((row.target[3] - 34.0).abs() < 0.5, "34px row: {:?}", row.target);
        rt.click("history-conv_ctx");
        settle(&mut rt);
        assert_eq!(rt.state.context.history_open.as_deref(), Some("conv_ctx"));
        assert!(live(&rt, "history-reader-resume").is_some());
        assert!(!rt.state.context.history_rows.is_empty());
        assert!(
            live(&rt, "history-transcript-status").is_none(),
            "transcript rows render"
        );

        // Remote rows are host-labelled and rows without a native ID cannot resume.
        rt.update(|s, _| {
            s.context.history[0].host = Some("desk".into());
            if let Some(entry) =
                s.context.history.iter_mut().find(|entry| entry.id == "conv_protocol")
            {
                entry.provider_conversation_id = None;
            }
        });
        settle(&mut rt);
        assert!(live(&rt, "history-host-conv_ctx").is_some());
        assert!(live(&rt, "history-resume-conv_ctx").is_some());
        assert!(live(&rt, "history-resume-conv_protocol").is_none());
        assert!(live(&rt, "history-reader-host").is_some());
    }

    #[test]
    fn phone_keeps_a_back_header() {
        let mut rt = open(ProjectPageKind::History, (390.0, 844.0));
        assert!(live(&rt, "project-phone-header").is_some());
        rt.click("history-conv_ctx");
        settle(&mut rt);
        assert!(live(&rt, "history-back").is_some());
        assert!(
            live(&rt, "history-list").is_none(),
            "reader replaces the list on a phone"
        );
        rt.click("history-back");
        settle(&mut rt);
        assert!(live(&rt, "history-list").is_some());
    }
}
