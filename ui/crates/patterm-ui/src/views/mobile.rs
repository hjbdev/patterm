//! Mobile F5 shell: bottom navigation with Threads, Bots, Terminals, Diff
//! and Context, a flat Threads list, and the bot slot the bot chat wave
//! plugs into.

use rune::{Cx, El, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::Kit;

use crate::components;
use crate::ds::{r, sz, ty};
use crate::motion;
use crate::state::context::ProjectPageKind;
use crate::state::shell::{MobileSection, session_waiting};
use crate::state::{AppState, ConnState, MobileScreen, Tab};
use crate::theme::{self, icons};

use super::{bots, context_sidebar, workspace_card};

pub fn view(s: &AppState, k: &Kit, cx: &mut Cx<AppState>, layer: &mut Vec<El>) -> El {
    let c = theme::c();
    let safe = cx.safe_area();
    let bottom_pad = safe[2].max(cx.keyboard_inset());

    let content = if s.shell.mobile_section == MobileSection::Bots {
        bots_section(s, k, cx)
    } else if s.mobile_screen == MobileScreen::Detail {
        col()
            .key("mobile-detail-wrap")
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .w_full()
            .padding(6.0)
            .child(workspace_card(s, k, cx, true, layer))
    } else {
        match s.shell.mobile_section {
            MobileSection::Threads => threads_section(s, k),
            MobileSection::Bots => bots_section(s, k, cx),
            MobileSection::Projects => projects_section(s),
            MobileSection::Terminals => terminals_section(s),
            MobileSection::Diff => col()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .padding(6.0)
                .child(workspace_card(s, k, cx, true, layer)),
            MobileSection::Context => context_section(s),
        }
    };

    let tabs_shown = phone_tabs_shown(s);
    let mut root = col()
        .key("root-mobile")
        .w_full()
        .h_full()
        .fill(c.frame)
        .hover_motion_within(motion::HOVER_ENTER, motion::HOVER_EXIT)
        .instant_changes()
        .pt(safe[0])
        .pb(if tabs_shown { 0.0 } else { bottom_pad })
        .child(
            col()
                .key("mobile-content")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .child(content),
        )
        .children(tabs_shown.then(|| bottom_nav(s, bottom_pad)));

    if s.project_menu_open {
        root = root.child(project_sheet(s, bottom_pad));
    }
    if s.shell.bot_picker_open {
        root = root.child(bot_picker_sheet(s, bottom_pad));
    }
    if s.shell.notification_tray_open {
        root = root.child(notification_sheet(s, bottom_pad));
    }
    if s.context.mobile_sheet_open {
        root = root.child(context_sidebar::mobile_sheet(s, k, bottom_pad));
    }
    root
}

/// `WorkbenchLayout.vue` `phoneTabsShown`: the tab bar sits under the pages that belong to a
/// tab (lists, the Library and a bot's chat) and leaves an open conversation, terminal, diff
/// or app page the whole screen.
pub(crate) fn phone_tabs_shown(s: &AppState) -> bool {
    if s.mobile_screen != MobileScreen::Detail || s.shell.mobile_section == MobileSection::Bots {
        return true;
    }
    !matches!(
        s.tab,
        Tab::Conversation
            | Tab::NewConversation
            | Tab::Terminal
            | Tab::Diff
            | Tab::Figure
            | Tab::Settings
            | Tab::Usage
            | Tab::Routines
    )
}

/// Vue `SidebarList.vue:43-58` phone header: 15px semibold title + 44×44 `rounded-lg` ghost icons
/// (Bell + SquarePen, NO white or filled circle).
fn header(s: &AppState, title: &str, subtitle: Option<String>, show_new: bool) -> El {
    header_with(s, title, subtitle, show_new, None)
}

/// The phone list header: an optional back chevron, the title, then Search, Bell and the
/// section's `+` (`SquarePen` for a new conversation, `Plus` for a new project).
fn header_with(
    s: &AppState,
    title: &str,
    subtitle: Option<String>,
    show_new: bool,
    back: Option<El>,
) -> El {
    let c = theme::c();
    let title_row = row()
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .center_y()
        .children(back)
        .child(
            text(title.to_owned())
                .font(ty::sidebar_title())
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(phone_action("mobile-search", &icons::SEARCH, "Search or jump to", |st| {
            st.open_palette()
        }))
        .child(components::bell_button(s))
        .children(show_new.then(|| {
            phone_action("mobile-new-agent", &icons::SQUARE_PEN, "New conversation", |st| {
                st.open_new_conversation()
            })
        }));

    col()
        .key("mobile-section-header")
        .w_full()
        .px(12.0)
        .pt(8.0)
        .pb(4.0)
        .gap(2.0)
        .child(title_row)
        .children(subtitle.map(|sub| {
            text(sub)
                .font(ty::tool_row())
                .color(c.text_muted)
                .single_line()
        }))
}

/// A 44×44 `rounded-lg` ghost header action (`PHONE_ACTION`), transparent at rest.
fn phone_action(
    key: &'static str,
    glyph: &'static rune::Icon,
    label: &'static str,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = theme::c();
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .w(44.0)
        .h(44.0)
        .radius(r::LG)
        .center()
        .fill(rune::Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .press_scale(0.95)
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            on_press(st);
        })
        .child(icon(glyph, 19.0).color(c.text_soft))
}

fn threads_section(s: &AppState, _k: &Kit) -> El {
    let c = theme::c();
    let project_name = |project_id: &str| {
        s.projects
            .iter()
            .find(|p| p.id == project_id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Project".into())
    };
    // Threads lists every project's agents; a project opened from Projects lists its own.
    let all = s.nav.sidebar.all_agents || s.active_project().is_none();
    let pid = s.active_project().map(|p| p.id.clone());
    let scoped: Vec<_> = s
        .sessions
        .iter()
        .filter(|sess| all || pid.as_deref() == Some(sess.project_id.as_str()))
        .collect();
    let count = scoped.len();
    let projects_in_scope = {
        let mut ids: Vec<&str> = scoped.iter().map(|x| x.project_id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        ids.len()
    };
    let subtitle = if count == 0 {
        "No active threads".to_owned()
    } else if all {
        format!(
            "{count} active across {projects_in_scope} project{}",
            if projects_in_scope == 1 { "" } else { "s" }
        )
    } else {
        format!("{count} active")
    };
    let title = if all {
        "Threads".to_owned()
    } else {
        s.active_project().map(|p| p.name.clone()).unwrap_or_else(|| "Threads".into())
    };
    let back = (!all).then(|| {
        phone_action("mobile-back-projects", &icons::CHEVRON_LEFT, "Back to Projects", |st| {
            st.open_mobile_section(MobileSection::Projects)
        })
    });

    let mut list = col()
        .key("mobile-threads-list")
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .padding(8.0)
        .gap(2.0)
        .scroll(ScrollSpec::default());

    if scoped.is_empty() {
        list = list.child(components::empty_state(
            "mobile-threads-empty",
            "No active threads",
            Some("Launch an agent with + above, or switch to Terminals.".into()),
            false,
        ));
    } else {
        list = list.children(scoped.into_iter().map(|sess| {
            let id = sess.id.clone();
            let unread = s.shell.unread_for(&sess.process_id);
            let high = s.shell.highest_urgency()
                == Some(patterm_protocol::notifications::NotificationUrgency::High);
            let waiting = session_waiting(sess);
            let subtitle = {
                let mut sub = if all {
                    let mut name = project_name(&sess.project_id);
                    name.push_str(" · ");
                    name
                } else {
                    String::new()
                };
                sub.push_str(&sess.harness);
                if let Some(model) = &sess.model {
                    sub.push_str(" · ");
                    sub.push_str(model);
                }
                sub
            };
            row()
                .key(format!("m-thread-{}", sess.id))
                .role("button")
                .label(sess.title.clone())
                .focusable(true)
                .w_full()
                .min_h(56.0)
                .px(10.0)
                .py(9.0)
                .gap(10.0)
                .radius(r::TAB)
                        .items_center()
                .fill(rune::Color::TRANSPARENT)
                .hover_fill(c.row_hover)
                .press_fill(c.row_active)
                .on_press_tx(move |st: &mut AppState, tx| {
                    tx.instant();
                    st.select_session(&id);
                })
                .child(col().pt(2.0).child(theme::status_dot(if waiting {
                    "question"
                } else {
                    sess.activity.as_str()
                })))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(sess.title.clone())
                                .font(ty::context_header())
                                .color(c.primary)
                                .truncate(),
                        )
                        .child(
                            row()
                                .gap(6.0)
                                .min_w(0.0)
                                .center_y()
                                .child(
                                    icon(icons::harness_icon(&sess.harness), 13.0)
                                        .color(c.text_muted),
                                )
                                .child(
                                    text(subtitle)
                                        .font(ty::sub_135())
                                        .color(c.text_muted)
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .truncate(),
                                ),
                        ),
                )
                .child(
                    col()
                        .gap(4.0)
                        .items_end()
                        .children(
                            sess.status_label
                                .as_ref()
                                .map(|label| components::status_label_pill(label, true)),
                        )
                        .children((unread > 0).then(|| components::unread_badge(unread, high)))
                        .children(sess.is_snoozed().then(components::snooze_indicator))
                        .children(sess.host.as_ref().map(|h| components::host_badge(h))),
                )
        }));
    }

    // Vue `WorkbenchLayout.vue:45`: phone list sits inside a `#151515` card (`mx-1.5 mt-1.5 rounded-xl border-t white/5`).
    col()
        .key("mobile-threads")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .px(6.0)
        .pt(6.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .radius(r::XL)
                        .clip_soft(0.0)
                .fill(c.surface)
                .border_sides([1.0, 0.0, 0.0, 0.0], c.tool_section)
                .child(header_with(s, &title, Some(subtitle), true, back))
                .child(list),
        )
}

/// `PhoneHome.vue` Projects: every project with its logo, a status summary
/// (`1 needs you · 1 working · 1 idle`), its thread count and a chevron.
fn projects_section(s: &AppState) -> El {
    let c = theme::c();
    let mut list = col()
        .key("mobile-projects-list")
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .padding(8.0)
        .gap(2.0)
        .scroll(ScrollSpec::default());

    if s.projects.is_empty() {
        list = list.child(components::empty_state(
            "mobile-projects-empty",
            "No projects yet",
            Some("Add one with + above.".into()),
            false,
        ));
    } else {
        list = list.children(s.projects.iter().map(|p| {
            let sessions: Vec<_> = s.sessions.iter().filter(|x| x.project_id == p.id).collect();
            let waiting = sessions.iter().filter(|x| session_waiting(x)).count();
            let working = sessions
                .iter()
                .filter(|x| !session_waiting(x) && matches!(x.activity.as_str(), "working" | "thinking"))
                .count();
            let idle = sessions.len() - waiting - working;
            let mut summary = row().gap(0.0).min_w(0.0).center_y();
            let mut parts: Vec<(String, rune::Color)> = Vec::new();
            if waiting > 0 {
                parts.push((format!("{waiting} needs you"), c.amber_badge));
            }
            if working > 0 {
                parts.push((format!("{working} working"), c.text_muted));
            }
            if idle > 0 {
                parts.push((format!("{idle} idle"), c.text_muted));
            }
            if parts.is_empty() {
                parts.push(("No threads".into(), c.text_muted));
            }
            let last = parts.len() - 1;
            for (i, (part, color)) in parts.into_iter().enumerate() {
                let label = if i < last { format!("{part} · ") } else { part };
                summary = summary.child(text(label).font(ty::sub_135()).color(color).single_line());
            }
            let id = p.id.clone();
            row()
                .key(format!("m-proj-{}", p.id))
                .role("button")
                .label(p.name.clone())
                .focusable(true)
                .w_full()
                .min_h(64.0)
                .px(12.0)
                .py(10.0)
                .gap(12.0)
                .radius(r::TAB)
                .center_y()
                .fill(rune::Color::TRANSPARENT)
                .hover_fill(c.row_hover)
                .press_fill(c.row_active)
                .on_press_tx(move |st: &mut AppState, tx| {
                    tx.instant();
                    st.select_project(&id);
                    st.nav.sidebar.all_agents = false;
                    st.shell.mobile_section = MobileSection::Threads;
                    st.mobile_screen = MobileScreen::Home;
                })
                .child(components::avatar_tile(&p.name, 32.0))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            row()
                                .gap(6.0)
                                .min_w(0.0)
                                .center_y()
                                .child(
                                    text(p.name.clone())
                                        .font(ty::context_header())
                                        .color(c.primary)
                                        .shrink()
                                        .min_w(0.0)
                                        .truncate(),
                                )
                                .children(p.host.as_ref().map(|h| components::host_badge(h))),
                        )
                        .child(summary),
                )
                .children((waiting > 0).then(|| el().w(7.0).h(7.0).radius(r::FULL).fill(c.amber_badge)))
                .child(
                    text(sessions.len().to_string())
                        .font(TextStyle::new(14.0, 400.0).lh(18.0))
                        .color(c.text_muted)
                        .single_line(),
                )
                .child(icon(&icons::CHEVRON_RIGHT, 16.0).color(c.text_faint))
        }));
    }

    col()
        .key("mobile-projects")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .px(6.0)
        .pt(6.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .radius(r::XL)
                .clip_soft(0.0)
                .fill(c.surface)
                .border_sides([1.0, 0.0, 0.0, 0.0], c.tool_section)
                .child(
                    col()
                        .key("mobile-section-header")
                        .w_full()
                        .px(12.0)
                        .pt(8.0)
                        .pb(4.0)
                        .child(
                            row()
                                .w_full()
                                .min_w(0.0)
                                .gap(2.0)
                                .center_y()
                                .child(
                                    text("Projects")
                                        .font(ty::sidebar_title())
                                        .color(c.primary)
                                        .grow(1.0)
                                        .min_w(0.0)
                                        .truncate(),
                                )
                                .child(phone_action(
                                    "mobile-search",
                                    &icons::SEARCH,
                                    "Search or jump to",
                                    |st| st.open_palette(),
                                ))
                                .child(components::bell_button(s))
                                .child(phone_action(
                                    "mobile-new-project",
                                    &icons::PLUS,
                                    "New project",
                                    |st| st.open_new_project(),
                                )),
                        ),
                )
                .child(list),
        )
}

fn terminals_section(s: &AppState) -> El {
    let c = theme::c();
    let count = s.processes.len();
    let mut list = col()
        .key("mobile-terminals-list")
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .padding(8.0)
        .gap(2.0)
        .scroll(ScrollSpec::default());

    if s.processes.is_empty() {
        list = list.child(components::empty_state(
            "mobile-terminals-empty",
            "No terminals",
            Some("Processes started in a project appear here.".into()),
            false,
        ));
    } else {
        list = list.children(s.processes.iter().map(|proc| {
            let pty_id = proc.pty_process_id.clone();
            row()
                .key(format!("m-term-{}", proc.id))
                .role("button")
                .label(proc.name.clone())
                .w_full()
                .min_h(52.0)
                .px(10.0)
                .py(8.0)
                .gap(10.0)
                .radius(11.0)
                        .items_center()
                .fill(rune::Color::TRANSPARENT)
                .hover_fill(c.row_hover)
                .press_fill(c.row_active)
                .on_press_tx(move |st: &mut AppState, tx| {
                    tx.instant();
                    st.select_pty(&pty_id);
                })
                .child(icon(&icons::TERMINAL, 16.0).color(c.text_muted))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(
                            text(proc.name.clone())
                                .font(TextStyle::new(14.5, 520.0).lh(18.0))
                                .color(c.primary)
                                .truncate(),
                        )
                        .child(
                            text(if proc.command.is_empty() {
                                "shell".to_owned()
                            } else {
                                proc.command.clone()
                            })
                            .font(TextStyle::new(12.0, 400.0).lh(15.0))
                            .color(c.text_muted)
                            .truncate(),
                        ),
                )
                .children(proc.host.as_ref().map(|h| components::host_badge(h)))
                .child(icon(&icons::CHEVRON_RIGHT, 15.0).color(c.text_faint))
        }));
    }

    col()
        .key("mobile-terminals")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .child(header(
            s,
            "Terminals",
            Some(format!("{count} running")),
            false,
        ))
        .child(list)
}

fn bots_section(s: &AppState, k: &Kit, cx: &mut Cx<AppState>) -> El {
    let c = theme::c();
    col()
        .key("mobile-bots")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .padding(6.0)
        .child(
            col()
                .key("mobile-bots-card")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .radius(12.0)
                        .clip_soft(0.0)
                .instant_changes()
                .fill(c.surface)
                .border(1.0, c.border_shell)
                .child(bots::view(s, k, cx, true)),
        )
}

fn context_section(s: &AppState) -> El {
    let c = theme::c();
    let (conn_label, conn_dot) = match s.conn {
        ConnState::Live => ("Live", c.success),
        ConnState::Connecting => ("Connecting", c.warning),
        ConnState::AuthRequired => ("Locked", c.warning),
        ConnState::Disconnected => ("Offline", c.danger),
        ConnState::Demo => ("Demo", c.text_faint),
    };
    let active_proj = s.selected_project_id.as_deref();

    let projects = s.projects.iter().map(|p| {
        let selected = active_proj == Some(p.id.as_str());
        let id = p.id.clone();
        let count = s
            .sessions
            .iter()
            .filter(|sess| sess.project_id == p.id)
            .count();
        row()
            .key(format!("ctx-proj-{}", p.id))
            .role("button")
            .label(p.name.clone())
            .w_full()
            .min_h(48.0)
            .px(10.0)
            .py(7.0)
            .gap(10.0)
            .radius(10.0)
            .center_y()
            .fill(if selected { c.row_active } else { rune::Color::TRANSPARENT })
            .hover_fill(if selected { c.row_active } else { c.row_hover })
            .on_press_tx(move |st: &mut AppState, tx| {
                tx.instant();
                st.select_project(&id);
                st.open_mobile_home();
            })
            .child(components::avatar_tile(&p.name, 28.0))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(p.name.clone())
                            .font(
                                TextStyle::new(14.0, if selected { 560.0 } else { 460.0 }).lh(18.0),
                            )
                            .color(c.primary)
                            .truncate(),
                    )
                    .child(
                        text(p.path.clone())
                            .font(TextStyle::new(11.5, 400.0).lh(14.0))
                            .color(c.text_faint)
                            .truncate(),
                    ),
            )
            .children(p.host.as_ref().map(|h| components::host_badge(h)))
            .children((count > 0).then(|| {
                text(format!("{count}"))
                    .font(TextStyle::new(12.5, 500.0).lh(16.0))
                    .color(c.text_muted)
                    .single_line()
            }))
            .children(selected.then(|| icon(&icons::CHECK, 14.0).color(c.primary)))
    });

    let page_link = |label: &'static str, page: ProjectPageKind| -> El {
        row()
            .key(format!("ctx-page-{label}"))
            .role("button")
            .label(label)
            .h(34.0)
            .px(11.0)
            .radius(9.0)
                .center()
            .fill(c.chip_bg)
            .hover_fill(c.chip_hover)
            .press_fill(c.chip_active)
            .press_scale(0.96)
            .on_press_tx(move |st: &mut AppState, tx| {
                tx.instant();
                st.context.page = page;
                st.open_mobile_tab(Tab::ProjectPages);
            })
            .child(
                text(label)
                    .font(TextStyle::new(13.0, 500.0).lh(16.0))
                    .color(c.text_soft)
                    .single_line(),
            )
    };

    let body = col()
        .key("mobile-context-body")
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .padding(8.0)
        .gap(2.0)
        .scroll(ScrollSpec::default())
        .child(components::section_label("Project pages"))
        .child(
            row()
                .w_full()
                .px(4.0)
                .pb(8.0)
                .gap(6.0)
                .flex_wrap()
                .child(page_link("Todos", ProjectPageKind::Todos))
                .child(page_link("Scratchpads", ProjectPageKind::Scratchpads))
                .child(page_link("Worktrees", ProjectPageKind::Worktrees))
                .child(page_link("History", ProjectPageKind::History))
                .child(
                    row()
                        .key("ctx-open-terminals")
                        .role("button")
                        .label("Terminals")
                        .focusable(true)
                        .h(34.0)
                        .px(11.0)
                        .radius(r::MD)
                                        .center()
                        .fill(c.chip_bg)
                        .hover_fill(c.chip_hover)
                        .press_scale(0.96)
                        .on_press_tx(|st: &mut AppState, tx| {
                            tx.instant();
                            st.open_mobile_section(MobileSection::Terminals);
                        })
                        .child(
                            text("Terminals")
                                .font(ty::tool_row_medium())
                                .color(c.text_soft)
                                .single_line(),
                        ),
                )
                .child(
                    row()
                        .key("ctx-open-diff")
                        .role("button")
                        .label("Diff")
                        .focusable(true)
                        .h(34.0)
                        .px(11.0)
                        .radius(r::MD)
                                        .center()
                        .fill(c.chip_bg)
                        .hover_fill(c.chip_hover)
                        .press_scale(0.96)
                        .on_press_tx(|st: &mut AppState, tx| {
                            tx.instant();
                            st.open_mobile_section(MobileSection::Diff);
                        })
                        .child(
                            text("Diff")
                                .font(ty::tool_row_medium())
                                .color(c.text_soft)
                                .single_line(),
                        ),
                )
                .child(
                    row()
                        .key("ctx-open-session-sheet")
                        .role("button")
                        .label("Session context")
                        .focusable(true)
                        .h(34.0)
                        .px(11.0)
                        .radius(r::MD)
                                        .center()
                        .fill(c.chip_bg)
                        .hover_fill(c.chip_hover)
                        .press_scale(0.96)
                        .on_press(|st: &mut AppState| {
                            st.context.mobile_sheet_open = true;
                            st.ensure_session_context_loaded();
                            st.ensure_context_loaded();
                        })
                        .child(
                            text("Session context")
                                .font(ty::tool_row_medium())
                                .color(c.text_soft)
                                .single_line(),
                        ),
                ),
        )
        .child(components::section_label("App"))
        .child(
            row()
                .w_full()
                .px(4.0)
                .pb(8.0)
                .gap(6.0)
                .flex_wrap()
                .child(app_link("ctx-open-settings", "Settings", |st| st.open_mobile_settings()))
                .child(app_link("ctx-open-scheduled", "Scheduled", |st| {
                    st.open_mobile_tab(Tab::Routines)
                }))
                .child(app_link("ctx-open-usage", "Usage", |st| st.open_mobile_tab(Tab::Usage))),
        )
        .child(components::section_label("Projects"))
        .children(projects)
        .child(
            row()
                .role("button")
                .label("New project")
                .w_full()
                .min_h(42.0)
                .px(10.0)
                .gap(9.0)
                .radius(9.0)
                .center_y()
                .hover_fill(c.row_hover)
                .on_press(|st: &mut AppState| st.open_new_project())
                .child(icon(&icons::PLUS, 15.0).color(c.text_muted))
                .child(
                    text("New project…")
                        .font(TextStyle::new(13.5, 460.0).lh(17.0))
                        .color(c.text_soft)
                        .single_line(),
                ),
        )
        .child(components::section_label("Notifications"))
        .children(components::tray_items_prefixed(s, true, "ctx-notif"))
        .child(
            row()
                .role("button")
                .label("Mark all read")
                .h(34.0)
                .px(10.0)
                .radius(8.0)
                .center_y()
                .hover_fill(c.row_hover)
                .on_press(|st: &mut AppState| st.mark_all_notifications_read())
                .child(
                    text("Mark all read")
                        .font(TextStyle::new(12.0, 500.0).lh(15.0))
                        .color(c.text_muted)
                        .single_line(),
                ),
        )
        .child(components::section_label("Connection"))
        .child(
            row()
                .w_full()
                .min_h(42.0)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .child(el().w(7.0).h(7.0).radius(3.5).fill(conn_dot))
                .child(
                    text(format!("{conn_label} · {}", s.conn_detail))
                        .font(TextStyle::new(12.5, 400.0).lh(16.0))
                        .color(c.text_muted)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    row()
                        .role("button")
                        .label("Reconnect")
                        .h(28.0)
                        .px(9.0)
                        .radius(7.0)
                        .center()
                        .fill(c.chip_bg)
                        .hover_fill(c.chip_hover)
                        .on_press(|st: &mut AppState| st.reconnect())
                        .child(
                            text("Reconnect")
                                .font(TextStyle::new(11.5, 500.0).lh(14.0))
                                .color(c.text_soft)
                                .single_line(),
                        ),
                ),
        )
        .child(spacer());

    col()
        .key("mobile-context")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .px(6.0)
        .pt(6.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .radius(r::XL)
                        .clip_soft(0.0)
                .fill(c.surface)
                .border_sides([1.0, 0.0, 0.0, 0.0], c.tool_section)
                .child(header(s, "Library", None, true))
                .child(body),
        )
}

/// A Library chip opening one of the app's own pages (Settings waits in the Library).
fn app_link(key: &'static str, label: &'static str, on_press: impl Fn(&mut AppState) + 'static) -> El {
    let c = theme::c();
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(34.0)
        .px(11.0)
        .radius(r::MD)
        .center()
        .fill(c.chip_bg)
        .hover_fill(c.chip_hover)
        .press_scale(0.96)
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            on_press(st);
        })
        .child(
            text(label)
                .font(ty::tool_row_medium())
                .color(c.text_soft)
                .single_line(),
        )
}

/// One tab in Vue `PhoneTabBar.vue:108-116`:
/// 56×28 `rounded-full bg-white/[0.12]` active pill behind 20px icon + single-line 11px label.
fn phone_tab_item(
    key: &'static str,
    label: String,
    active: bool,
    glyph: El,
    badge: usize,
    on_press: impl Fn(&mut AppState, &mut rune::Tx) + 'static,
) -> El {
    let c = theme::c();
    let badge_el = (badge > 0).then(|| {
        row()
            .pin(None, Some(-2.0), Some(10.0), None)
            .h(16.0)
            .min_w(16.0)
            .px(4.0)
            .radius(r::FULL)
            .center()
            .fill(c.amber_badge)
            .border(2.0, c.frame)
            .child(
                text(badge.to_string())
                    .font(ty::meta_11())
                    .color(c.primary_fg)
                    .single_line(),
            )
    });
    col()
        .key(key)
        .role("tab")
        .label(label.clone())
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .justify_center()
        .gap(2.0)
        .on_press_tx(on_press)
        .child(
            row()
                .w(56.0)
                .h(28.0)
                .radius(r::FULL)
                .center()
                .fill(if active {
                    c.rail_active
                } else {
                    rune::Color::TRANSPARENT
                })
                .child(glyph)
                .children(badge_el),
        )
        .child(
            text(label)
                .font(ty::phone_tab(active))
                .color(if active { c.primary } else { c.text_muted })
                .single_line(),
        )
}

fn short_bot_name(name: &str) -> String {
    let first = name.split_whitespace().next().unwrap_or(name);
    if first.chars().count() > 10 {
        format!("{}…", first.chars().take(9).collect::<String>())
    } else {
        first.to_owned()
    }
}

/// Vue `PhoneTabBar.vue:108-116` & Penpot Page 04:
/// 4 tabs (`Threads`, active bot avatar + name, `Projects`, `Library`) on `#080808` (`h-14` = 56px)
/// with **no top border**!
fn bottom_nav(s: &AppState, bottom_pad: f32) -> El {
    let c = theme::c();
    let threads_active = s.shell.mobile_section == MobileSection::Threads
        && s.nav.sidebar.all_agents
        && !s.project_menu_open;
    let bots_active = s.shell.mobile_section == MobileSection::Bots && !s.project_menu_open;
    // A project opened from Projects is that tab's page; Threads is All agents.
    let projects_active = s.project_menu_open
        || s.shell.mobile_section == MobileSection::Projects
        || (s.shell.mobile_section == MobileSection::Threads && !s.nav.sidebar.all_agents);
    let library_active = matches!(
        s.shell.mobile_section,
        MobileSection::Context | MobileSection::Terminals | MobileSection::Diff
    ) && !s.project_menu_open;

    let active_bot_name: Option<&str> = s
        .bots
        .selected()
        .map(|b| b.name.as_str())
        .or_else(|| s.shell.active_bot().map(|b| b.name.as_str()));
    let bot_label = active_bot_name
        .map(short_bot_name)
        .unwrap_or_else(|| "Bots".to_owned());
    let bot_glyph = match active_bot_name {
        Some(name) => components::avatar_tile(name, 22.0),
        None => icon(&icons::BOT, 20.0).color(if bots_active { c.primary } else { c.text_muted }),
    };

    row()
        .key("mobile-nav")
        .w_full()
        .h(sz::PHONE_TAB_BAR_H + bottom_pad)
        .px(6.0)
        .pb(bottom_pad)
        .gap(2.0)
        .center_y()
        .fill(c.frame)
        .child(phone_tab_item(
            "mobile-nav-Threads",
            "Threads".into(),
            threads_active,
            icon(&icons::MESSAGES_SQUARE, 20.0).color(if threads_active {
                c.primary
            } else {
                c.text_muted
            }),
            s.threads_waiting_count(),
            |st, tx| {
                tx.instant();
                st.project_menu_open = false;
                st.nav.sidebar.all_agents = true;
                st.open_mobile_section(MobileSection::Threads);
            },
        ))
        .child(phone_tab_item(
            "mobile-nav-Bots",
            bot_label,
            bots_active,
            bot_glyph,
            0,
            |st, tx| {
                tx.instant();
                st.project_menu_open = false;
                if st.shell.mobile_section == MobileSection::Bots {
                    st.shell.bot_picker_open = !st.shell.bot_picker_open;
                } else {
                    st.open_mobile_section(MobileSection::Bots);
                }
            },
        ))
        .child(phone_tab_item(
            "mobile-nav-Projects",
            "Projects".into(),
            projects_active,
            icon(&icons::FOLDER, 20.0).color(if projects_active {
                c.primary
            } else {
                c.text_muted
            }),
            0,
            |st, tx| {
                tx.instant();
                st.project_menu_open = false;
                st.open_mobile_section(MobileSection::Projects);
            },
        ))
        .child(phone_tab_item(
            "mobile-nav-Library",
            "Library".into(),
            library_active,
            icon(&icons::LIBRARY, 20.0).color(if library_active {
                c.primary
            } else {
                c.text_muted
            }),
            0,
            |st, tx| {
                tx.instant();
                st.project_menu_open = false;
                st.open_mobile_section(MobileSection::Context);
            },
        ))
}

fn project_sheet(s: &AppState, bottom_pad: f32) -> El {
    let c = theme::c();
    let active_proj = s.selected_project_id.as_deref();
    let items: Vec<El> = s
        .projects
        .iter()
        .map(|p| {
            let selected = active_proj == Some(p.id.as_str());
            let id = p.id.clone();
            let count = s
                .sessions
                .iter()
                .filter(|sess| sess.project_id == p.id)
                .count();
            row()
                .key(format!("sheet-proj-{}", p.id))
                .role("button")
                .label(p.name.clone())
                .w_full()
                .min_h(48.0)
                .px(10.0)
                .gap(10.0)
                .radius(10.0)
                .center_y()
                .fill(if selected { c.row_active } else { rune::Color::TRANSPARENT })
                .hover_fill(if selected { c.row_active } else { c.row_hover })
                .press_fill(c.row_active)
                .on_press_tx(move |st: &mut AppState, tx| {
                    tx.instant();
                    st.select_project(&id);
                    st.open_mobile_home();
                })
                .child(components::avatar_tile(&p.name, 26.0))
                .child(
                    text(p.name.clone())
                        .font(TextStyle::new(14.5, if selected { 540.0 } else { 440.0 }).lh(20.0))
                        .color(c.primary)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .children(p.host.as_ref().map(|h| components::host_badge(h)))
                .children((count > 0).then(|| {
                    text(format!("{count}"))
                        .font(TextStyle::new(12.5, 440.0).lh(16.0))
                        .color(c.text_muted)
                        .single_line()
                }))
                .children(selected.then(|| icon(&icons::CHECK, 15.0).color(c.primary)))
        })
        .chain(std::iter::once(
            row()
                .key("sheet-new-project")
                .role("button")
                .label("New project")
                .w_full()
                .min_h(46.0)
                .px(10.0)
                .gap(9.0)
                .radius(10.0)
                .center_y()
                .hover_fill(c.row_hover)
                .on_press(|st: &mut AppState| {
                    st.project_menu_open = false;
                    st.open_new_project();
                })
                .child(icon(&icons::PLUS, 15.0).color(c.text_muted))
                .child(
                    text("New project…")
                        .font(TextStyle::new(13.5, 460.0).lh(17.0))
                        .color(c.text_soft)
                        .single_line(),
                ),
        ))
        .collect();

    components::bottom_sheet(
        "mobile-proj",
        "Projects",
        bottom_pad,
        |st: &mut AppState| st.project_menu_open = false,
        items,
    )
}

fn bot_picker_sheet(s: &AppState, bottom_pad: f32) -> El {
    let mut items = bots::bot_picker_list(s);
    if items.is_empty() {
        items.push(components::empty_state(
            "bot-picker-empty",
            "No bots yet",
            Some("Create a bot to pick one here.".into()),
            false,
        ));
    }

    components::bottom_sheet(
        "mobile-bots",
        "Bots",
        bottom_pad,
        |st: &mut AppState| st.shell.bot_picker_open = false,
        items,
    )
}

fn notification_sheet(s: &AppState, bottom_pad: f32) -> El {
    let c = theme::c();
    let mut items = components::tray_items(s, true);
    items.push(
        row()
            .key("notif-sheet-read-all")
            .role("button")
            .label("Mark all read")
            .w_full()
            .min_h(40.0)
            .px(10.0)
            .radius(8.0)
            .center_y()
            .hover_fill(c.row_hover)
            .on_press(|st: &mut AppState| st.mark_all_notifications_read())
            .child(
                text("Mark all read")
                    .font(TextStyle::new(12.5, 520.0).lh(16.0))
                    .color(c.text_muted)
                    .single_line(),
            ),
    );

    components::bottom_sheet(
        "mobile-notifications",
        "Notifications",
        bottom_pad,
        |st: &mut AppState| st.shell.notification_tray_open = false,
        items,
    )
}
