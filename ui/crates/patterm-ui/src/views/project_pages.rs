//! Project pages: Todos, Scratchpads, Worktrees and imported History.
//!
//! One page shell with a tab strip, then a master-detail body per kind. All
//! pages read `AppState::context` and work offline with the demo fixtures.

use patterm_protocol::context::{ScratchpadStatus, TodoPriority, TodoStatus};
use patterm_protocol::worktrees::Worktree;
use rune::{El, ScrollSpec, TextStyle, col, icon, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Markdown, TextArea, TextInput,
};

use crate::components;
use crate::state::context::{HistoryEntry, ProjectPageKind, TodoFilter};
use crate::state::{AppState, ConnState};
use crate::theme::{self, icons};
use crate::views::context_sidebar::icons as ctx_icons;

pub fn view(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    col()
        .key("project-pages")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(toolbar(s, k, mobile))
        .child(match s.context.page {
            ProjectPageKind::Todos => todos_page(s, k, mobile),
            ProjectPageKind::Scratchpads => scratchpads_page(s, k, mobile),
            ProjectPageKind::Worktrees => worktrees_page(s, k, mobile),
            ProjectPageKind::History => history_page(s, k, mobile),
        })
}

fn toolbar(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let mut title_row = row().gap(8.0).center_y().min_w(0.0);
    if mobile {
        title_row = title_row.child(super::mobile_back_btn());
    }
    title_row = title_row
        .child(icon(&icons::FOLDER, 15.0).color(c.text_muted))
        .child(
            text(
                s.active_project()
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "Project".into()),
            )
            .font(TextStyle::new(14.5, 540.0).lh(19.0))
            .color(c.primary)
            .truncate(),
        );
    if let Some(host) = s.active_project().and_then(|p| p.host.clone()) {
        title_row = title_row.child(Badge::new(host).variant(BadgeVariant::Subtle).build(k));
    }
    title_row = title_row.child(spacer()).child(components::icon_button(
        "project-refresh",
        &icons::REFRESH,
        "Refresh project context",
        28.0,
        |st: &mut AppState| st.refresh_context(),
    ));

    let tab_kinds = ProjectPageKind::all();
    let tab_labels: Vec<&str> = tab_kinds.iter().map(|k| k.label()).collect();
    let tab_idx = tab_kinds.iter().position(|k| *k == s.context.page);
    let tabs = components::forms::segmented_tabs(
        &tab_labels,
        tab_idx,
        "Project pages",
        |st: &mut AppState, i, _| {
            if let Some(&kind) = ProjectPageKind::all().get(i) {
                st.context.page = kind;
                st.ensure_context_loaded();
            }
        },
        k,
    )
    .key("project-page-tabs");

    col()
        .key("project-toolbar")
        .w_full()
        .min_w(0.0)
        .px(if mobile { 8.0 } else { 16.0 })
        .py(8.0)
        .gap(8.0)
        .fill(c.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(title_row)
        .child(tabs)
}

// ---------------------------------------------------------------------------
// Todos
// ---------------------------------------------------------------------------

fn todos_page(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let list = todo_list(s, k, mobile);
    let detail = todo_detail(s, k);

    let body = if mobile {
        if s.context.selected_todo.is_some() {
            col()
                .key("todos-mobile-detail")
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .scroll(ScrollSpec::default())
                .child(
                    row().w_full().child(
                        Button::new("Todos")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .icon(&icons::CHEVRON_LEFT)
                            .on_press(|st: &mut AppState| st.context.selected_todo = None)
                            .build(k),
                    ),
                )
                .child(detail)
        } else {
            list
        }
    } else {
        row()
            .key("todos-desktop")
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .w_full()
            .child(list.clone())
            .child(
                col()
                    .key("todos-detail-pane")
                    .w(if s.context.selected_todo.is_some() {
                        360.0
                    } else {
                        0.0
                    })
                    .h_full()
                    .min_h(0.0)
                    .padding(if s.context.selected_todo.is_some() {
                        14.0
                    } else {
                        0.0
                    })
                    .border_sides([1.0, 0.0, 0.0, 0.0], c.border_shell)
                    .scroll(ScrollSpec::default())
                    .children(s.context.selected_todo.is_some().then(|| detail)),
            )
    };
    body
}

fn todo_list(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let filters =
        row()
            .gap(4.0)
            .children(
                [TodoFilter::All, TodoFilter::Open, TodoFilter::Done].map(|filter| {
                    components::seg_button(
                        filter.label(),
                        s.context.todo_filter == filter,
                        move |st: &mut AppState| {
                            st.context.todo_filter = filter;
                        },
                    )
                }),
            );

    let search = TextInput::new(&s.context.todo_query)
        .placeholder("Search todos")
        .label("Search todos")
        .width(None)
        .on_edit(|st: &mut AppState| &mut st.context.todo_query)
        .build(k)
        .min_w(0.0);

    let search_row = if mobile {
        col().w_full().gap(6.0).child(filters).child(search)
    } else {
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(filters)
            .child(search)
    };

    let priority = row().gap(4.0).children(
        [
            (TodoPriority::Low, "Low"),
            (TodoPriority::Medium, "Medium"),
            (TodoPriority::High, "High"),
        ]
        .map(|(value, label)| {
            components::seg_button(
                label,
                s.context.todo_priority == value,
                move |st: &mut AppState| {
                    st.context.todo_priority = value;
                },
            )
        }),
    );
    let add = TextInput::new(&s.context.todo_draft)
        .placeholder("Add a todo and press Enter")
        .label("New todo title")
        .width(None)
        .on_edit(|st: &mut AppState| &mut st.context.todo_draft)
        .on_submit(|st: &mut AppState, _| st.create_todo(false))
        .build(k)
        .min_w(0.0);
    let add_row = col().w_full().gap(6.0).child(add).child(
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(priority)
            .child(spacer())
            .child(
                Button::new("Add todo")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|st: &mut AppState| st.create_todo(false))
                    .build(k),
            ),
    );

    let visible = s.context.visible_todos();
    let rows: Vec<El> = if visible.is_empty() {
        vec![components::empty_state(
            "todos-empty",
            "No matching todos",
            Some("Try All or clear the search.".into()),
            false,
        )]
    } else {
        visible
            .into_iter()
            .map(|todo| todo_row(s, todo, mobile))
            .collect()
    };

    col()
        .key("todos-list")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .padding(14.0)
        .gap(10.0)
        .child(add_row)
        .child(search_row)
        .child(
            col()
                .key("todos-scroll")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .gap(2.0)
                .scroll(ScrollSpec::default())
                .children(rows),
        )
        .children(s.context.error.clone().map(|error| {
            text(error)
                .font(TextStyle::new(12.0, 440.0).lh(17.0))
                .color(c.danger)
                .wrap()
        }))
}

fn todo_row(s: &AppState, todo: &patterm_protocol::context::Todo, mobile: bool) -> El {
    let c = theme::c();
    let id = todo.id.clone();
    let status_id = todo.id.clone();
    let selected = s.context.selected_todo.as_deref() == Some(todo.id.as_str());
    let completed = todo.status == TodoStatus::Completed;
    let waiting = todo
        .blockers
        .iter()
        .filter(|b| b.status != TodoStatus::Completed)
        .map(|b| b.title.clone())
        .collect::<Vec<_>>()
        .join(", ");

    let mut title_block = col().grow(1.0).min_w(0.0).gap(1.0).child(
        text(todo.title.clone())
            .font(TextStyle::new(13.5, 480.0).lh(19.0))
            .color(if completed { c.text_muted } else { c.primary })
            .truncate(),
    );
    if !waiting.is_empty() {
        title_block = title_block.child(
            text(format!("Waiting on {waiting}"))
                .font(TextStyle::new(11.5, 400.0).lh(16.0))
                .color(c.warning)
                .truncate(),
        );
    }

    row()
        .key(format!("todo-{}", todo.id))
        .role("button")
        .label(format!("Open {}", todo.title))
        .w_full()
        .min_w(0.0)
        .min_h(if mobile { 48.0 } else { 42.0 })
        .px(8.0)
        .py(6.0)
        .gap(9.0)
        .radius(9.0)
        .continuous_corners()
        .items_center()
        .fill(if selected { c.row_active } else { rune::Color::TRANSPARENT })
        .hover_fill(if selected { c.row_active } else { c.row_hover })
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState| st.select_todo(&id))
        .child(todo_marker(&status_id, todo.status))
        .child(title_block)
        .children((todo.priority != TodoPriority::Medium).then(|| {
            Badge::new(todo.priority.as_str())
                .variant(if todo.priority == TodoPriority::High {
                    BadgeVariant::Warning
                } else {
                    BadgeVariant::Subtle
                })
                .build(theme::patterm_kit())
        }))
        .children(s.active_project().and_then(|p| p.host.clone()).map(|host| {
            Badge::new(host)
                .variant(BadgeVariant::Subtle)
                .build(theme::patterm_kit())
        }))
        .children((!mobile).then(|| {
            text(crate::state::context::short_time(&todo.updated_at))
                .font(TextStyle::new(11.0, 400.0).lh(15.0))
                .color(c.text_faint)
                .single_line()
        }))
        .child(icon(&icons::CHEVRON_RIGHT, 13.0).color(c.text_faint))
}

fn todo_marker(id: &str, status: TodoStatus) -> El {
    let c = theme::c();
    let id = id.to_owned();
    let (fill, border) = match status {
        TodoStatus::Completed => (c.success, c.success),
        TodoStatus::InProgress => (c.warning, c.warning),
        TodoStatus::Open => (rune::Color::TRANSPARENT, c.text_muted.alpha(0.7)),
        TodoStatus::Backlog => (rune::Color::TRANSPARENT, c.text_faint.alpha(0.6)),
    };
    row()
        .key(format!("todo-marker-{id}"))
        .role("button")
        .label("Toggle todo completion")
        .w(24.0)
        .h(24.0)
        .radius(7.0)
        .center()
        .hover_fill(c.row_hover)
        .press_scale(0.92)
        .on_press(move |st: &mut AppState| st.toggle_todo_status(&id))
        .child(
            rune::el()
                .w(14.0)
                .h(14.0)
                .radius(4.0)
                .fill(fill)
                .border(1.4, border),
        )
}

fn todo_detail(s: &AppState, k: &Kit) -> El {
    let c = theme::c();
    let Some(todo) = s.context.selected_todo_record() else {
        return components::empty_state(
            "todo-detail-empty",
            "Select a todo",
            Some("Its notes, status and priority appear here.".into()),
            false,
        );
    };
    let id = todo.id.clone();
    let title = TextInput::new(&s.context.todo_edit_title)
        .label("Title")
        .width(None)
        .on_edit(|st: &mut AppState| &mut st.context.todo_edit_title)
        .build(k);
    let notes = TextArea::new(&s.context.todo_edit_notes)
        .label("Notes")
        .placeholder("Add notes...")
        .width(None)
        .auto_grow(3, 10)
        .on_edit(|st: &mut AppState| &mut st.context.todo_edit_notes)
        .build(k);

    let status_row = row().w_full().gap(4.0).children(
        [
            (TodoStatus::Backlog, "Backlog"),
            (TodoStatus::Open, "Open"),
            (TodoStatus::InProgress, "In progress"),
            (TodoStatus::Completed, "Done"),
        ]
        .map(|(value, label)| {
            let target = id.clone();
            components::seg_button(label, todo.status == value, move |st: &mut AppState| {
                st.set_todo_status(&target, value);
            })
        }),
    );

    let mut blockers = col().w_full().gap(2.0);
    for blocker in todo
        .blockers
        .iter()
        .filter(|b| b.status != TodoStatus::Completed)
    {
        blockers = blockers.child(
            text(format!("Waiting on {}", blocker.title))
                .font(TextStyle::new(11.5, 400.0).lh(16.0))
                .color(c.warning)
                .wrap(),
        );
    }

    col()
        .key(format!("todo-detail-{}", todo.id))
        .w_full()
        .min_w(0.0)
        .gap(9.0)
        .child(
            text(todo.title.clone())
                .font(TextStyle::new(16.0, 600.0).lh(22.0))
                .color(c.primary)
                .wrap(),
        )
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    Badge::new(todo.status.as_str().replace('_', " "))
                        .variant(match todo.status {
                            TodoStatus::Completed => BadgeVariant::Success,
                            TodoStatus::InProgress => BadgeVariant::Warning,
                            _ => BadgeVariant::Subtle,
                        })
                        .build(k),
                )
                .child(
                    Badge::new(todo.priority.as_str())
                        .variant(BadgeVariant::Subtle)
                        .build(k),
                )
                .child(
                    text(format!(
                        "Updated {}",
                        crate::state::context::short_time(&todo.updated_at)
                    ))
                    .font(TextStyle::new(11.5, 400.0).lh(16.0))
                    .color(c.text_faint),
                ),
        )
        .child(components::section_label("Status"))
        .child(status_row)
        .child(components::section_label("Edit"))
        .child(title)
        .child(notes)
        .children((!todo.assignments.is_empty()).then(|| {
            text(format!(
                "Assigned to {}",
                todo.assignments
                    .iter()
                    .map(|a| {
                        if a == "user" {
                            "you".to_owned()
                        } else {
                            a.clone()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .font(TextStyle::new(11.5, 400.0).lh(16.0))
            .color(c.text_muted)
        }))
        .child(blockers)
        .child(
            row().gap(6.0).child(
                Button::new("Save todo")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|st: &mut AppState| st.save_todo_edits())
                    .build(k),
            ),
        )
}

// ---------------------------------------------------------------------------
// Scratchpads
// ---------------------------------------------------------------------------

fn scratchpads_page(s: &AppState, k: &Kit, mobile: bool) -> El {
    if s.context.scratch_open {
        return scratchpad_detail(s, k);
    }
    let c = theme::c();
    let tabs =
        row().gap(4.0).children(
            [(true, "Active"), (false, "Archived")].map(|(active, label)| {
                let target = if active {
                    crate::state::context::ScratchTab::Active
                } else {
                    crate::state::context::ScratchTab::Archived
                };
                components::seg_button(
                    label,
                    (s.context.scratch_tab == crate::state::context::ScratchTab::Active) == active,
                    move |st: &mut AppState| st.context.scratch_tab = target,
                )
            }),
        );
    let search = TextInput::new(&s.context.scratch_query)
        .placeholder("Search scratchpads")
        .label("Search scratchpads")
        .width(None)
        .on_edit(|st: &mut AppState| &mut st.context.scratch_query)
        .build(k)
        .min_w(0.0);
    let new_title = TextInput::new(&s.context.scratchpad_draft)
        .placeholder("New scratchpad title")
        .label("New scratchpad title")
        .width(if mobile { None } else { Some(420.0) })
        .on_edit(|st: &mut AppState| &mut st.context.scratchpad_draft)
        .on_submit(|st: &mut AppState, _| st.create_scratchpad(false))
        .build(k)
        .min_w(0.0);
    let new_row = if mobile {
        col().w_full().gap(6.0).child(new_title).child(
            Button::new("New scratchpad")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| st.create_scratchpad(false))
                .build(k),
        )
    } else {
        row().w_full().gap(6.0).center_y().child(new_title).child(
            Button::new("New scratchpad")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| st.create_scratchpad(false))
                .build(k),
        )
    };

    let visible = s.context.visible_scratchpads();
    let rows: Vec<El> = if visible.is_empty() {
        vec![components::empty_state(
            "scratchpads-empty",
            "No scratchpads here",
            Some("Create one above, or switch tabs.".into()),
            false,
        )]
    } else {
        visible
            .into_iter()
            .map(|pad| scratchpad_row(pad, k, mobile))
            .collect()
    };

    col()
        .key("scratchpads-page")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .padding(14.0)
        .gap(10.0)
        .child(new_row)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(tabs)
                .children(mobile.then(|| spacer()))
                .child(search),
        )
        .child(
            col()
                .key("scratchpads-scroll")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .gap(2.0)
                .scroll(ScrollSpec::default())
                .children(rows),
        )
        .children(s.context.error.clone().map(|error| {
            text(error)
                .font(TextStyle::new(12.0, 440.0).lh(17.0))
                .color(c.danger)
                .wrap()
        }))
}

fn scratchpad_row(pad: &patterm_protocol::context::Scratchpad, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let id = pad.id.clone();
    let archive_id = pad.id.clone();
    let archived = pad.status == ScratchpadStatus::Archived;
    row()
        .key(format!("pad-{}", pad.id))
        .role("button")
        .label(format!("Open {}", pad.title))
        .w_full()
        .min_w(0.0)
        .min_h(if mobile { 48.0 } else { 42.0 })
        .px(8.0)
        .py(6.0)
        .gap(9.0)
        .radius(9.0)
        .continuous_corners()
        .items_center()
        .fill(rune::Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState| st.select_scratchpad(&id))
        .child(icon(&ctx_icons::NOTE, 15.0).color(c.text_muted))
        .child(
            text(pad.title.clone())
                .font(TextStyle::new(13.5, 480.0).lh(19.0))
                .color(if archived { c.text_muted } else { c.primary })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(
            text(crate::state::context::short_time(&pad.updated_at))
                .font(TextStyle::new(11.0, 400.0).lh(15.0))
                .color(c.text_faint)
                .single_line(),
        )
        .child(
            row()
                .role("button")
                .label(if archived { "Restore" } else { "Archive" })
                .w(26.0)
                .h(26.0)
                .radius(7.0)
                .center()
                .hover_fill(c.row_hover)
                .press_scale(0.94)
                .on_press(move |st: &mut AppState| {
                    st.set_scratchpad_archived(&archive_id, !archived)
                })
                .child(
                    icon(
                        if archived {
                            &icons::RESET
                        } else {
                            &icons::CLOSE
                        },
                        13.0,
                    )
                    .color(c.text_muted),
                ),
        )
        .children(archived.then(|| {
            Badge::new("archived")
                .variant(BadgeVariant::Subtle)
                .build(k)
        }))
}

fn scratchpad_detail(s: &AppState, k: &Kit) -> El {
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
    let title = TextInput::new(&s.context.scratch_edit_title)
        .label("Title")
        .width(None)
        .text_style(TextStyle::new(20.0, 600.0).lh(26.0))
        .on_edit(|st: &mut AppState| &mut st.context.scratch_edit_title)
        .build(k);
    let body_text = s.context.scratch_edit_body.text.clone();

    let body = if s.context.scratch_editing || body_text.trim().is_empty() {
        TextArea::new(&s.context.scratch_edit_body)
            .label("Content")
            .placeholder("Write markdown...")
            .width(None)
            .auto_grow(10, 40)
            .on_edit(|st: &mut AppState| &mut st.context.scratch_edit_body)
            .build(k)
    } else {
        Markdown::new(body_text)
            .selectable(true)
            .scroll_wide(true)
            .wrap_anywhere(true)
            .render(&theme::patterm_markdown_style(k))
    };

    let toggle = if s.context.scratch_editing {
        Button::new("Preview")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|st: &mut AppState| st.context.scratch_editing = false)
            .build(k)
    } else {
        Button::new("Edit")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|st: &mut AppState| st.context.scratch_editing = true)
            .build(k)
    };

    col()
        .key(format!("scratchpad-detail-{}", pad.id))
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .scroll(ScrollSpec::default())
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    Button::new("Scratchpads")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .icon(&icons::CHEVRON_LEFT)
                        .on_press(|st: &mut AppState| st.close_scratchpad())
                        .build(k),
                )
                .child(spacer())
                .child(
                    Badge::new(if archived { "archived" } else { "active" })
                        .variant(if archived {
                            BadgeVariant::Subtle
                        } else {
                            BadgeVariant::Success
                        })
                        .build(k),
                )
                .child(toggle)
                .child(
                    Button::new(if archived { "Restore" } else { "Archive" })
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| {
                            st.set_scratchpad_archived(&id, !archived)
                        })
                        .build(k),
                )
                .child(
                    Button::new("Save")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|st: &mut AppState| st.save_scratchpad())
                        .build(k),
                ),
        )
        .child(title)
        .child(
            text(format!(
                "Edited {} · {} lines",
                crate::state::context::short_time(&pad.updated_at),
                pad.body.as_deref().map(|b| b.lines().count()).unwrap_or(0)
            ))
            .font(TextStyle::new(11.5, 400.0).lh(16.0))
            .color(c.text_faint),
        )
        .child(body)
        .children(s.context.error.clone().map(|error| {
            text(error)
                .font(TextStyle::new(12.0, 440.0).lh(17.0))
                .color(c.danger)
                .wrap()
        }))
}

// ---------------------------------------------------------------------------
// Worktrees
// ---------------------------------------------------------------------------

fn worktrees_page(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let name_width = if mobile { None } else { Some(320.0) };
    let name = TextInput::new(&s.context.worktree_draft)
        .placeholder("Worktree name")
        .label("Worktree name")
        .width(name_width)
        .on_edit(|st: &mut AppState| &mut st.context.worktree_draft)
        .on_submit(|st: &mut AppState, _| st.create_worktree())
        .build(k)
        .min_w(0.0);
    let base = TextInput::new(&s.context.worktree_base)
        .placeholder("HEAD")
        .label("Base ref")
        .width(Some(110.0))
        .on_edit(|st: &mut AppState| &mut st.context.worktree_base)
        .build(k);
    let create = Button::new(if s.conn == ConnState::Live {
        "Create worktree"
    } else {
        "Create (demo)"
    })
    .variant(ButtonVariant::Outline)
    .control_size(ControlSize::Small)
    .on_press(|st: &mut AppState| st.create_worktree())
    .build(k);
    let form = if mobile {
        col()
            .w_full()
            .gap(6.0)
            .child(name)
            .child(row().gap(6.0).child(base).child(create))
    } else {
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(name)
            .child(base)
            .child(create)
    };

    let search = TextInput::new(&s.context.worktree_query)
        .placeholder("Search worktrees")
        .label("Search worktrees")
        .width(None)
        .on_edit(|st: &mut AppState| &mut st.context.worktree_query)
        .build(k)
        .min_w(0.0);

    let visible = s.context.visible_worktrees();
    let rows: Vec<El> = if visible.is_empty() {
        vec![components::empty_state(
            "worktrees-empty",
            "No worktrees yet",
            Some("Create one above; the directory and branch belong to Git.".into()),
            false,
        )]
    } else {
        visible
            .into_iter()
            .map(|wt| worktree_row(s, wt, k, mobile))
            .collect()
    };

    col()
        .key("worktrees-page")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .padding(14.0)
        .gap(10.0)
        .child(form)
        .child(row().w_full().child(search))
        .child(
            col()
                .key("worktrees-scroll")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .gap(2.0)
                .scroll(ScrollSpec::default())
                .children(rows),
        )
        .child(
            text(if s.conn == ConnState::Live {
                "Creating a worktree branches from HEAD into <repo>/.worktrees/<slug>.".to_owned()
            } else {
                "Demo mode: worktrees are added locally and never call the API.".to_owned()
            })
            .font(TextStyle::new(11.5, 400.0).lh(17.0))
            .color(c.text_faint)
            .wrap(),
        )
        .children(s.context.error.clone().map(|error| {
            text(error)
                .font(TextStyle::new(12.0, 440.0).lh(17.0))
                .color(c.danger)
                .wrap()
        }))
}

fn worktree_row(s: &AppState, wt: &Worktree, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let id = wt.id.clone();
    let active = s.selected_worktree_id.as_deref() == Some(wt.id.as_str());
    let branch = wt.branch.clone().unwrap_or_else(|| "(detached)".to_owned());

    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(1.0)
        .child(
            text(branch.clone())
                .font(TextStyle::new(13.2, 480.0).lh(18.0))
                .color(c.primary)
                .truncate(),
        )
        .child(
            text(wt.worktree_path.clone())
                .font(TextStyle::new(11.0, 400.0).lh(15.0))
                .color(c.text_faint)
                .truncate(),
        );
    if mobile {
        info = info.child(
            text(wt.repo_path.clone())
                .font(TextStyle::new(11.0, 400.0).lh(15.0))
                .color(c.text_faint)
                .truncate(),
        );
    }

    let mut list_row = row()
        .key(format!("wt-{}", wt.id))
        .w_full()
        .min_w(0.0)
        .min_h(if mobile { 56.0 } else { 48.0 })
        .px(9.0)
        .py(6.0)
        .gap(9.0)
        .radius(9.0)
        .continuous_corners()
        .items_center()
        .fill(if active { c.row_active } else { rune::Color::TRANSPARENT })
        .hover_fill(if active { c.row_active } else { c.row_hover })
        .child(icon(&icons::BRANCH, 15.0).color(if active { c.primary } else { c.text_muted }))
        .child(info);
    if let Some(host) = &wt.host {
        list_row = list_row.child(
            Badge::new(host.clone())
                .variant(BadgeVariant::Subtle)
                .build(k),
        );
    }
    list_row
        .children((!mobile).then(|| {
            text(wt.repo_path.clone())
                .font(TextStyle::new(11.0, 400.0).lh(15.0))
                .color(c.text_faint)
                .max_w(220.0)
                .truncate()
        }))
        .child(
            Button::new("Open Diff")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .icon(&icons::BRANCH)
                .on_press(move |st: &mut AppState| {
                    st.select_worktree(&id);
                })
                .build(k),
        )
}

// ---------------------------------------------------------------------------
// History
// ---------------------------------------------------------------------------

fn history_page(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let search = TextInput::new(&s.context.history_query)
        .placeholder("Search imported conversations")
        .label("Search history")
        .width(None)
        .on_edit(|st: &mut AppState| &mut st.context.history_query)
        .build(k)
        .min_w(0.0);

    let visible = s.context.visible_history();
    let rows: Vec<El> = if visible.is_empty() {
        vec![components::empty_state(
            "history-empty",
            if s.context.history_loading {
                "Loading history..."
            } else {
                "No matching conversations"
            },
            Some("Imported Claude, Codex, OpenCode and Antigravity history appears here.".into()),
            false,
        )]
    } else {
        visible
            .into_iter()
            .map(|entry| history_row(s, entry, k))
            .collect()
    };

    col()
        .key("history-page")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .padding(14.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .children(mobile.then(|| {
                    components::icon_button(
                        "history-refresh",
                        &icons::REFRESH,
                        "Refresh history",
                        30.0,
                        |st: &mut AppState| st.refresh_context(),
                    )
                }))
                .child(search),
        )
        .child(
            col()
                .key("history-scroll")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .gap(2.0)
                .scroll(ScrollSpec::default())
                .children(rows),
        )
        .child(
            text(if s.conn == ConnState::Live {
                "Resume continues an imported conversation as a live agent.".to_owned()
            } else {
                "Demo mode: Resume shows a notice and never starts an agent.".to_owned()
            })
            .font(TextStyle::new(11.5, 400.0).lh(17.0))
            .color(c.text_faint)
            .wrap(),
        )
        .children(s.context.notice.clone().map(|notice| {
            text(notice)
                .font(TextStyle::new(12.0, 440.0).lh(17.0))
                .color(if s.conn == ConnState::Live {
                    c.success
                } else {
                    c.text_muted
                })
                .wrap()
        }))
        .children(s.context.error.clone().map(|error| {
            text(error)
                .font(TextStyle::new(12.0, 440.0).lh(17.0))
                .color(c.danger)
                .wrap()
        }))
}

fn history_row(_s: &AppState, entry: &HistoryEntry, k: &Kit) -> El {
    let c = theme::c();
    let id = entry.id.clone();
    let provider = if entry.provider.is_empty() {
        "agent"
    } else {
        entry.provider.as_str()
    };
    let status_live = entry.status == "running";
    row()
        .key(format!("history-{}", entry.id))
        .w_full()
        .min_w(0.0)
        .min_h(56.0)
        .px(9.0)
        .py(7.0)
        .gap(10.0)
        .radius(9.0)
        .continuous_corners()
        .items_center()
        .fill(rune::Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .child(icon(theme::icons::harness_icon(provider), 18.0).color(c.text_muted))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(entry.display_title())
                        .font(TextStyle::new(13.5, 480.0).lh(19.0))
                        .color(c.primary)
                        .truncate(),
                )
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(provider.to_ascii_uppercase())
                                .font(TextStyle::new(10.0, 640.0).lh(13.0))
                                .color(c.text_faint)
                                .single_line(),
                        )
                        .child(
                            text(format!("{} messages", entry.message_count))
                                .font(TextStyle::new(11.0, 400.0).lh(15.0))
                                .color(c.text_faint)
                                .single_line(),
                        )
                        .child(icon(&ctx_icons::CLOCK, 11.0).color(c.text_faint))
                        .child(
                            text(entry.when())
                                .font(TextStyle::new(11.0, 400.0).lh(15.0))
                                .color(c.text_faint)
                                .single_line(),
                        )
                        .children(entry.cwd.as_ref().map(|cwd| {
                            text(cwd.clone())
                                .font(TextStyle::new(11.0, 400.0).lh(15.0))
                                .color(c.text_faint)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate()
                        })),
                ),
        )
        .children(status_live.then(|| {
            Badge::new("running")
                .variant(BadgeVariant::Success)
                .build(k)
        }))
        .child(
            Button::new("Resume")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |st: &mut AppState| st.resume_history(&id))
                .build(k),
        )
}
