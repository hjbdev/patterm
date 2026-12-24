//! Collapsible right-hand Session Context drawer and the mobile context sheet.
//!
//! Mirrors `resources/js/Components/session-context/SessionContextPanel.vue`: the agent's recap,
//! then flat Worktrees, Todos, Scratchpads and Links sections with plain counts and rows whose
//! unlink actions appear on hover. The rows here are shared with the header chips' popovers
//! (`ContextList.vue`), which show them `dense`.

use patterm_protocol::context::{
    Reference, Scratchpad, ScratchpadStatus, SessionWorktree, Todo, TodoStatus,
};
use rune::{Color, Cx, El, Icon, ScrollSpec, TextEdit, TextStyle, col, el, icon, row, text};
use rune_kit::{Kit, TextInput};

use crate::components;
use crate::ds::{self, icons, r, sz, ty};
use crate::state::AppState;
use crate::state::context::{LINK_KINDS, LinkEdit};
use crate::views::message_text;

/// `ROW` text: `text-[13px] leading-5`.
fn row_text() -> TextStyle {
    TextStyle::new(13.0, 400.0).lh(20.0)
}

/// Desktop drawer. Renders nothing (a zero-width column) unless open.
pub fn view(s: &AppState, k: &Kit, _cx: &mut Cx<AppState>) -> El {
    let c = ds::c();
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
    let c = ds::c();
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
    let c = ds::c();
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
        .child(icon(&icons::CLOSE, CLOSE_ICON_SIZE).color(c.text_muted).group_color(c.primary))
}

const CLOSE_ICON_SIZE: f32 = 16.0;

/// `DiffStat.vue` at `text-[11px]`: mono, tabular.
fn diff_stat_font() -> TextStyle {
    TextStyle::new(11.0, 400.0).mono().lh(16.0)
}

fn sections(s: &AppState, _k: &Kit, mobile: bool) -> Vec<El> {
    let c = ds::c();
    let mut out = Vec::new();

    // The recap: its whole text, as the header's goal line opens to.
    let agent = s.active_session().filter(|_| !s.context_is_bots());
    if let Some(goal) = agent.and_then(|x| x.goal.clone()) {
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
            &icons::PLUS,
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

    if let Some(error) = &s.context.session_error {
        // The conversation's header announces this one.
        out.push(text(error.clone()).font(ty::caption()).color(c.danger).w_full().wrap());
    } else if let Some(error) = &s.context.error {
        out.push(components::error_line(error.clone()).w_full());
    }
    out
}

/// A flat section: `h-7` heading (`text-xs font-medium`, muted, or `muted/60` when empty) with
/// its plain `11px muted/50` count and any action, then rows pulled out to the panel's edge (`-mx-2`).
fn section(title: &str, action: Option<El>, rows: Vec<El>) -> El {
    let c = ds::c();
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
    let c = ds::c();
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
    let c = ds::c();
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
    let c = ds::c();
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
            &icons::CLOSE,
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
                .child(icon(&icons::GIT_BRANCH, 14.0).color(c.text_muted))
                .child(text(name).font(row_text()).color(c.primary).grow(1.0).min_w(0.0).truncate())
                .children(worktree_changes(s.nav.worktree_stats.get(&wt.id).copied())),
        )
        .child(trailing)
}

/// `TodoStatusMenu.vue`'s 20px status button: the status glyph, cycling on press.
fn todo_status_button(todo: &Todo) -> El {
    let c = ds::c();
    let id = todo.id.clone();
    let (glyph, color): (&'static Icon, Color) = if todo.blocked {
        (&icons::CIRCLE_SLASH, c.warning)
    } else {
        match todo.status {
            TodoStatus::InProgress => (&icons::CIRCLE_DOT, c.primary),
            TodoStatus::Completed => (&icons::CIRCLE_CHECK, c.success),
            TodoStatus::Backlog => (&icons::CIRCLE_DASHED, c.text_muted),
            TodoStatus::Open => (&icons::CIRCLE, c.text_muted),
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
    let c = ds::c();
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
            &icons::CLOSE,
            format!("Unassign {}", todo.title),
            "Unassign",
            mobile,
            move |st: &mut AppState| st.unassign_session_todo(&unassign_id),
        ))
}

/// `ContextScratchpadRow.vue`: note icon, title (muted with "Archived" once archived), Detach.
pub(crate) fn scratchpad_row(pad: &Scratchpad, prefix: &str, dense: bool, mobile: bool) -> El {
    let c = ds::c();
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
                })
                .child(icon(&icons::CONTEXT_NOTE, 14.0).color(c.text_muted))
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
            &icons::CLOSE,
            format!("Detach {}", pad.title),
            "Detach",
            mobile,
            move |st: &mut AppState| st.detach_session_scratchpad(&detach_id),
        ))
}

/// A field the owner cleared is saved empty.
fn filled(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|value| !value.is_empty())
}

/// `linkLabel`: an issue or PR's identifier, else its title, else the URL's host.
pub(crate) fn link_label(reference: &Reference) -> String {
    filled(&reference.identifier)
        .or(filled(&reference.title))
        .map_or_else(|| host_of(&reference.url), str::to_owned)
}

/// `linkDetail`: the title beside an identifier, else the URL's host.
fn link_detail(reference: &Reference) -> String {
    match (filled(&reference.identifier), filled(&reference.title)) {
        (Some(_), Some(title)) => title.to_owned(),
        _ => host_of(&reference.url),
    }
}

/// `ContextLinkRow.vue`: link icon, medium label and muted detail; Detach on hover.
pub(crate) fn link_row(reference: &Reference, prefix: &str, dense: bool, mobile: bool) -> El {
    let c = ds::c();
    let url = reference.url.clone();
    let detach_id = reference.id.clone();
    let edit_id = reference.id.clone();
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
            message_text::link_hold(row(), &reference.url, mobile)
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
                .child(icon(&icons::CONTEXT_LINK, 14.0).color(c.text_muted))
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
            format!("{prefix}-edit-{}", reference.id),
            &icons::PENCIL,
            format!("Edit {label}"),
            "Edit",
            mobile,
            move |st: &mut AppState| st.open_link_edit(&edit_id),
        ))
        .child(row_action(
            format!("{prefix}-detach-{}", reference.id),
            &icons::CLOSE,
            format!("Detach {label}"),
            "Detach",
            mobile,
            move |st: &mut AppState| st.detach_link(&detach_id),
        ))
}

/// An attached link's type, address, identifier and title (`LinkEditPopover.vue`).
pub(crate) fn mount_link_edit(s: &AppState, k: &Kit, mobile: bool, layer: &mut Vec<El>) {
    let Some(edit) = &s.context.link_edit else {
        return;
    };
    let names: Vec<&str> = LINK_KINDS.iter().map(|(_, name)| *name).collect();
    let saving = edit.saving.is_some();
    let field = |label: &'static str,
                 placeholder: &'static str,
                 key: &'static str,
                 value: &TextEdit,
                 edit: fn(&mut LinkEdit) -> &mut TextEdit| {
        col().w_full().gap(6.0).child(components::forms::field_label(label)).child(
            TextInput::new(value)
                .placeholder(placeholder)
                .label(label)
                .width(None)
                .height(sz::BTN_DEFAULT)
                .on_edit_opt(move |st: &mut AppState| st.context.link_edit.as_deref_mut().map(edit))
                .on_submit(|st: &mut AppState, _| st.save_link_edit())
                .build(k)
                .key(key),
        )
    };
    let body = col()
        .w_full()
        .gap(16.0)
        .child(components::forms::segmented(
            &names,
            LINK_KINDS.iter().position(|(kind, _)| *kind == edit.kind),
            "Link type",
            saving,
            |st: &mut AppState, picked, _| {
                if let (Some(edit), Some((kind, _))) =
                    (&mut st.context.link_edit, LINK_KINDS.get(picked))
                {
                    edit.kind = (*kind).to_owned();
                }
            },
        ))
        .child(field("URL", "https://…", "link-edit-url", &edit.url, |e| {
            &mut e.url
        }))
        .child(field(
            "Identifier",
            "Such as PAT-1",
            "link-edit-identifier",
            &edit.identifier,
            |e| &mut e.identifier,
        ))
        .child(field("Title", "Title", "link-edit-title", &edit.title, |e| {
            &mut e.title
        }))
        .children(
            edit.error
                .clone()
                .map(|error| components::error_line(error).key("link-edit-error")),
        );
    let footer = row()
        .gap(8.0)
        .child(components::forms::ghost_button(
            "Cancel",
            |st: &mut AppState| st.close_link_edit(),
            k,
        ))
        .child(components::forms::compact_primary_button(
            if saving { "Saving…" } else { "Save" },
            saving || edit.url.text.trim().is_empty(),
            |st: &mut AppState| st.save_link_edit(),
            k,
        ));
    components::modal_dialog(
        "link-edit",
        "Edit link",
        None,
        if mobile { 356.0 } else { 420.0 },
        body,
        Some(footer),
        |st: &mut AppState| st.close_link_edit(),
        k,
        layer,
    );
}

fn host_of(url: &str) -> String {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    rest.split('/').next().unwrap_or(rest).to_owned()
}
