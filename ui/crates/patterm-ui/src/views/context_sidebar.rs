//! Collapsible right-hand Session Context drawer and the mobile context sheet.
//!
//! Mirrors `resources/js/Components/session-context/SessionContextPanel.vue`: the agent's recap,
//! then flat Worktrees, Todos, Scratchpads and Links sections with plain counts and rows whose
//! unlink actions appear on hover. The rows here are shared with the header chips' popovers
//! (`ContextList.vue`), which show them `dense`.

use patterm_protocol::context::{
    Reference, Scratchpad, ScratchpadStatus, SessionWorktree, Todo, TodoStatus,
};
use rune::{Color, Cx, El, Icon, ScrollSpec, TextStyle, col, el, icon, row, text};
use rune_kit::Kit;

use crate::components;
use crate::ds::{r, ty};
use crate::state::context::ProjectPageKind;
use crate::state::{AppState, Tab};
use crate::theme::{self, icons as kit_icons};

pub(crate) mod icons {
    use rune::Icon;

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
}

/// `ROW` text: `text-[13px] leading-5`.
fn row_text() -> TextStyle {
    TextStyle::new(13.0, 400.0).lh(20.0)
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
        .clip_soft(0.0)
        .fill(c.surface)
        .border(1.0, c.border_shell)
        .child(header())
        .child(
            col()
                .key("context-sidebar-scroll")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .gap(16.0)
                .px(16.0)
                .pb(24.0)
                .scroll(ScrollSpec::default())
                .children(sections(s, k, false)),
        );

    col().key("context-sidebar").w(304.0).h_full().py(8.0).pr(8.0).child(card)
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

/// `SessionContextPanel.vue` header (`h-11 pl-4 pr-2.5`): the title and Close, no rule below.
fn header() -> El {
    let c = theme::c();
    row()
        .key("context-header")
        .w_full()
        .h(44.0)
        .pl(16.0)
        .pr(10.0)
        .gap(8.0)
        .center_y()
        .child(
            text("Session context")
                .font(TextStyle::new(13.0, 500.0).lh(18.0))
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(close_button())
}

/// Close: a ghost `h-7 w-7` button holding a 16px `X` (`SessionContextPanel.vue:7`).
fn close_button() -> El {
    let c = theme::c();
    row()
        .key("context-close")
        .hover_group()
        .role("button")
        .focusable(true)
        .label("Close session context")
        .help("Close session context")
        .w(28.0)
        .h(28.0)
        .radius(r::MD)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted)
        .press_fill(c.chip_active)
        .press_scale(0.95)
        .on_press(|st: &mut AppState| st.context.sidebar_open = false)
        .child(
            icon(&kit_icons::CLOSE, CLOSE_ICON_SIZE)
                .color(c.text_muted)
                .group_color(c.primary),
        )
}

const CLOSE_ICON_SIZE: f32 = 16.0;

/// `DiffStat.vue` at `text-[11px]`: mono, tabular.
fn diff_stat_font() -> TextStyle {
    TextStyle::new(11.0, 400.0).mono().lh(16.0)
}

fn sections(s: &AppState, _k: &Kit, mobile: bool) -> Vec<El> {
    let c = theme::c();
    let mut out = Vec::new();

    // The recap: its whole text, as the header's goal line opens to.
    if let Some(goal) = s.active_session().and_then(|x| x.goal.clone()) {
        out.push(
            col().key("context-summary").w_full().pt(2.0).pb(8.0).child(
                text(goal)
                    .font(TextStyle::new(13.0, 400.0).lh(20.8))
                    .color(c.primary.alpha(0.90))
                    .w_full()
                    .wrap(),
            ),
        );
    }

    let worktrees: Vec<El> = s
        .context
        .session_worktrees
        .iter()
        .map(|wt| worktree_row(s, wt, "ctx-wt", false, mobile))
        .collect();
    out.push(section("Worktrees", None, worktrees));

    let todos: Vec<El> = s
        .context
        .session_todos
        .iter()
        .map(|todo| todo_row(todo, "ctx-todo", false, mobile))
        .collect();
    out.push(section("Todos", None, todos));

    let pads: Vec<El> = s
        .context
        .session_scratchpads
        .iter()
        .map(|pad| scratchpad_row(pad, "ctx-pad", false, mobile))
        .collect();
    out.push(section("Scratchpads", None, pads));

    let links: Vec<El> = s
        .context
        .session_references
        .iter()
        .map(|reference| link_row(reference, "ctx-link", false, mobile))
        .collect();
    out.push(section("Links", None, links));

    if s.secrets_owner().is_some() {
        let rows: Vec<El> = s
            .secrets
            .secrets()
            .iter()
            .map(|secret| super::secrets::secret_row(secret, "ctx-secret", false, mobile))
            .collect();
        let add = row_action(
            "ctx-secret-add".to_owned(),
            &kit_icons::PLUS,
            "Add a secret".to_owned(),
            "Add a secret",
            true,
            |st: &mut AppState| st.open_secret_form(None),
        );
        let secrets = section("Secrets", Some(add), rows);
        // First while the agent waits for one, so it isn't below the fold on a phone.
        if s.secrets.requested() > 0 {
            out.insert(0, secrets);
        } else {
            out.push(secrets);
        }
    }

    if let Some(error) = s.context.session_error.as_ref().or(s.context.error.as_ref()) {
        out.push(text(error.clone()).font(ty::caption()).color(c.danger).w_full().wrap());
    }
    out
}

/// A flat section: `h-7` heading (`text-xs font-medium`, muted, or `muted/60` when empty) with
/// its plain `11px muted/50` count and any action, then rows pulled out to the panel's edge (`-mx-2`).
fn section(title: &str, action: Option<El>, rows: Vec<El>) -> El {
    let c = theme::c();
    let count = rows.len();
    let header = row()
        .w_full()
        .h(28.0)
        .gap(8.0)
        .center_y()
        .child(
            text(title.to_owned())
                .font(TextStyle::new(12.0, 500.0).lh(16.0))
                .color(if count > 0 {
                    c.text_muted
                } else {
                    c.text_muted.alpha(0.60)
                })
                .single_line(),
        )
        .children((count > 0).then(|| {
            text(count.to_string())
                .font(TextStyle::new(11.0, 400.0).lh(16.0))
                .color(c.text_muted.alpha(0.50))
                .single_line()
        }))
        .children(action);

    col()
        .key(format!("context-section-{title}"))
        .w_full()
        .min_w(0.0)
        .child(header)
        .child(col().w_full().min_w(0.0).mx(-8.0).children(rows))
}

/// `ROW_ACTION`: a `h-6 w-6` ghost button, hidden until its `group/row` row is hovered.
pub(crate) fn row_action(
    key: String,
    glyph: &'static Icon,
    label: String,
    help: &'static str,
    always: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = theme::c();
    let btn = row()
        .key(key)
        .role("button")
        .label(label)
        .help(help)
        .focusable(true)
        .w(24.0)
        .h(24.0)
        .radius(r::BASE)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.60))
        .press_fill(c.chip_active)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            on_press(st);
        })
        .child(icon(glyph, 14.0).color(c.text_muted.alpha(0.80)));
    if always {
        btn
    } else {
        btn.group_opacity(0.0, 1.0)
    }
}

/// `DiffStat.vue`: `+adds −dels` in mono `text-[11px]`, or `WorktreeChanges` "No changes".
pub(crate) fn worktree_changes(stats: Option<(u64, u64)>) -> Option<El> {
    let c = theme::c();
    let (adds, dels) = stats?;
    if adds == 0 && dels == 0 {
        return Some(
            text("No changes")
                .font(TextStyle::new(11.0, 400.0).lh(16.0))
                .color(c.text_muted.alpha(0.80))
                .single_line(),
        );
    }
    Some(
        row()
            .gap(6.0)
            .center_y()
            .child(text(format!("+{adds}")).font(diff_stat_font()).color(c.success).single_line())
            .child(
                text(format!("−{dels}"))
                    .font(diff_stat_font())
                    .color(c.diff_remove)
                    .single_line(),
            ),
    )
}

/// A worktree's short name: its branch's last part, else its directory's.
pub(crate) fn worktree_name(wt: &SessionWorktree) -> String {
    match wt.branch.as_deref() {
        Some(branch) => branch.rsplit('/').next().unwrap_or(branch).to_owned(),
        None => wt.worktree_path.rsplit('/').next().unwrap_or(&wt.worktree_path).to_owned(),
    }
}

/// `ContextWorktreeRow.vue`: active `bg-muted/60`, else `hover:bg-muted/40`; branch icon,
/// name and changes, then Unlink on hover (the agent's own worktree keeps a gap instead).
pub(crate) fn worktree_row(
    s: &AppState,
    wt: &SessionWorktree,
    prefix: &str,
    dense: bool,
    mobile: bool,
) -> El {
    let c = theme::c();
    let id = wt.id.clone();
    let unlink_id = wt.id.clone();
    let name = worktree_name(wt);
    let active = s.selected_worktree_id.as_deref() == Some(wt.id.as_str());
    let help = if wt.own {
        format!("{} (this agent runs here)", wt.worktree_path)
    } else {
        wt.worktree_path.clone()
    };
    let trailing = if wt.own {
        el().w(24.0).h(24.0).mr(4.0).a11y_hidden()
    } else {
        row_action(
            format!("{prefix}-unlink-{}", wt.id),
            &kit_icons::CLOSE,
            format!("Unlink {name}"),
            "Unlink",
            mobile,
            move |st: &mut AppState| st.unlink_session_worktree(&unlink_id),
        )
        .mr(4.0)
    };
    row()
        .key(format!("{prefix}-{}", wt.id))
        .hover_group()
        .w_full()
        .min_w(0.0)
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
        .child(
            row()
                .key(format!("{prefix}-open-{}", wt.id))
                .role("button")
                .label(format!("Review changes in {name}"))
                .help(help)
                .focusable(true)
                .grow(1.0)
                .min_w(0.0)
                .min_h(if mobile { 44.0 } else { 0.0 })
                .px(8.0)
                .py(if dense { 4.0 } else { 6.0 })
                .gap(10.0)
                .center_y()
                .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.close_context_popover();
                    st.open_session_worktree(&id);
                })
                .child(icon(&kit_icons::GIT_BRANCH, 14.0).color(c.text_muted))
                .child(text(name).font(row_text()).color(c.primary).grow(1.0).min_w(0.0).truncate())
                .children(worktree_changes(s.nav.worktree_stats.get(&wt.id).copied())),
        )
        .child(trailing)
}

/// `TodoStatusMenu.vue`'s 20px status button: the status glyph, cycling on press.
fn todo_status_button(todo: &Todo) -> El {
    let c = theme::c();
    let id = todo.id.clone();
    let (glyph, color): (&'static Icon, Color) = if todo.blocked {
        (&kit_icons::CIRCLE_SLASH, c.warning)
    } else {
        match todo.status {
            TodoStatus::InProgress => (&kit_icons::CIRCLE_DOT, c.primary),
            TodoStatus::Completed => (&kit_icons::CIRCLE_CHECK, c.success),
            TodoStatus::Backlog => (&kit_icons::CIRCLE_DASHED, c.text_muted),
            TodoStatus::Open => (&kit_icons::CIRCLE, c.text_muted),
        }
    };
    row()
        .key(format!("ctx-todo-status-{}", todo.id))
        .role("button")
        .label(format!("Status of {}", todo.title))
        .help("Change status")
        .focusable(true)
        .w(20.0)
        .h(20.0)
        .radius(r::BASE)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.60))
        .press_scale(0.92)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.toggle_todo_status(&id);
        })
        .child(icon(glyph, 16.0).color(color))
}

/// `HH:MM` (UTC) from Unix milliseconds, for a lease's expiry.
fn clock_from_ms(ms: i64) -> String {
    let minutes = ms.div_euclid(60_000);
    let (h, m) = (minutes.div_euclid(60).rem_euclid(24), minutes.rem_euclid(60));
    format!("{h:02}:{m:02}")
}

/// `ContextTodoRow.vue`: status button, the wrapping title, "Waiting for …" per open blocker
/// and "Owned until …" while leased, then Unassign on hover.
pub(crate) fn todo_row(todo: &Todo, prefix: &str, dense: bool, mobile: bool) -> El {
    let c = theme::c();
    let id = todo.id.clone();
    let unassign_id = todo.id.clone();
    let completed = todo.status == TodoStatus::Completed;
    let meta = TextStyle::new(11.0, 400.0).lh(16.0);
    let body = col()
        .grow(1.0)
        .min_w(0.0)
        .child(
            row()
                .key(format!("{prefix}-open-{}", todo.id))
                .role("link")
                .label(format!("Open {}", todo.title))
                .focusable(true)
                .w_full()
                .min_w(0.0)
                .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.close_context_popover();
                    st.open_session_todo(&id);
                    st.context.page = ProjectPageKind::Todos;
                    st.open_tab(Tab::ProjectPages);
                })
                .child({
                    // `ContextTodoRow.vue:5`: completed titles are muted and struck through
                    // with a `muted-foreground/40` line.
                    let title = text(todo.title.clone())
                        .font(row_text())
                        .color(if completed { c.text_muted } else { c.primary })
                        .w_full()
                        .wrap();
                    if completed {
                        title.strike(0, todo.title.len(), Some(c.text_muted.alpha(0.40)))
                    } else {
                        title
                    }
                }),
        )
        .children(
            todo.blockers.iter().filter(|b| b.status != TodoStatus::Completed).map(|b| {
                text(format!("Waiting for {}", b.title))
                    .font(meta)
                    .color(c.text_muted)
                    .w_full()
                    .truncate()
            }),
        )
        .children(todo.lease.as_ref().map(|lease| {
            text(format!("Owned until {}", clock_from_ms(lease.expires_at)))
                .font(meta)
                .color(c.text_muted)
                .single_line()
        }));

    row()
        .key(format!("{prefix}-{}", todo.id))
        .hover_group()
        .w_full()
        .min_w(0.0)
        .min_h(if mobile { 44.0 } else { 0.0 })
        .pl(5.0)
        .pr(4.0)
        .py(if dense { 4.0 } else { 6.0 })
        .gap(7.0)
        .radius(r::MD)
        .items_start()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.40))
        .child(todo_status_button(todo))
        .child(body)
        .child(row_action(
            format!("{prefix}-unassign-{}", todo.id),
            &kit_icons::CLOSE,
            format!("Unassign {}", todo.title),
            "Unassign",
            mobile,
            move |st: &mut AppState| st.unassign_session_todo(&unassign_id),
        ))
}

/// `ContextScratchpadRow.vue`: note icon, title (muted with "Archived" once archived), Detach.
pub(crate) fn scratchpad_row(pad: &Scratchpad, prefix: &str, dense: bool, mobile: bool) -> El {
    let c = theme::c();
    let id = pad.id.clone();
    let detach_id = pad.id.clone();
    let archived = pad.status == ScratchpadStatus::Archived;
    row()
        .key(format!("{prefix}-{}", pad.id))
        .hover_group()
        .w_full()
        .min_w(0.0)
        .pr(4.0)
        .radius(r::MD)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.40))
        .child(
            row()
                .key(format!("{prefix}-open-{}", pad.id))
                .role("link")
                .label(format!("Open {}", pad.title))
                .focusable(true)
                .grow(1.0)
                .min_w(0.0)
                .min_h(if mobile { 44.0 } else { 0.0 })
                .px(8.0)
                .py(if dense { 4.0 } else { 6.0 })
                .gap(10.0)
                .center_y()
                .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.close_context_popover();
                    st.select_scratchpad(&id);
                    st.context.page = ProjectPageKind::Scratchpads;
                    st.open_tab(Tab::ProjectPages);
                })
                .child(icon(&icons::NOTE, 14.0).color(c.text_muted))
                .child(
                    text(pad.title.clone())
                        .font(row_text())
                        .color(if archived { c.text_muted } else { c.primary })
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .children(archived.then(|| {
                    text("Archived")
                        .font(TextStyle::new(11.0, 400.0).lh(16.0))
                        .color(c.text_muted.alpha(0.80))
                        .single_line()
                })),
        )
        .child(row_action(
            format!("{prefix}-detach-{}", pad.id),
            &kit_icons::CLOSE,
            format!("Detach {}", pad.title),
            "Detach",
            mobile,
            move |st: &mut AppState| st.detach_session_scratchpad(&detach_id),
        ))
}

/// `linkLabel`: an issue or PR's identifier, else its title, else the URL's host.
pub(crate) fn link_label(reference: &Reference) -> String {
    reference
        .identifier
        .clone()
        .or_else(|| reference.title.clone())
        .unwrap_or_else(|| host_of(&reference.url))
}

/// `linkDetail`: the title beside an identifier, else the URL's host.
fn link_detail(reference: &Reference) -> String {
    match (&reference.identifier, &reference.title) {
        (Some(_), Some(title)) => title.clone(),
        _ => host_of(&reference.url),
    }
}

/// `ContextLinkRow.vue`: link icon, medium label and muted detail; Detach on hover.
pub(crate) fn link_row(reference: &Reference, prefix: &str, dense: bool, mobile: bool) -> El {
    let c = theme::c();
    let url = reference.url.clone();
    let detach_id = reference.id.clone();
    let label = link_label(reference);
    row()
        .key(format!("{prefix}-{}", reference.id))
        .hover_group()
        .w_full()
        .min_w(0.0)
        .pr(4.0)
        .radius(r::MD)
        .center_y()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.40))
        .child(
            crate::components::overlay::link_hold(row(), &reference.url, mobile)
                .key(format!("{prefix}-open-{}", reference.id))
                .role("link")
                .label(format!("Open {label}"))
                .help(reference.url.clone())
                .focusable(true)
                .grow(1.0)
                .min_w(0.0)
                .min_h(if mobile { 44.0 } else { 0.0 })
                .px(8.0)
                .py(if dense { 4.0 } else { 6.0 })
                .gap(10.0)
                .center_y()
                .on_press(move |_: &mut AppState, tx: &mut rune::Tx| {
                    let _ = tx.open_url_then(&url, |_: &mut AppState, _res, _tx| {});
                })
                .child(icon(&icons::LINK, 14.0).color(c.text_muted))
                .child(
                    text(label.clone())
                        .font(TextStyle::new(13.0, 500.0).lh(20.0))
                        .color(c.primary)
                        .shrink()
                        .min_w(0.0)
                        .max_w(176.0)
                        .truncate(),
                )
                .child(
                    text(link_detail(reference))
                        .font(ty::caption())
                        .color(c.text_muted)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .child(row_action(
            format!("{prefix}-detach-{}", reference.id),
            &kit_icons::CLOSE,
            format!("Detach {label}"),
            "Detach",
            mobile,
            move |st: &mut AppState| st.detach_link(&detach_id),
        ))
}

fn host_of(url: &str) -> String {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    rest.split('/').next().unwrap_or(rest).to_owned()
}
