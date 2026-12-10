//! Desktop sidebar matching Patterm's borderless dark-zinc panel beside the floating card.

use patterm_protocol::notifications::NotificationUrgency;
use rune::{Color, El, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::{ComboboxOption, Kit, Placement};

use crate::components;
use crate::ds::{r, sz, ty};
use crate::motion;
use crate::state::shell::session_waiting;
use crate::state::palette::DayGroup;
use crate::state::{AppState, ConnState, SessionEntry, Tab};
use crate::theme::{self, icons};

pub fn view(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = theme::c();
    let active_proj = s.selected_project_id.as_deref();
    let active_pty = s.selected_pty_id.as_deref();
    let active_wt = s.selected_worktree_id.as_deref();

    let proj_session_count = s
        .sessions
        .iter()
        .filter(|sess| active_proj.is_none_or(|pid| sess.project_id == pid))
        .count();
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
        .children((proj_session_count > 0).then(|| {
            text(format!("{proj_session_count}"))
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

    let sessions_list = agents_list(s);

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
        .child(agents_header(s))
        .children((!s.nav.sidebar.only_waiting).then(|| components::next_waiting_pill(s)).flatten())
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

/// `SidebarList.vue` desktop header: the list's title (Agents ⇄ All agents), the one-click
/// "Needs you" filter (`h-7 px-2 text-[12.5px]`), and the `+` new conversation button.
fn agents_header(s: &AppState) -> El {
    let c = theme::c();
    let all = s.nav.sidebar.all_agents;
    let pressed = s.nav.sidebar.only_waiting;
    let waiting = s.sidebar_waiting_count();

    let title = row()
        .key("sb-view-toggle")
        .role("button")
        .label(if all { "Show this project's agents" } else { "Show all agents" })
        .help(if all { "Showing all agents, by day" } else { "Showing this project's agents" })
        .focusable(true)
        .h(28.0)
        .px(8.0)
        .gap(4.0)
        .radius(r::MD)
        .continuous_corners()
        .center_y()
        .hover_fill(c.chip_bg)
        .press_fill(c.chip_hover)
        .on_press_tx(|st: &mut AppState, tx| {
            tx.instant();
            st.toggle_all_agents();
        })
        .child(
            text(if all { "All agents" } else { "Agents" })
                .font(ty::compact_125())
                .color(c.text_muted)
                .single_line(),
        )
        .child(icon(&icons::CHEVRONS_UP_DOWN, 12.0).color(c.text_muted.alpha(0.60)));

    let mut needs = row()
        .key("sb-needs-you")
        .role("button")
        .label(format!("Needs you, {waiting}"))
        .help("Show only agents needing you")
        .checked(pressed)
        .focusable(true)
        .h(28.0)
        .px(8.0)
        .gap(4.0)
        .radius(r::MD)
        .continuous_corners()
        .center_y()
        .fill(if pressed { c.amber_badge.alpha(0.15) } else { Color::TRANSPARENT })
        .hover_fill(if pressed { c.amber_badge.alpha(0.20) } else { c.chip_bg })
        .press_scale(0.97)
        .on_press_tx(|st: &mut AppState, tx| {
            tx.instant();
            st.toggle_only_waiting();
        })
        .child(
            text("Needs you")
                .font(ty::compact_125())
                .color(if pressed { c.amber_badge } else { c.text_muted })
                .single_line(),
        );
    if waiting > 0 {
        needs = needs.child(
            text(waiting.to_string())
                .font(ty::compact())
                .color(c.amber_badge)
                .single_line(),
        );
    }

    row()
        .key("sb-agents-header")
        .w_full()
        .gap(4.0)
        .center_y()
        .child(title)
        .child(spacer())
        .child(needs)
        .child(components::icon_button(
            "sb-new-agent",
            &icons::PLUS,
            "New conversation",
            32.0,
            |st: &mut AppState| st.open_new_conversation(),
        ))
}

/// The family tree for one agent: its subagents at any depth, in spawn order.
fn children_of<'a>(scope: &[&'a SessionEntry], parent: &str) -> Vec<&'a SessionEntry> {
    scope
        .iter()
        .copied()
        .filter(|sess| sess.parent_id.as_deref() == Some(parent))
        .collect()
}

fn descendant_count(scope: &[&SessionEntry], parent: &str) -> usize {
    children_of(scope, parent)
        .into_iter()
        .map(|child| 1 + descendant_count(scope, &child.id))
        .sum()
}

/// `SidebarFamily.vue` + `styles.css` `.sidebar-tree`: members hang off a 1px `white/8%` line,
/// each with a 9px stub into its status glyph; the last member's line stops at its stub.
fn family(s: &AppState, scope: &[&SessionEntry], sess: &SessionEntry) -> El {
    let c = theme::c();
    let members = descendant_count(scope, &sess.id);
    let folded = s.nav.sidebar.folded_families.contains(&sess.id);
    let mut block = col()
        .key(format!("sb-family-{}", sess.id))
        .w_full()
        .child(session_row(s, sess, members, folded));
    let kids = children_of(scope, &sess.id);
    if !kids.is_empty() && !folded {
        let last = kids.len() - 1;
        block = block.child(
            col()
                .key(format!("sb-tree-{}", sess.id))
                .w_full()
                .pl(16.0)
                .children(kids.into_iter().enumerate().map(|(i, kid)| {
                    let vertical = if i == last {
                        el().pin(Some(0.0), Some(0.0), None, None).w(1.0).h(17.0)
                    } else {
                        el().pin(Some(0.0), Some(0.0), None, Some(0.0)).w(1.0)
                    };
                    col()
                        .key(format!("sb-member-{}", kid.id))
                        .w_full()
                        .pl(4.0)
                        .child(vertical.fill(c.tree_line).a11y_hidden())
                        .child(
                            el().pin(Some(1.0), Some(16.0), None, None)
                                .w(9.0)
                                .h(1.0)
                                .fill(c.tree_line)
                                .a11y_hidden(),
                        )
                        .child(family(s, scope, kid))
                })),
        );
    }
    block
}

/// A port from a command such as `pnpm dev --port 5173` or `serve :8080` (`processPort`).
fn command_port(command: &str) -> Option<&str> {
    let mut words = command.split_whitespace().peekable();
    while let Some(word) = words.next() {
        if matches!(word, "--port" | "-p" | "--listen") {
            if let Some(next) = words.peek().filter(|w| w.chars().all(|ch| ch.is_ascii_digit())) {
                return Some(next);
            }
        }
        if let Some(port) = word.strip_prefix("--port=") {
            return Some(port);
        }
        if let Some(port) = word.rsplit(':').next().filter(|p| {
            word.contains(':') && !p.is_empty() && p.len() <= 5 && p.chars().all(|ch| ch.is_ascii_digit())
        }) {
            return Some(port);
        }
    }
    None
}

/// The owned-server pill on a family row (`TerminalSquare 12px` + `:port` or count).
fn server_badge(s: &AppState, sess: &SessionEntry) -> Option<El> {
    let c = theme::c();
    let owned = s.owned_processes(&sess.process_id);
    let first = owned.first()?;
    let label = if owned.len() == 1 {
        command_port(&first.command)
            .map(|p| format!(":{p}"))
            .unwrap_or_else(|| "1".into())
    } else {
        owned.len().to_string()
    };
    let help = if owned.len() == 1 {
        format!("Open {} terminal", first.name)
    } else {
        format!("{} running processes", owned.len())
    };
    let pty = first.pty_process_id.clone();
    Some(
        row()
            .key(format!("sb-server-{}", sess.id))
            .role("button")
            .label(help.clone())
            .help(help)
            .h(20.0)
            .px(4.0)
            .gap(2.0)
            .radius(r::BASE)
            .center_y()
            .hover_fill(c.chip_hover)
            .on_press_tx(move |st: &mut AppState, tx| {
                tx.instant();
                st.select_pty(&pty);
            })
            .child(icon(&icons::SQUARE_TERMINAL, 12.0).color(c.text_muted))
            .child(
                text(label)
                    .font(ty::meta_11())
                    .color(c.text_muted)
                    .single_line(),
            ),
    )
}

fn session_row(s: &AppState, sess: &SessionEntry, members: usize, folded: bool) -> El {
    let c = theme::c();
    let high = s.shell.highest_urgency() == Some(NotificationUrgency::High);
    let selected =
        s.tab == Tab::Conversation && s.selected_session_id.as_deref() == Some(sess.id.as_str());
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
    let project_name = s
        .nav
        .sidebar
        .all_agents
        .then(|| s.projects.iter().find(|p| p.id == sess.project_id))
        .flatten()
        .map(|p| p.name.clone());

    let family_toggle = (members > 0).then(|| {
        let root = sess.id.clone();
        let label = if members == 1 {
            "1 subagent".to_owned()
        } else {
            format!("{members} subagents")
        };
        row()
            .key(format!("sb-family-toggle-{}", sess.id))
            .role("button")
            .label(format!("{} {label}", if folded { "Show" } else { "Hide" }))
            .help(label)
            .h(20.0)
            .px(4.0)
            .gap(1.0)
            .radius(r::BASE)
            .center_y()
            .hover_fill(c.chip_hover)
            .on_press_tx(move |st: &mut AppState, tx| {
                tx.instant();
                st.toggle_family(&root);
            })
            .child(
                text(members.to_string())
                    .font(ty::meta_11())
                    .color(c.text_muted)
                    .single_line(),
            )
            .child(
                icon(
                    if folded {
                        &icons::CHEVRON_RIGHT
                    } else {
                        &icons::CHEVRON_DOWN
                    },
                    12.0,
                )
                .color(c.text_muted.alpha(0.60)),
            )
    });

    let mut sub_line = row()
        .gap(5.0)
        .min_w(0.0)
        .center_y()
        .child(icon(icons::harness_icon(&sess.harness), 12.0).color(c.text_muted));
    if let Some(name) = project_name {
        sub_line = sub_line.child(
            text(name)
                .font(ty::caption())
                .color(c.text_muted_80)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );
    }
    sub_line = sub_line
        .child(
            text(subtitle)
                .font(ty::caption())
                .color(c.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children(sess.is_snoozed().then(components::snooze_indicator));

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
                                .gap(4.0)
                                .center_y()
                                .child(
                                    text(sess.title.clone())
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
                                // Vue `SidebarFamily.vue:43`: StatusLabelPill dot mode (8px).
                                .children(
                                    sess.status_label
                                        .as_ref()
                                        .map(|label| components::status_label_pill(label, true)),
                                )
                                .children(server_badge(s, sess))
                                .children(family_toggle),
                        )
                        .child(sub_line),
                )
                .child(
                    col()
                        .gap(3.0)
                        .items_end()
                        .children((unread > 0).then(|| components::unread_badge(unread, high)))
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
}

/// A day heading in All agents (`h-8 rounded-tab px-2 text-[13.5px] font-semibold`); folded,
/// it shows who needs you and its count.
fn day_heading(s: &AppState, day: DayGroup, sessions: &[&SessionEntry], first: bool) -> El {
    let c = theme::c();
    let open = !s.nav.sidebar.folded_days.contains(day.id());
    let waiting = sessions.iter().filter(|x| session_waiting(x)).count();
    row()
        .key(format!("sb-day-{}", day.id()))
        .role("button")
        .label(format!("{}, {} agents", day.label(), sessions.len()))
        .focusable(true)
        .w_full()
        .h(32.0)
        .mt(if first { 0.0 } else { 8.0 })
        .px(8.0)
        .gap(6.0)
        .radius(r::TAB)
        .continuous_corners()
        .center_y()
        .hover_fill(c.muted.alpha(0.5))
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            st.toggle_day(day);
        })
        .child(
            icon(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                14.0,
            )
            .color(c.text_muted),
        )
        .child(
            text(day.label())
                .font(ty::day_heading())
                .color(if open { c.primary.alpha(0.90) } else { c.text_muted })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .children((!open && waiting > 0).then(|| {
            text(format!("{waiting} need you"))
                .font(ty::caption())
                .color(c.amber_badge)
                .single_line()
        }))
        .child(
            text(sessions.len().to_string())
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        )
}

/// The Agents list: project families, or All agents by day; "Needs you" narrows it to agents
/// waiting on the user.
fn agents_list(s: &AppState) -> El {
    let c = theme::c();
    let view = &s.nav.sidebar;
    let active_proj = s.selected_project_id.as_deref();
    let scope: Vec<&SessionEntry> = s
        .sessions
        .iter()
        .filter(|sess| view.all_agents || active_proj.is_none_or(|pid| sess.project_id == pid))
        .collect();

    let mut list = col().key("sb-sessions").w_full().gap(2.0);

    if view.only_waiting {
        let waiting: Vec<_> = scope.iter().copied().filter(|x| session_waiting(x)).collect();
        if waiting.is_empty() {
            return list.child(
                text("Nothing needs you right now")
                    .font(ty::body())
                    .color(c.text_muted)
                    .px(10.0)
                    .py(8.0)
                    .wrap(),
            );
        }
        return list.children(waiting.into_iter().map(|sess| session_row(s, sess, 0, true)));
    }

    if scope.is_empty() {
        return list.child(
            text("No agents running")
                .font(ty::body())
                .color(c.text_muted)
                .px(10.0)
                .py(8.0)
                .wrap(),
        );
    }

    let roots: Vec<&SessionEntry> = scope
        .iter()
        .copied()
        .filter(|sess| {
            sess.parent_id
                .as_deref()
                .is_none_or(|pid| !scope.iter().any(|x| x.id == pid))
        })
        .collect();

    if !view.all_agents {
        return list.children(roots.into_iter().map(|sess| family(s, &scope, sess)));
    }

    let mut first = true;
    for day in DayGroup::ALL {
        let in_day: Vec<&SessionEntry> = roots
            .iter()
            .copied()
            .filter(|sess| s.session_day(sess) == day)
            .collect();
        if in_day.is_empty() {
            continue;
        }
        list = list.child(day_heading(s, day, &in_day, first));
        first = false;
        if !view.folded_days.contains(day.id()) {
            list = list.children(in_day.into_iter().map(|sess| family(s, &scope, sess)));
        }
    }
    list
}
