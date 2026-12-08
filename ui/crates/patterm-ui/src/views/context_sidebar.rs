//! Collapsible right-hand Session Context drawer and the mobile context sheet.
//!
//! Mirrors `resources/js/Components/session-context/SessionContextPanel.vue`:
//! linked worktrees, todos, scratchpads and external links, each read lazily
//! and keyed by the project's `context_revision`.

use patterm_protocol::context::{ScratchpadStatus, TodoStatus};
use rune::{Cx, El, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Kit, TextInput};

use crate::components;
use crate::state::{AppState, ConnState};
use crate::theme::{self, icons as kit_icons};

pub(crate) mod icons {
    use rune::Icon;

    pub static TODO: Icon = Icon {
        name: "context-todo",
        view: 24.0,
        body: r#"<rect x="3" y="4.5" width="18" height="15" rx="3" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M7.5 12.2l3 3 6-6" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
    };

    pub static NOTE: Icon = Icon {
        name: "context-note",
        view: 24.0,
        body: r#"<path d="M6 3.5h8.5L19 8v12.5a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1v-16a1 1 0 0 1 1-1Z" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round"/><path d="M14 3.8V8h4.2M8.5 12.5h7M8.5 16h5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>"#,
    };

    pub static LINK: Icon = Icon {
        name: "context-link",
        view: 24.0,
        body: r#"<path d="M10 14a4 4 0 0 0 5.7 0l2.8-2.8a4 4 0 0 0-5.7-5.7L11.4 7" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><path d="M14 10a4 4 0 0 0-5.7 0l-2.8 2.8a4 4 0 0 0 5.7 5.7l1.4-1.4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
    };

    pub static CLOCK: Icon = Icon {
        name: "context-clock",
        view: 24.0,
        body: r#"<circle cx="12" cy="12" r="8.5" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M12 7.5V12l3 2" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
    };

    pub static COPY: Icon = Icon {
        name: "context-copy",
        view: 24.0,
        body: r#"<rect x="9" y="9" width="11" height="11" rx="2" fill="none" stroke="currentColor" stroke-width="1.7"/><path d="M15 9V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h3" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/>"#,
    };

    pub static OPEN: Icon = Icon {
        name: "context-open",
        view: 24.0,
        body: r#"<path d="M14 4h6v6M20 4l-8.5 8.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
    };
}

/// Desktop drawer. Renders nothing (a zero-width column) unless open.
pub fn view(s: &AppState, k: &Kit, _cx: &mut Cx<AppState>) -> El {
    let c = theme::c();
    if !s.context.sidebar_open {
        return col().key("context-sidebar-closed").w(0.0).h_full();
    }

    let card = col()
        .key("context-sidebar-card")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .radius(12.0)
        .continuous_corners()
        .clip_soft(0.0)
        .fill(c.surface)
        .border(1.0, c.border_shell)
        .child(header(s, k))
        .child(
            col()
                .key("context-sidebar-scroll")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .gap(18.0)
                .px(12.0)
                .pb(16.0)
                .scroll(ScrollSpec::default())
                .children(sections(s, k, false)),
        );

    col()
        .key("context-sidebar")
        .w(304.0)
        .h_full()
        .py(8.0)
        .pr(8.0)
        .child(card)
}

/// Mobile bottom sheet, mounted by the phone layout while open.
pub fn mobile_sheet(s: &AppState, k: &Kit, bottom_pad: f32) -> El {
    components::bottom_sheet(
        "mobile-context",
        "Session context",
        bottom_pad,
        |st: &mut AppState| st.context.mobile_sheet_open = false,
        sections(s, k, true),
    )
}

fn header(s: &AppState, k: &Kit) -> El {
    let c = theme::c();
    let mut title = row()
        .key("context-header")
        .w_full()
        .h(46.0)
        .px(12.0)
        .gap(7.0)
        .center_y()
        .child(
            text("Session context")
                .font(TextStyle::new(13.5, 520.0).lh(18.0))
                .color(c.primary)
                .single_line(),
        );
    if let Some(host) = s.active_project().and_then(|p| p.host.clone()) {
        title = title.child(Badge::new(host).variant(BadgeVariant::Subtle).build(k));
    }
    title
        .child(spacer())
        .child(components::icon_button(
            "context-refresh",
            &kit_icons::REFRESH,
            "Refresh session context",
            26.0,
            |st: &mut AppState| st.refresh_context(),
        ))
        .child(components::icon_button(
            "context-close",
            &kit_icons::CLOSE,
            "Close session context",
            26.0,
            |st: &mut AppState| st.context.sidebar_open = false,
        ))
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
}

fn sections(s: &AppState, k: &Kit, mobile: bool) -> Vec<El> {
    let c = theme::c();
    let mut out = Vec::new();

    if s.context.session_loading && s.context.session_worktrees.is_empty() {
        out.push(
            text("Loading session context...")
                .px(8.0)
                .font(TextStyle::new(12.5, 400.0).lh(18.0))
                .color(c.text_muted),
        );
    }
    if let Some(error) = &s.context.error {
        out.push(
            text(error.clone())
                .px(8.0)
                .font(TextStyle::new(12.5, 440.0).lh(18.0))
                .color(c.danger)
                .wrap(),
        );
    }

    // Worktrees
    let mut worktrees = Vec::new();
    for wt in &s.context.session_worktrees {
        worktrees.push(worktree_row(s, wt, mobile));
    }
    out.push(section(
        "Worktrees",
        s.context.session_worktrees.len(),
        None,
        worktrees,
        "No worktrees linked.",
        k,
    ));

    // Todos
    let open_todos = s
        .context
        .session_todos
        .iter()
        .filter(|t| t.status != TodoStatus::Completed)
        .count();
    let mut todos = Vec::new();
    for todo in &s.context.session_todos {
        todos.push(todo_row(s, todo, mobile));
    }
    out.push(section(
        "Todos",
        open_todos,
        Some(components::icon_button(
            "context-add-todo",
            &kit_icons::PLUS,
            "Open the Todos page",
            24.0,
            |st: &mut AppState| {
                st.context.page = crate::state::context::ProjectPageKind::Todos;
                st.open_tab(crate::state::Tab::ProjectPages);
                st.ensure_context_loaded();
            },
        )),
        todos,
        "No todos linked.",
        k,
    ));

    // Scratchpads
    let mut pads = Vec::new();
    for pad in &s.context.session_scratchpads {
        pads.push(scratchpad_row(s, pad, mobile));
    }
    out.push(section(
        "Scratchpads",
        s.context.session_scratchpads.len(),
        Some(components::icon_button(
            "context-add-pad",
            &kit_icons::PLUS,
            "Open the Scratchpads page",
            24.0,
            |st: &mut AppState| {
                st.context.page = crate::state::context::ProjectPageKind::Scratchpads;
                st.open_tab(crate::state::Tab::ProjectPages);
                st.ensure_context_loaded();
            },
        )),
        pads,
        "No scratchpads linked.",
        k,
    ));

    // Links / external references & previews
    let mut links = Vec::new();
    for reference in &s.context.session_references {
        links.push(link_row(reference));
    }
    let mut link_extra = vec![components::icon_button(
        "context-add-link",
        &kit_icons::PLUS,
        if s.context.link_form_open {
            "Cancel link form"
        } else {
            "Attach a link"
        },
        24.0,
        |st: &mut AppState| {
            st.context.link_form_open = !st.context.link_form_open;
            st.context.link_draft = rune::TextEdit::new("");
        },
    )];
    if s.context.link_form_open {
        if let Some(net_form) = link_form(s, k) {
            link_extra.insert(0, net_form);
        }
    }
    out.push(section(
        "Links",
        s.context.session_references.len(),
        Some(row().gap(4.0).children(link_extra)),
        links,
        "No links attached.",
        k,
    ));

    if s.conn != ConnState::Live {
        out.push(
            text("Demo mode: context changes stay local and never touch the server.")
                .px(8.0)
                .pt(4.0)
                .font(TextStyle::new(11.5, 400.0).lh(17.0))
                .color(c.text_faint)
                .wrap(),
        );
    }
    if let Some(notice) = &s.context.notice {
        out.push(
            text(notice.clone())
                .px(8.0)
                .font(TextStyle::new(12.0, 440.0).lh(17.0))
                .color(c.success)
                .wrap(),
        );
    }
    out
}

fn section(title: &str, count: usize, add: Option<El>, rows: Vec<El>, empty: &str, k: &Kit) -> El {
    let c = theme::c();
    let mut header = row().w_full().h(26.0).gap(6.0).center_y().child(
        text(title.to_owned())
            .font(TextStyle::new(12.5, 540.0).lh(16.0))
            .color(c.text_muted)
            .single_line(),
    );
    if count > 0 {
        header = header.child(
            Badge::new(count.to_string())
                .variant(BadgeVariant::Subtle)
                .build(k),
        );
    }
    header = header.child(spacer());
    if let Some(add) = add {
        header = header.child(add);
    }

    let body = if rows.is_empty() {
        text(empty.to_owned())
            .px(8.0)
            .py(3.0)
            .font(TextStyle::new(12.5, 400.0).lh(18.0))
            .color(c.text_faint)
            .wrap()
    } else {
        col().w_full().min_w(0.0).gap(1.0).children(rows)
    };

    col()
        .key(format!("context-section-{title}"))
        .w_full()
        .min_w(0.0)
        .gap(1.0)
        .child(header)
        .child(body)
}

fn worktree_row(s: &AppState, wt: &patterm_protocol::context::SessionWorktree, mobile: bool) -> El {
    let c = theme::c();
    let id = wt.id.clone();
    let name = wt
        .branch
        .clone()
        .unwrap_or_else(|| wt.worktree_path.clone());
    let active = s.selected_worktree_id.as_deref() == Some(&wt.id);
    row()
        .key(format!("ctx-wt-{}", wt.id))
        .role("button")
        .label(format!("Review changes in {name}"))
        .w_full()
        .min_w(0.0)
        .min_h(if mobile { 40.0 } else { 34.0 })
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .radius(7.0)
        .continuous_corners()
        .items_center()
        .fill(if active { c.row_active } else { c.surface })
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .help(wt.worktree_path.clone())
        .on_press(move |st: &mut AppState| st.open_session_worktree(&id))
        .child(icon(&kit_icons::BRANCH, 14.0).color(if active { c.primary } else { c.text_muted }))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(name)
                        .font(TextStyle::new(12.8, 460.0).lh(17.0))
                        .color(c.primary)
                        .truncate(),
                )
                .child(
                    text(wt.worktree_path.clone())
                        .font(TextStyle::new(11.0, 400.0).lh(15.0))
                        .color(c.text_faint)
                        .truncate(),
                ),
        )
        .children(wt.own.then(|| {
            Badge::new("own")
                .variant(BadgeVariant::Subtle)
                .build(theme::patterm_kit())
        }))
}

fn todo_row(s: &AppState, todo: &patterm_protocol::context::Todo, mobile: bool) -> El {
    let c = theme::c();
    let id = todo.id.clone();
    let toggle_id = todo.id.clone();
    let title = todo.title.clone();
    let completed = todo.status == TodoStatus::Completed;
    let lease_note = todo
        .lease
        .as_ref()
        .map(|_| "Leased by this agent".to_owned());
    let blocker_note = todo
        .blockers
        .iter()
        .find(|b| b.status != TodoStatus::Completed)
        .map(|b| format!("Waiting for {}", b.title));
    let sub = lease_note.or(blocker_note);

    let mut title_col = col().grow(1.0).min_w(0.0).gap(1.0).child(
        text(title)
            .font(TextStyle::new(12.8, 460.0).lh(17.0))
            .color(if completed { c.text_muted } else { c.primary })
            .truncate(),
    );
    if let Some(sub) = sub {
        title_col = title_col.child(
            text(sub)
                .font(TextStyle::new(11.0, 400.0).lh(15.0))
                .color(c.text_faint)
                .truncate(),
        );
    }

    row()
        .key(format!("ctx-todo-{}", todo.id))
        .w_full()
        .min_w(0.0)
        .min_h(if mobile { 42.0 } else { 34.0 })
        .px(4.0)
        .py(3.0)
        .gap(7.0)
        .radius(7.0)
        .continuous_corners()
        .items_center()
        .fill(c.surface)
        .hover_fill(c.row_hover)
        .child(status_toggle(&toggle_id, todo.status))
        .child(
            row()
                .role("button")
                .label(format!("Open {}", todo.title))
                .grow(1.0)
                .min_w(0.0)
                .py(2.0)
                .on_press(move |st: &mut AppState| st.open_session_todo(&id))
                .child(title_col),
        )
        .child(
            icon(
                if todo.status == TodoStatus::Completed {
                    &kit_icons::CHECK
                } else {
                    &kit_icons::CHEVRON_RIGHT
                },
                13.0,
            )
            .color(c.text_faint),
        )
        .children(
            (todo.priority == patterm_protocol::context::TodoPriority::High).then(|| {
                Badge::new("high")
                    .variant(BadgeVariant::Warning)
                    .build(theme::patterm_kit())
            }),
        )
        .children(s.active_project().and_then(|p| p.host.clone()).map(|host| {
            Badge::new(host)
                .variant(BadgeVariant::Subtle)
                .build(theme::patterm_kit())
        }))
}

fn status_toggle(id: &str, status: TodoStatus) -> El {
    let c = theme::c();
    let id = id.to_owned();
    let (fill, border) = match status {
        TodoStatus::Completed => (c.success, c.success),
        TodoStatus::InProgress => (c.warning, c.warning),
        TodoStatus::Open => (rune::Color::TRANSPARENT, c.text_muted.alpha(0.7)),
        TodoStatus::Backlog => (rune::Color::TRANSPARENT, c.text_faint.alpha(0.6)),
    };
    row()
        .key(format!("ctx-todo-status-{id}"))
        .role("button")
        .label("Toggle todo completion")
        .w(22.0)
        .h(22.0)
        .radius(6.0)
        .center()
        .hover_fill(c.row_hover)
        .press_scale(0.92)
        .on_press(move |st: &mut AppState| st.toggle_todo_status(&id))
        .child(
            el().w(13.0)
                .h(13.0)
                .radius(4.0)
                .fill(fill)
                .border(1.4, border),
        )
}

fn scratchpad_row(s: &AppState, pad: &patterm_protocol::context::Scratchpad, mobile: bool) -> El {
    let c = theme::c();
    let id = pad.id.clone();
    let archived = pad.status == ScratchpadStatus::Archived;
    row()
        .key(format!("ctx-pad-{}", pad.id))
        .role("button")
        .label(format!("Open {}", pad.title))
        .w_full()
        .min_w(0.0)
        .min_h(if mobile { 40.0 } else { 34.0 })
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .radius(7.0)
        .continuous_corners()
        .items_center()
        .fill(
            if s.context.selected_scratchpad.as_deref() == Some(pad.id.as_str()) {
                c.row_active
            } else {
                c.surface
            },
        )
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState| st.select_scratchpad(&id))
        .child(icon(&icons::NOTE, 14.0).color(c.text_muted))
        .child(
            text(pad.title.clone())
                .font(TextStyle::new(12.8, 440.0).lh(17.0))
                .color(if archived { c.text_muted } else { c.primary })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(archived.then(|| {
            Badge::new("archived")
                .variant(BadgeVariant::Subtle)
                .build(theme::patterm_kit())
        }))
}

fn link_row(reference: &patterm_protocol::context::Reference) -> El {
    let c = theme::c();
    let url = reference.url.clone();
    let copy_url = reference.url.clone();
    let label = reference
        .identifier
        .clone()
        .or_else(|| reference.title.clone())
        .unwrap_or_else(|| host_of(&reference.url));
    let detail = reference
        .title
        .clone()
        .unwrap_or_else(|| reference.url.clone());
    let (tag, tag_color) = provider_tag(reference);

    row()
        .key(format!("ctx-link-{}", reference.id))
        .w_full()
        .min_w(0.0)
        .min_h(34.0)
        .px(4.0)
        .py(3.0)
        .gap(7.0)
        .radius(7.0)
        .continuous_corners()
        .items_center()
        .fill(c.surface)
        .hover_fill(c.row_hover)
        .child(
            row()
                .w(30.0)
                .h(18.0)
                .radius(5.0)
                .center()
                .fill(tag_color.alpha(0.16))
                .child(
                    text(tag)
                        .font(TextStyle::new(9.5, 640.0).lh(12.0))
                        .color(tag_color)
                        .single_line(),
                ),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(label)
                        .font(TextStyle::new(12.8, 460.0).lh(17.0))
                        .color(c.primary)
                        .truncate(),
                )
                .child(
                    text(detail)
                        .font(TextStyle::new(11.0, 400.0).lh(15.0))
                        .color(c.text_faint)
                        .truncate(),
                ),
        )
        .child(
            row()
                .role("button")
                .label(format!("Copy {url}"))
                .w(24.0)
                .h(24.0)
                .radius(6.0)
                .center()
                .hover_fill(c.row_hover)
                .press_scale(0.94)
                .on_press_tx(move |_: &mut AppState, tx: &mut rune::Tx| {
                    tx.copy(copy_url.clone());
                })
                .child(icon(&icons::COPY, 12.0).color(c.text_faint)),
        )
        .child(
            row()
                .role("button")
                .label(format!("Open {url}"))
                .w(24.0)
                .h(24.0)
                .radius(6.0)
                .center()
                .hover_fill(c.row_hover)
                .press_scale(0.94)
                .on_press_tx(move |_: &mut AppState, tx: &mut rune::Tx| {
                    let _ = tx.open_url_then(&url, |_: &mut AppState, _res, _tx| {});
                })
                .child(icon(&icons::OPEN, 12.0).color(c.text_muted)),
        )
}

fn link_form(s: &AppState, k: &Kit) -> Option<El> {
    Some(
        col().key("context-link-form").w_full().gap(4.0).child(
            TextInput::new(&s.context.link_draft)
                .placeholder("https://...")
                .label("Attach a link")
                .leading_icon(&icons::LINK)
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.context.link_draft)
                .on_submit(|st: &mut AppState, _| st.attach_link())
                .build(k),
        ),
    )
}

fn provider_tag(reference: &patterm_protocol::context::Reference) -> (&'static str, rune::Color) {
    let c = theme::c();
    if reference.resource_type == "preview" {
        return ("LIVE", c.success);
    }
    match reference.provider.as_str() {
        "github" => ("GH", c.primary),
        "linear" => ("LIN", rune::color::hex("#c084fc").unwrap_or(c.accent_blue)),
        _ => ("WEB", c.accent_blue),
    }
}

fn host_of(url: &str) -> String {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    rest.split('/').next().unwrap_or(rest).to_owned()
}
