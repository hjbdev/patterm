//! Desktop sidebar matching Patterm's borderless dark-zinc panel beside the floating card.

use patterm_protocol::notifications::NotificationUrgency;
use rune::{Color, El, LoopSpec, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::{ComboboxOption, Kit, Placement};

use crate::components;
use crate::ds::{r, sz, ty};
use crate::state::context::ProjectPageKind;
use crate::state::palette::DayGroup;
use crate::state::settings::SettingsSection;
use crate::state::shell::session_waiting;
use crate::state::{AppState, SessionEntry, SidebarMode, Tab};
use crate::theme::{self, icons};

pub fn view(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = theme::c();
    let panel = col()
        .key("sidebar-panel")
        .w(sz::SIDEBAR_W)
        .h_full()
        .min_h(0.0)
        .pt(4.0)
        .pb(8.0)
        .px(6.0)
        .gap(2.0)
        .instant_changes()
        .fill(c.frame);
    let panel = match s.sidebar_mode() {
        SidebarMode::Projects => panel
            .child(project_header(s, k, layer))
            .child(page_links(s))
            .child(threads_header(s, "Threads"))
            .child(scroll_list(agents_list(s))),
        SidebarMode::Threads => panel
            .child(threads_header(s, "Threads"))
            .child(scroll_list(agents_list(s))),
        SidebarMode::Bots => panel.child(bots_header()).child(scroll_list(bots_list(s))),
    };
    panel.child(footer(s))
}

fn scroll_list(list: El) -> El {
    col()
        .key("sb-scroll")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .pb(8.0)
        .instant_changes()
        .scroll(ScrollSpec::default())
        .child(list)
}

/// `ProjectHomePanel.vue` header: the project switcher (logo, name, chevrons) and `+`.
fn project_header(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = theme::c();
    let active_proj = s.selected_project_id.as_deref();
    let active_project = s.active_project();
    let proj_name = active_project
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "Choose a project".into());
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
        .label(format!("{proj_name}, switch project"))
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .h(40.0)
        .px(8.0)
        .gap(10.0)
        .radius(r::LG)
        .center_y()
        .fill(if proj_open { c.chip_bg } else { Color::TRANSPARENT })
        .hover_fill(c.chip_bg)
        .press_fill(c.row_active)
        .children(active_project.map(|p| components::project_logo(&p.id, &p.name, p.kind, 24.0)))
        .child(
            text(proj_name)
                .font(ty::sidebar_title())
                .color(c.primary)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .children(proj_host.as_deref().map(components::host_badge))
        .child(spacer())
        .child(icon(&icons::CHEVRONS_UP_DOWN, 14.0).color(c.text_muted));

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
        .fill(Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .on_press_tx(|st: &mut AppState, tx| {
            tx.instant();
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
        "Find a project",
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

    row()
        .key("sb-proj-header")
        .w_full()
        .h(44.0)
        .gap(2.0)
        .center_y()
        .child(proj_picker)
        .child(ghost_btn("sb-new-project", &icons::PLUS, "New project", 32.0, |st| {
            st.open_new_project()
        }))
}

/// `ProjectHomePanel.vue` page links: compact `h-7` chips under the switcher.
fn page_links(s: &AppState) -> El {
    let c = theme::c();
    let pid = s.selected_project_id.as_deref();
    let worktrees = s
        .worktrees
        .iter()
        .filter(|w| pid.is_none_or(|id| w.project_id == id))
        .count();
    let link = |page: ProjectPageKind, glyph: &'static rune::Icon, count: usize| -> El {
        let current = s.tab == Tab::ProjectPages && s.context.page == page;
        let label = page.label();
        row()
            .key(format!("sb-page-{}", label.to_lowercase()))
            .role("button")
            .label(label)
            .checked(current)
            .focusable(true)
            .h(28.0)
            .px(8.0)
            .gap(6.0)
            .radius(r::MD)
            .center_y()
            .fill(if current { c.primary.alpha(0.10) } else { c.primary.alpha(0.035) })
            .hover_fill(if current { c.primary.alpha(0.10) } else { c.primary.alpha(0.07) })
            .press_scale(0.97)
            .on_press_tx(move |st: &mut AppState, tx| {
                tx.instant();
                st.context.page = page;
                st.open_tab(Tab::ProjectPages);
            })
            .child(icon(glyph, 14.0).color(if current { c.primary } else { c.text_muted }))
            .child(
                text(label)
                    .font(ty::compact_125())
                    .color(if current { c.primary } else { c.text_muted })
                    .single_line(),
            )
            .children((count > 0).then(|| {
                text(count.to_string())
                    .font(ty::compact())
                    .color(c.text_muted.alpha(0.70))
                    .single_line()
            }))
    };
    row()
        .key("sb-page-links")
        .w_full()
        .px(2.0)
        .pt(4.0)
        .pb(4.0)
        .gap(4.0)
        .flex_wrap()
        .child(link(ProjectPageKind::Worktrees, &icons::FOLDER_GIT_2, worktrees))
        .child(link(ProjectPageKind::History, &icons::HISTORY, 0))
        .child(link(ProjectPageKind::Todos, &icons::LIST_TODO, 0))
        .child(link(ProjectPageKind::Scratchpads, &icons::NOTEBOOK_PEN, 0))
}

/// `SidebarList.vue` desktop header (`h-11`): the list's title, the one-click "Needs you"
/// filter (`h-7 px-2 text-[12.5px]`), and the `+` new conversation button.
fn threads_header(s: &AppState, title: &str) -> El {
    let c = theme::c();
    let pressed = s.nav.sidebar.only_waiting;
    let waiting = s.sidebar_waiting_count();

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
        .h(44.0)
        .pl(8.0)
        .gap(4.0)
        .center_y()
        .child(
            text(title.to_owned())
                .font(ty::sidebar_title())
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(needs)
        .child(ghost_btn("sb-new-agent", &icons::PLUS, "New conversation", 32.0, |st| {
            st.open_new_conversation()
        }))
}

/// `BotsPanel.vue` header: `Bots` and Manage bots.
fn bots_header() -> El {
    let c = theme::c();
    row()
        .key("sb-bots-header")
        .w_full()
        .h(44.0)
        .pl(8.0)
        .gap(4.0)
        .center_y()
        .child(
            text("Bots")
                .font(ty::sidebar_title())
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(ghost_btn("sb-manage-bots", &icons::SETTINGS, "Manage bots", 32.0, |st| {
            st.open_settings(SettingsSection::Bots)
        }))
}

/// `BotList.vue` panel rows: each enabled bot with its avatar, purview and activity.
fn bots_list(s: &AppState) -> El {
    let c = theme::c();
    let bots: Vec<_> = s.bots.bots.iter().filter(|b| b.enabled).collect();
    let mut list = col().key("sb-bots").w_full().gap(2.0);
    if bots.is_empty() {
        return list.child(
            text("No bots are on")
                .font(ty::body())
                .color(c.text_muted)
                .px(10.0)
                .py(8.0)
                .wrap(),
        );
    }
    let active = (s.tab == Tab::Bots)
        .then(|| s.bots.selected_bot_id.as_deref())
        .flatten();
    let high = s.shell.highest_urgency() == Some(NotificationUrgency::High);
    list = list.children(bots.into_iter().map(|bot| {
        let selected = active == Some(bot.id.as_str());
        let waiting = matches!(bot.activity.as_str(), "question" | "permission");
        let unread = bot
            .process_id
            .as_deref()
            .map(|pid| s.shell.unread_for(pid))
            .unwrap_or(0);
        let id = bot.id.clone();
        row()
            .key(format!("sb-bot-{}", bot.id))
            .role("button")
            .label(bot.name.clone())
            .checked(selected)
            .focusable(true)
            .w_full()
            .min_w(0.0)
            .h(44.0)
            .px(8.0)
            .gap(10.0)
            .radius(r::TAB)
            .center_y()
            .fill(row_rest(selected, waiting))
            .hover_fill(row_hover(selected, waiting))
            .on_press_tx(move |st: &mut AppState, tx| {
                tx.instant();
                st.open_tab(Tab::Bots);
                st.select_bot(&id);
            })
            .child(components::avatar_tile(&bot.name, 24.0))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(bot.name.clone())
                            .font(if selected { ty::ui_control() } else { ty::body() })
                            .color(if selected { c.primary } else { c.text_soft })
                            .truncate(),
                    )
                    .child(
                        text(bot.scope_label.clone())
                            .font(ty::caption())
                            .color(c.text_muted)
                            .truncate(),
                    ),
            )
            .children(bot.host.as_deref().map(components::host_badge))
            .child(if unread > 0 {
                components::unread_badge(unread, high)
            } else {
                theme::status_dot(bot.activity.as_str())
            })
    }));
    list
}

/// `SidebarList.vue:166-182` footer: the Terminals drawer toggle and the collapse button.
fn footer(s: &AppState) -> El {
    let c = theme::c();
    let open = s.shell.terminal_drawer_open;
    let count = s.project_processes().len();
    row()
        .key("sb-footer")
        .w_full()
        .pt(8.0)
        .px(2.0)
        .gap(2.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], c.border_shell)
        .child(
            row()
                .key("sb-terminals")
                .role("button")
                .label("Toggle terminals drawer")
                .help("Terminals  Ctrl+`")
                .checked(open)
                .focusable(true)
                .h(32.0)
                .px(8.0)
                .gap(6.0)
                .radius(r::TAB)
                .center_y()
                .fill(if open { c.primary.alpha(0.10) } else { Color::TRANSPARENT })
                .hover_fill(if open { c.primary.alpha(0.10) } else { c.muted.alpha(0.50) })
                .on_press_tx(|st: &mut AppState, tx| {
                    tx.instant();
                    st.toggle_terminal_drawer();
                })
                .child(icon(&icons::SQUARE_TERMINAL, 16.0).color(if open { c.primary } else { c.text_muted }))
                .child(
                    text("Terminals")
                        .font(ty::body())
                        .color(if open { c.primary } else { c.text_muted })
                        .single_line(),
                )
                .children((count > 0).then(|| {
                    text(count.to_string())
                        .font(ty::caption())
                        .color(c.text_muted.alpha(0.75))
                        .single_line()
                })),
        )
        .child(spacer())
        .child(ghost_btn("sb-collapse", &icons::PANEL_LEFT, "Hide sidebar", 32.0, |st| {
            st.toggle_sidebar_collapsed()
        }))
}

/// A ghost icon button (`h-8 w-8 rounded-lg`), transparent at rest.
fn ghost_btn(
    key: &'static str,
    glyph: &'static rune::Icon,
    label: &'static str,
    size: f32,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = theme::c();
    row()
        .key(key)
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .w(size)
        .h(size)
        .radius(r::LG)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.chip_bg)
        .press_fill(c.chip_hover)
        .press_scale(0.95)
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            on_press(st);
        })
        .child(icon(glyph, 16.0).color(c.text_muted))
}

/// A row's resting fill: selected `primary/10`, else the amber `TabWash` on rows waiting on
/// the user, else transparent (never an opaque fill under a translucent hover).
fn row_rest(selected: bool, waiting: bool) -> Color {
    let c = theme::c();
    if selected {
        c.row_active
    } else if waiting {
        c.warning.alpha(0.10)
    } else {
        Color::TRANSPARENT
    }
}

fn row_hover(selected: bool, waiting: bool) -> Color {
    let c = theme::c();
    if selected {
        c.row_active
    } else if waiting {
        c.warning.alpha(0.14)
    } else {
        c.muted.alpha(0.50)
    }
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

fn descendant_working(scope: &[&SessionEntry], parent: &str) -> bool {
    children_of(scope, parent).into_iter().any(|child| {
        matches!(child.activity.as_str(), "working" | "thinking")
            || descendant_working(scope, &child.id)
    })
}

/// `SidebarFamily.vue` + `styles.css` `.sidebar-tree`: members hang off a 1px `white/8%` line,
/// each with a 9px stub into its status glyph; the last member's line stops at its stub.
fn family(s: &AppState, scope: &[&SessionEntry], sess: &SessionEntry) -> El {
    family_node(s, scope, sess, true)
}

fn family_node(s: &AppState, scope: &[&SessionEntry], sess: &SessionEntry, is_root: bool) -> El {
    let c = theme::c();
    let members = descendant_count(scope, &sess.id);
    let working_member = descendant_working(scope, &sess.id);
    let folded = s.nav.sidebar.folded_families.contains(&sess.id);
    let mut block = col()
        .key(format!("sb-family-{}", sess.id))
        .w_full()
        .child(session_row(s, sess, members, folded, is_root, working_member));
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
                        .child(family_node(s, scope, kid, false))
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

/// `SidebarFamily.vue:16-53`: a compact single-line `34px` row; a second line shows only what
/// a waiting agent asks or a snooze reminder, and rows at a prompt carry the amber wash.
///
/// One leading icon column: the status ring, or in Threads ("All agents") on root rows the
/// project's logo (with a working comet circling it while busy). `?`, `✕` and `✓` take the
/// leading column instead, moving the project logo beside the title.
fn session_row(
    s: &AppState,
    sess: &SessionEntry,
    members: usize,
    folded: bool,
    is_root: bool,
    working_member: bool,
) -> El {
    let c = theme::c();
    let high = s.shell.highest_urgency() == Some(NotificationUrgency::High);
    let selected =
        s.tab == Tab::Conversation && s.selected_session_id.as_deref() == Some(sess.id.as_str());
    let id = sess.id.clone();
    let close_id = sess.id.clone();
    let unread = s.shell.unread_for(&sess.process_id);
    let waiting = session_waiting(sess);
    let row_activity = if waiting {
        if sess.activity == "permission" {
            "permission"
        } else {
            "question"
        }
    } else if sess.close_request.is_some() {
        "closing"
    } else {
        sess.activity.as_str()
    };
    let wash = matches!(row_activity, "question" | "permission");
    let working = matches!(row_activity, "working" | "thinking") || working_member;
    // Matches `countInRing` in `lib/rowActivity.ts` + `logoSlot` in `SidebarFamily.vue:157`:
    // in All agents, root rows place the project logo in the status column unless `?`, `✕` or
    // `✓` holds that column.
    let count_in_ring = !matches!(row_activity, "permission" | "question" | "error" | "closing" | "dead");
    let project = (is_root && s.nav.sidebar.all_agents)
        .then(|| s.projects.iter().find(|p| p.id == sess.project_id))
        .flatten();
    let logo_slot = project.is_some() && count_in_ring;
    let second_line = sess.asking.clone().or_else(|| {
        sess.snooze
            .as_ref()
            .and_then(|z| z.reminder.clone())
            .filter(|r| !r.is_empty())
    });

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

    // Vue `SidebarFamily.vue:87-90`: unread badge and hover-revealed CloseRowButton share a
    // single 20×20 trailing slot inside the row so nothing shifts on hover and there is no
    // split-button seam.
    let close_btn = close_row_button(
        format!("sess-close-{}", sess.id),
        format!("Close {}", sess.title),
        "Close agent",
        move |st: &mut AppState| st.ask_close_session(&close_id),
    )
    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));

    let trailing_slot = row()
        .key(format!("sess-trail-{}", sess.id))
        .w(20.0)
        .h(20.0)
        .center()
        .children((unread > 0).then(|| {
            components::unread_badge(unread, high)
                .key(format!("sess-unread-{}", sess.id))
                .group_opacity(1.0, 0.0)
        }))
        .child(close_btn);

    let leading = if let (true, Some(p)) = (logo_slot, project) {
        row()
            .key(format!("sess-lead-logo-{}", sess.id))
            .w(14.0)
            .h(14.0)
            .center()
            .child(components::project_logo(&p.id, &p.name, p.kind, 14.0))
            .children(working.then(|| {
                // `SidebarFamily.vue:29,214-222`: 16px StatusRing scaled 1.375× (22px)
                // orbiting the 14px project logo (`(14 - 22) / 2 = -4px`).
                icon(&icons::STATUS_RING_WORKING, 22.0)
                    .key(format!("sess-lead-comet-{}", sess.id))
                    .color(c.primary)
                    .pin(Some(-4.0), Some(-4.0), None, None)
                    .looping(LoopSpec::rotation(1.1))
            }))
    } else {
        let dot_activity = if count_in_ring && working {
            "working"
        } else {
            row_activity
        };
        theme::status_dot(dot_activity).key(format!("sess-lead-status-{}", sess.id))
    };

    let first_line = row()
        .key(format!("sess-line-{}", sess.id))
        .w_full()
        .min_w(0.0)
        .h(20.0)
        .gap(6.0)
        .center_y()
        // While `?`, `✕` or `✓` holds the leading column, keep the project logo beside the title.
        .children(project.filter(|_| !logo_slot).map(|p| {
            components::project_logo(&p.id, &p.name, p.kind, 15.0)
                .key(format!("sess-proj-{}", sess.id))
        }))
        .child(
            text(sess.title.clone())
                .key(format!("sess-title-{}", sess.id))
                .font(TextStyle::new(14.0, if selected { 500.0 } else { 400.0 }).lh(20.0))
                .color(if selected { c.primary } else { c.text_soft })
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        // Vue `SidebarFamily.vue:43`: StatusLabelPill dot mode (8px).
        .children(sess.status_label.as_ref().map(|label| {
            components::status_label_pill(label, true).key(format!("sess-status-{}", sess.id))
        }))
        .children(
            sess.host
                .as_ref()
                .map(|h| components::host_badge(h).key(format!("sess-host-{}", sess.id))),
        )
        .child(spacer().key(format!("sess-spacer-{}", sess.id)))
        .children(
            sess.is_snoozed()
                .then(|| components::snooze_indicator().key(format!("sess-snooze-{}", sess.id))),
        )
        .children(server_badge(s, sess).map(|el| el.key(format!("sess-srv-{}", sess.id))))
        .children(family_toggle.map(|el| el.key(format!("sess-fam-{}", sess.id))))
        .child(trailing_slot);

    let body = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(first_line)
        .children(second_line.map(|line| {
            text(line)
                .font(ty::tool_row())
                .color(if waiting { c.primary.alpha(0.75) } else { c.text_muted })
                .w_full()
                .min_w(0.0)
                .truncate()
        }));

    let two_lines = body_has_second_line(sess);
    row()
        .key(format!("sess-{}", sess.id))
        .hover_group()
        .role("button")
        .label(sess.title.clone())
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .min_h(sz::SIDEBAR_ROW_H)
        .px(8.0)
        .py(if two_lines { 8.0 } else { 7.0 })
        .gap(10.0)
        .radius(r::TAB)
        .items_start()
        .fill(row_rest(selected, wash))
        .hover_fill(row_hover(selected, wash))
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            st.select_session(&id);
        })
        .child(
            row()
                .key(format!("sess-lead-{}", sess.id))
                .w(16.0)
                .h(20.0)
                .center()
                .child(leading),
        )
        .child(body)
}

fn body_has_second_line(sess: &SessionEntry) -> bool {
    sess.asking.is_some()
        || sess
            .snooze
            .as_ref()
            .and_then(|z| z.reminder.as_deref())
            .is_some_and(|r| !r.is_empty())
}

/// Vue `CloseRowButton.vue`: 20×20 rounded inline close button hidden at rest and faded in
/// when the parent `.hover_group()` row is hovered or focused.
fn close_row_button(
    key: String,
    label: String,
    help: &'static str,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = theme::c();
    row()
        .key(key)
        .role("button")
        .label(label)
        .help(help)
        .focusable(true)
        .w(20.0)
        .h(20.0)
        .radius(r::BASE)
        .center()
        .group_opacity(0.0, 1.0)
        .fill(Color::TRANSPARENT)
        .hover_fill(c.chip_hover)
        .press_fill(c.chip_active)
        .press_scale(0.92)
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            on_press(st);
        })
        .child(icon(&icons::CLOSE, 14.0).color(c.text_muted))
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
        return list.children(
            waiting
                .into_iter()
                .map(|sess| session_row(s, sess, 0, true, true, false)),
        );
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
