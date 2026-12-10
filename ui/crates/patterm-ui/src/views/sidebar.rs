//! Desktop sidebar matching Patterm's borderless dark-zinc panel beside the floating card.

use patterm_protocol::notifications::NotificationUrgency;
use rune::{El, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::{ComboboxOption, Kit, Placement};

use crate::components;
use crate::ds::{r, sz, ty};
use crate::motion;
use crate::state::shell::session_waiting;
use crate::state::{AppState, ConnState, Tab};
use crate::theme::{self, icons};

pub fn view(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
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

    let proj_options: Vec<ComboboxOption> = s
        .projects
        .iter()
        .map(|p| {
            let mut opt = ComboboxOption::new(p.id.clone(), p.name.clone());
            if let Some(host) = &p.host {
                opt = opt.detail(format!("on {host}"));
            }
            opt
        })
        .collect();
    let proj_open = s.shell.project_combo.is_open();
    let proj_trigger = row()
        .key("sb-proj-toggle")
        .role("button")
        .label(format!("Switch project ({proj_name})"))
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .h(38.0)
        .px(6.0)
        .gap(8.0)
        .radius(r::MD)
        .continuous_corners()
        .center_y()
        .fill(if proj_open { c.row_active } else { c.frame })
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .child(components::avatar_tile(&proj_name, 24.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(proj_name)
                        .font(ty::section_title())
                        .color(c.primary)
                        .truncate(),
                )
                .children(proj_host.map(|h| {
                    text(format!("on {h}"))
                        .font(ty::host_badge())
                        .color(c.text_muted_80)
                        .single_line()
                })),
        )
        .children((!proj_sessions.is_empty()).then(|| {
            text(format!("{}", proj_sessions.len()))
                .font(ty::caption_medium())
                .color(c.text_muted)
                .single_line()
        }))
        .child(icon(&icons::CHEVRON_DOWN, 14.0).color(c.text_muted));

    let new_project_footer = row()
        .key("sb-proj-new")
        .role("button")
        .label("New project")
        .focusable(true)
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(7.0)
        .center_y()
        .fill(c.popover)
        .hover_fill(c.row_hover)
        .on_press(|st: &mut AppState| {
            st.shell.project_combo.close();
            st.open_new_project();
        })
        .child(icon(&icons::PLUS, 14.0).color(c.text_muted))
        .child(
            text("New project…")
                .font(ty::compact())
                .color(c.text_soft)
                .grow(1.0)
                .single_line(),
        );

    let proj_picker = components::searchable_select(
        "sb-proj-picker",
        &s.shell.project_combo,
        &proj_options,
        |st: &mut AppState| &mut st.shell.project_combo,
        active_proj,
        "Project",
        "Search projects…",
        280.0,
        Placement::BottomStart,
        Some(proj_trigger),
        Some(new_project_footer),
        |st: &mut AppState, id, tx| {
            tx.instant();
            st.select_project(id);
        },
        k,
        layer,
    )
    .grow(1.0)
    .min_w(0.0);

    let switcher_col = col().key("sb-proj-header").w_full().gap(4.0).child(
        row()
            .w_full()
            .gap(4.0)
            .center_y()
            .child(proj_picker)
            .child(components::icon_button(
                "sb-new-project",
                &icons::PLUS,
                "New project",
                32.0,
                |st: &mut AppState| st.open_new_project(),
            )),
    );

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
            let row_activity = if waiting {
                "question"
            } else {
                sess.activity.as_str()
            };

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
                        .focusable(true)
                        .grow(1.0)
                        .min_w(0.0)
                        .min_h(sz::SIDEBAR_ROW_H)
                        .px(8.0)
                        .py(6.0)
                        .gap(10.0)
                        .radius(r::TAB)
                        .continuous_corners()
                        .items_start()
                        .fill(if selected { c.row_active } else { c.frame })
                        .hover_fill(if selected { c.row_active } else { c.row_hover })
                        .on_press_tx(move |st: &mut AppState, tx| {
                            tx.instant();
                            st.select_session(&id);
                        })
                        .child(col().pt(2.0).child(theme::status_dot(row_activity)))
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    row()
                                        .w_full()
                                        .min_w(0.0)
                                        .gap(6.0)
                                        .center_y()
                                        .child(
                                            text(sess.title.clone())
                                                .font(if selected {
                                                    ty::ui_control()
                                                } else {
                                                    ty::body()
                                                })
                                                .color(if selected {
                                                    c.primary
                                                } else {
                                                    c.text_soft
                                                })
                                                .grow(1.0)
                                                .min_w(0.0)
                                                .truncate(),
                                        )
                                        // Vue `SidebarFamily.vue:43`: StatusLabelPill dot mode (8px).
                                        .children(
                                            sess.status_label
                                                .as_ref()
                                                .map(|label| components::status_label_pill(label, true)),
                                        ),
                                )
                                .child(
                                    row()
                                        .gap(5.0)
                                        .min_w(0.0)
                                        .center_y()
                                        .child(
                                            icon(icons::harness_icon(&sess.harness), 12.0)
                                                .color(c.text_muted),
                                        )
                                        .child(
                                            text(subtitle)
                                                .font(ty::caption())
                                                .color(c.text_muted)
                                                .grow(1.0)
                                                .min_w(0.0)
                                                .truncate(),
                                        )
                                        .children(sess.is_snoozed().then(components::snooze_indicator)),
                                ),
                        )
                        .child(
                            col()
                                .gap(3.0)
                                .items_end()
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
                        .radius(r::TAB)
                        .center()
                        .focusable(true)
                        .hover_fill(c.row_hover)
                        .press_fill(c.row_active)
                        .press_scale(0.94)
                        .help("Close agent")
                        .role("button")
                        .label(format!("Close {}", sess.title))
                        .on_press(move |st: &mut AppState| st.ask_close_session(&close_id))
                        .child(icon(&icons::CLOSE, 12.0).color(c.text_muted)),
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
                            .focusable(true)
                            .grow(1.0)
                            .min_w(0.0)
                            .h(sz::SIDEBAR_ROW_H)
                            .px(8.0)
                            .gap(10.0)
                            .radius(r::TAB)
                            .continuous_corners()
                            .center_y()
                            .fill(if selected { c.row_active } else { c.frame })
                            .hover_fill(c.row_hover)
                            .on_press(move |st: &mut AppState| st.select_pty(&pty_id))
                            .child(icon(&icons::TERMINAL, 14.0).color(c.text_muted))
                            .child(
                                text(p.name.clone())
                                    .font(if selected {
                                        ty::ui_control()
                                    } else {
                                        ty::body()
                                    })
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
                            .radius(r::TAB)
                            .center()
                            .focusable(true)
                            .hover_fill(c.row_hover)
                            .press_fill(c.row_active)
                            .press_scale(0.94)
                            .help("Close terminal")
                            .role("button")
                            .label(format!("Close {}", p.name))
                            .on_press(move |st: &mut AppState| st.ask_close_process(&close_id))
                            .child(icon(&icons::CLOSE, 12.0).color(c.text_muted)),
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
                    .focusable(true)
                    .w_full()
                    .h(sz::SIDEBAR_ROW_H)
                    .px(8.0)
                    .gap(10.0)
                    .radius(r::TAB)
                    .continuous_corners()
                    .center_y()
                    .fill(if selected { c.row_active } else { c.frame })
                    .hover_fill(c.row_hover)
                    .on_press(move |st: &mut AppState| st.select_worktree(&wt_id))
                    .child(icon(&icons::FOLDER_GIT_2, 14.0).color(c.text_muted))
                    .child(
                        text(w.branch.clone())
                            .font(if selected {
                                ty::ui_control()
                            } else {
                                ty::body()
                            })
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
        .gap(14.0)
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
                    32.0,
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
        ConnState::Demo => ("Offline Demo", c.text_muted),
    };

    let footer = row()
        .key("sb-footer")
        .w_full()
        .pt(8.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], c.border_shell)
        .child(el().w(6.5).h(6.5).radius(r::FULL).fill(conn_dot))
        .child(
            text(conn_label)
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        )
        .child(spacer())
        .children((s.conn != ConnState::Live).then(|| {
            row()
                .role("button")
                .label("Reconnect")
                .focusable(true)
                .px(8.0)
                .py(4.0)
                .radius(r::MD)
                .fill(c.chip_bg)
                .hover_fill(c.chip_hover)
                .on_press(|st: &mut AppState| st.reconnect())
                .child(
                    text("Reconnect")
                        .font(ty::caption_medium())
                        .color(c.text_soft)
                        .single_line(),
                )
        }));

    col()
        .key("sidebar-panel")
        .w(sz::SIDEBAR_W)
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
