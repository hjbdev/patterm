//! Desktop sidebar matching Patterm's borderless dark-zinc panel beside the floating card.

use patterm_protocol::notifications::NotificationUrgency;
use rune::{El, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};

use crate::components;
use crate::motion;
use crate::state::shell::session_waiting;
use crate::state::{AppState, ConnState, Tab};
use crate::theme::{self, icons};

pub fn view(s: &AppState) -> El {
    let c = theme::c();
    let active_proj = s.selected_project_id.as_deref();
    let active_sess = s.selected_session_id.as_deref();
    let active_pty = s.selected_pty_id.as_deref();
    let active_wt = s.selected_worktree_id.as_deref();

    let proj_sessions: Vec<_> = s
        .sessions
        .iter()
        .filter(|sess| active_proj.is_none_or(|pid| sess.project_id == pid))
        .collect();
    let proj_ptys: Vec<_> = s
        .processes
        .iter()
        .filter(|p| active_proj.is_none_or(|pid| p.project_id == pid))
        .collect();
    let proj_worktrees: Vec<_> = s
        .worktrees
        .iter()
        .filter(|w| active_proj.is_none_or(|pid| w.project_id == pid))
        .collect();

    let active_project = s.active_project();
    let proj_name = active_project
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "Projects".into());
    let proj_host = active_project.and_then(|p| p.host.clone());
    let high = s.shell.highest_urgency() == Some(NotificationUrgency::High);

    let mut switcher_col = col().key("sb-proj-header").w_full().gap(4.0).child(
        row()
            .w_full()
            .gap(3.0)
            .center_y()
            .child(
                row()
                    .key("sb-proj-toggle")
                    .role("button")
                    .label(format!("Switch project ({proj_name})"))
                    .grow(1.0)
                    .min_w(0.0)
                    .h(38.0)
                    .px(6.0)
                    .gap(8.0)
                    .radius(8.0)
                    .continuous_corners()
                    .center_y()
                    .fill(c.frame)
                    .hover_fill(c.row_hover)
                    .press_fill(c.row_active)
                    .on_press(|st: &mut AppState| {
                        st.project_menu_open = !st.project_menu_open;
                    })
                    .child(components::avatar_tile(&proj_name, 24.0))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(1.0)
                            .child(
                                text(proj_name)
                                    .font(TextStyle::new(13.5, 560.0).lh(17.0))
                                    .color(c.primary)
                                    .truncate(),
                            )
                            .children(proj_host.map(|h| {
                                text(format!("on {h}"))
                                    .font(TextStyle::new(11.0, 400.0).lh(13.0))
                                    .color(c.text_faint)
                                    .single_line()
                            })),
                    )
                    .children((!proj_sessions.is_empty()).then(|| {
                        text(format!("{}", proj_sessions.len()))
                            .font(TextStyle::new(12.0, 500.0).lh(14.0))
                            .color(c.text_muted)
                            .single_line()
                    }))
                    .child(icon(&icons::CHEVRON_DOWN, 14.0).color(c.text_muted)),
            )
            .child(components::icon_button(
                "sb-new-project",
                &icons::PLUS,
                "New project",
                28.0,
                |st: &mut AppState| st.open_new_project(),
            )),
    );

    if s.project_menu_open {
        let dropdown = components::popover_card(
            "sb-proj-dropdown",
            s.projects
                .iter()
                .map(|p| {
                    let selected = active_proj == Some(p.id.as_str());
                    let id = p.id.clone();
                    row()
                        .key(format!("sb-proj-{}", p.id))
                        .role("button")
                        .label(p.name.clone())
                        .w_full()
                        .px(8.0)
                        .py(6.0)
                        .gap(7.0)
                        .radius(6.0)
                        .center_y()
                        .fill(if selected { c.row_active } else { c.popover })
                        .hover_fill(c.row_hover)
                        .on_press_tx(move |st: &mut AppState, tx| {
                            tx.instant();
                            st.select_project(&id);
                        })
                        .child(components::avatar_tile(&p.name, 20.0))
                        .child(
                            text(p.name.clone())
                                .font(
                                    TextStyle::new(13.0, if selected { 520.0 } else { 440.0 })
                                        .lh(18.0),
                                )
                                .color(if selected { c.primary } else { c.text_soft })
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .children(p.host.as_ref().map(|h| components::host_badge(h)))
                        .children(selected.then(|| icon(&icons::CHECK, 13.0).color(c.primary)))
                })
                .chain(std::iter::once(
                    row()
                        .key("sb-proj-new")
                        .role("button")
                        .label("New project")
                        .w_full()
                        .px(8.0)
                        .py(7.0)
                        .gap(7.0)
                        .radius(6.0)
                        .center_y()
                        .fill(c.popover)
                        .hover_fill(c.row_hover)
                        .on_press(|st: &mut AppState| {
                            st.project_menu_open = false;
                            st.open_new_project();
                        })
                        .child(icon(&icons::PLUS, 13.0).color(c.text_muted))
                        .child(
                            text("New project…")
                                .font(TextStyle::new(12.5, 440.0).lh(16.0))
                                .color(c.text_soft)
                                .grow(1.0)
                                .single_line(),
                        ),
                )),
        );
        switcher_col = switcher_col.child(dropdown);
    }

    let sessions_list = col()
        .key("sb-sessions")
        .gap(2.0)
        .children(proj_sessions.into_iter().map(|sess| {
            let selected = s.tab == Tab::Conversation && active_sess == Some(sess.id.as_str());
            let id = sess.id.clone();
            let close_id = sess.id.clone();
            let subtitle = components::session_subtitle(sess);
            let unread = s.shell.unread_for(&sess.process_id);
            let waiting = session_waiting(sess);

            row()
                .key(format!("sess-row-{}", sess.id))
                .w_full()
                .gap(2.0)
                .center_y()
                .child(
                    row()
                        .key(format!("sess-{}", sess.id))
                        .role("button")
                        .label(sess.title.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .px(8.0)
                        .py(7.0)
                        .gap(8.0)
                        .radius(8.0)
                        .continuous_corners()
                        .items_start()
                        .fill(if selected { c.row_active } else { c.frame })
                        .hover_fill(if selected { c.row_active } else { c.row_hover })
                        .on_press_tx(move |st: &mut AppState, tx| {
                            tx.instant();
                            st.select_session(&id);
                        })
                        .child(col().pt(3.0).child(theme::status_dot(&sess.activity)))
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    text(sess.title.clone())
                                        .font(
                                            TextStyle::new(
                                                13.6,
                                                if selected { 540.0 } else { 440.0 },
                                            )
                                            .lh(18.0),
                                        )
                                        .color(if selected { c.primary } else { c.text_soft })
                                        .truncate(),
                                )
                                .child(
                                    row()
                                        .gap(5.0)
                                        .min_w(0.0)
                                        .center_y()
                                        .child(
                                            icon(icons::harness_icon(&sess.harness), 11.5)
                                                .color(c.text_faint),
                                        )
                                        .child(
                                            text(subtitle)
                                                .font(TextStyle::new(11.5, 400.0).lh(15.0))
                                                .color(c.text_muted)
                                                .grow(1.0)
                                                .min_w(0.0)
                                                .truncate(),
                                        )
                                        .children(sess.is_snoozed().then(components::snooze_indicator)),
                                )
                                .children(sess.status_label.as_ref().map(|label| {
                                    row()
                                        .pt(1.0)
                                        .child(components::status_label_pill(label, false))
                                })),
                        )
                        .child(
                            col()
                                .gap(3.0)
                                .items_end()
                                .children(waiting.then(|| {
                                    el().w(7.0).h(7.0).radius(3.5).fill(c.warning).help(
                                        sess.asking
                                            .clone()
                                            .or_else(|| {
                                                sess.close_request
                                                    .as_ref()
                                                    .map(|req| req.summary.clone())
                                            })
                                            .unwrap_or_else(|| "Waiting on you".into()),
                                    )
                                }))
                                .children(
                                    (unread > 0).then(|| components::unread_badge(unread, high)),
                                )
                                .children(sess.host.as_ref().map(|h| components::host_badge(h))),
                        ),
                )
                .child(
                    row()
                        .w(24.0)
                        .h(24.0)
                        .radius(7.0)
                        .center()
                        .hover_fill(c.row_hover)
                        .press_fill(c.row_active)
                        .press_scale(0.94)
                        .help("Close agent")
                        .role("button")
                        .label(format!("Close {}", sess.title))
                        .on_press(move |st: &mut AppState| st.ask_close_session(&close_id))
                        .child(icon(&icons::CLOSE, 12.0).color(c.text_faint)),
                )
        }));

    let terminals_list = (!proj_ptys.is_empty()).then(|| {
        col()
            .key("sb-terminals")
            .gap(2.0)
            .child(components::section_label("Terminals"))
            .children(proj_ptys.into_iter().map(|p| {
                let selected =
                    s.tab == Tab::Terminal && active_pty == Some(p.pty_process_id.as_str());
                let pty_id = p.pty_process_id.clone();
                let close_id = p.id.clone();
                row()
                    .key(format!("proc-row-{}", p.id))
                    .w_full()
                    .gap(2.0)
                    .center_y()
                    .child(
                        row()
                            .key(format!("proc-{}", p.id))
                            .role("button")
                            .label(p.name.clone())
                            .grow(1.0)
                            .min_w(0.0)
                            .px(8.0)
                            .py(6.0)
                            .gap(8.0)
                            .radius(8.0)
                            .continuous_corners()
                            .center_y()
                            .fill(if selected { c.row_active } else { c.frame })
                            .hover_fill(c.row_hover)
                            .on_press(move |st: &mut AppState| st.select_pty(&pty_id))
                            .child(icon(&icons::TERMINAL, 13.5).color(c.text_muted))
                            .child(
                                text(p.name.clone())
                                    .font(
                                        TextStyle::new(13.0, if selected { 520.0 } else { 440.0 })
                                            .lh(17.0),
                                    )
                                    .color(if selected { c.primary } else { c.text_soft })
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .truncate(),
                            )
                            .children(p.host.as_ref().map(|h| components::host_badge(h))),
                    )
                    .child(
                        row()
                            .w(24.0)
                            .h(24.0)
                            .radius(7.0)
                            .center()
                            .hover_fill(c.row_hover)
                            .press_fill(c.row_active)
                            .press_scale(0.94)
                            .help("Close terminal")
                            .role("button")
                            .label(format!("Close {}", p.name))
                            .on_press(move |st: &mut AppState| st.ask_close_process(&close_id))
                            .child(icon(&icons::CLOSE, 12.0).color(c.text_faint)),
                    )
            }))
    });

    let worktrees_list = (!proj_worktrees.is_empty()).then(|| {
        col()
            .key("sb-worktrees")
            .gap(2.0)
            .child(components::section_label("Worktrees"))
            .children(proj_worktrees.into_iter().map(|w| {
                let selected = s.tab == Tab::Diff && active_wt == Some(w.id.as_str());
                let wt_id = w.id.clone();
                row()
                    .key(format!("wt-{}", w.id))
                    .role("button")
                    .label(w.branch.clone())
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .gap(8.0)
                    .radius(8.0)
                    .continuous_corners()
                    .center_y()
                    .fill(if selected { c.row_active } else { c.frame })
                    .hover_fill(c.row_hover)
                    .on_press(move |st: &mut AppState| st.select_worktree(&wt_id))
                    .child(icon(&icons::BRANCH, 13.5).color(c.text_muted))
                    .child(
                        text(w.branch.clone())
                            .font(
                                TextStyle::new(13.0, if selected { 520.0 } else { 440.0 }).lh(17.0),
                            )
                            .color(if selected { c.primary } else { c.text_soft })
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
            }))
    });

    let scroll_body = col()
        .key("sb-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .gap(16.0)
        .instant_changes()
        .scroll(ScrollSpec::default())
        .child(
            row()
                .key("sb-agents-header")
                .w_full()
                .px(2.0)
                .center_y()
                .child(components::section_label("Agents"))
                .child(spacer())
                .child(components::icon_button(
                    "sb-new-agent",
                    &icons::PLUS,
                    "New agent",
                    24.0,
                    |st: &mut AppState| st.open_new_agent(),
                )),
        )
        .children(components::next_waiting_pill(s))
        .child(sessions_list)
        .children(terminals_list)
        .children(worktrees_list);

    let (conn_label, conn_dot) = match s.conn {
        ConnState::Live => ("Live", c.success),
        ConnState::Connecting => ("Connecting", c.warning),
        ConnState::AuthRequired => ("Locked", c.warning),
        ConnState::Disconnected => ("Offline", c.danger),
        ConnState::Demo => ("Offline Demo", c.text_faint),
    };

    let footer = row()
        .key("sb-footer")
        .w_full()
        .pt(8.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], c.border_shell)
        .child(el().w(6.5).h(6.5).radius(3.25).fill(conn_dot))
        .child(
            text(conn_label)
                .font(TextStyle::new(12.0, 440.0).lh(15.0))
                .color(c.text_muted)
                .single_line(),
        )
        .child(spacer())
        .children((s.conn != ConnState::Live).then(|| {
            row()
                .role("button")
                .label("Reconnect")
                .px(8.0)
                .py(4.0)
                .radius(6.0)
                .fill(c.chip_bg)
                .hover_fill(c.chip_hover)
                .on_press(|st: &mut AppState| st.reconnect())
                .child(
                    text("Reconnect")
                        .font(TextStyle::new(11.5, 500.0).lh(14.0))
                        .color(c.text_soft)
                        .single_line(),
                )
        }));

    col()
        .key("sidebar-panel")
        .w(258.0)
        .h_full()
        .min_h(0.0)
        .py(8.0)
        .px(8.0)
        .gap(10.0)
        .motion(motion::ACCORDION)
        .fill(c.frame)
        .border_sides([0.0, 0.0, 0.0, 1.0], c.border_shell)
        .child(switcher_col)
        .child(scroll_body)
        .child(footer)
}
