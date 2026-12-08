//! Mobile F5 shell: bottom navigation with Threads, Bots, Terminals, Diff
//! and Context, a flat Threads list, and the bot slot the bot chat wave
//! plugs into.

use rune::{Cx, El, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::Kit;

use crate::components;
use crate::motion;
use crate::state::shell::{MobileSection, session_waiting};
use crate::state::{AppState, ConnState, MobileScreen};
use crate::theme::{self, icons};

use super::workspace_card;

pub fn view(s: &AppState, k: &Kit, cx: &mut Cx<AppState>) -> El {
    let c = theme::c();
    let safe = cx.safe_area();
    let bottom_pad = safe[2].max(cx.keyboard_inset());

    let content = if s.shell.mobile_section == MobileSection::Bots {
        bots_section(s, k)
    } else if s.mobile_screen == MobileScreen::Detail {
        col()
            .key("mobile-detail-wrap")
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .w_full()
            .padding(6.0)
            .child(workspace_card(s, k, cx, true))
    } else {
        match s.shell.mobile_section {
            MobileSection::Threads => threads_section(s, k),
            MobileSection::Bots => bots_section(s, k),
            MobileSection::Terminals => terminals_section(s),
            MobileSection::Diff => col()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .padding(6.0)
                .child(workspace_card(s, k, cx, true)),
            MobileSection::Context => context_section(s),
        }
    };

    let mut root = col()
        .key("root-mobile")
        .w_full()
        .h_full()
        .fill(c.frame)
        .hover_motion_within(motion::HOVER_ENTER, motion::HOVER_EXIT)
        .instant_changes()
        .pt(safe[0])
        .child(
            col()
                .key("mobile-content")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .child(content),
        )
        .child(bottom_nav(s, bottom_pad));

    if s.project_menu_open {
        root = root.child(project_sheet(s, bottom_pad));
    }
    if s.shell.bot_picker_open {
        root = root.child(bot_picker_sheet(s, bottom_pad));
    }
    if s.shell.notification_tray_open {
        root = root.child(notification_sheet(s, bottom_pad));
    }
    root
}

fn header(s: &AppState, title: &str, subtitle: Option<String>, show_new: bool) -> El {
    let c = theme::c();
    let mut title_row = row().w_full().min_w(0.0).gap(8.0).center_y().child(
        text(title.to_owned())
            .font(TextStyle::new(19.0, 660.0).lh(24.0))
            .color(c.primary)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
    );
    if show_new {
        title_row = title_row.child(
            row()
                .key("mobile-new-agent")
                .role("button")
                .label("New agent")
                .w(32.0)
                .h(32.0)
                .radius(9.0)
                .center()
                .fill(c.chip_bg)
                .hover_fill(c.chip_hover)
                .press_fill(c.chip_active)
                .press_scale(0.94)
                .on_press(|st: &mut AppState| st.open_new_agent())
                .child(icon(&icons::PLUS, 17.0).color(c.text_soft)),
        );
    }
    title_row = title_row.child(components::bell_button(s));

    col()
        .key("mobile-section-header")
        .w_full()
        .px(12.0)
        .pt(10.0)
        .pb(8.0)
        .gap(2.0)
        .child(title_row)
        .children(subtitle.map(|sub| {
            text(sub)
                .font(TextStyle::new(12.0, 400.0).lh(16.0))
                .color(c.text_muted)
                .single_line()
        }))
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
    let count = s.sessions.len();
    let subtitle = if count == 0 {
        "No active threads".to_owned()
    } else {
        format!("{count} active across {} projects", s.projects.len())
    };

    let mut list = col()
        .key("mobile-threads-list")
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .padding(8.0)
        .gap(2.0)
        .scroll(ScrollSpec::default());

    if s.sessions.is_empty() {
        list = list.child(components::empty_state(
            "mobile-threads-empty",
            "No active threads",
            Some("Launch an agent with + above, or switch to Terminals.".into()),
            false,
        ));
    } else {
        list = list.children(s.sessions.iter().map(|sess| {
            let id = sess.id.clone();
            let unread = s.shell.unread_for(&sess.process_id);
            let high = s.shell.highest_urgency()
                == Some(patterm_protocol::notifications::NotificationUrgency::High);
            let waiting = session_waiting(sess);
            let subtitle = {
                let mut sub = project_name(&sess.project_id);
                sub.push_str(" · ");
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
                .w_full()
                .min_h(58.0)
                .px(10.0)
                .py(9.0)
                .gap(10.0)
                .radius(11.0)
                .continuous_corners()
                .items_center()
                .fill(c.surface)
                .hover_fill(c.row_hover)
                .press_fill(c.row_active)
                .on_press_tx(move |st: &mut AppState, tx| {
                    tx.instant();
                    st.select_session(&id);
                })
                .child(col().pt(2.0).child(theme::status_dot(&sess.activity)))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(3.0)
                        .child(
                            text(sess.title.clone())
                                .font(TextStyle::new(15.0, 540.0).lh(19.0))
                                .color(c.primary)
                                .truncate(),
                        )
                        .child(
                            row()
                                .gap(6.0)
                                .min_w(0.0)
                                .center_y()
                                .child(
                                    icon(icons::harness_icon(&sess.harness), 12.0)
                                        .color(c.text_faint),
                                )
                                .child(
                                    text(subtitle)
                                        .font(TextStyle::new(12.5, 400.0).lh(16.0))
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
                        .children(waiting.then(components::waiting_chip))
                        .children((unread > 0).then(|| components::unread_badge(unread, high)))
                        .children(sess.snoozed.then(components::snooze_indicator))
                        .children(sess.host.as_ref().map(|h| components::host_badge(h))),
                )
        }));
    }

    col()
        .key("mobile-threads")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .child(header(s, "Threads", Some(subtitle), true))
        .children(
            components::next_waiting_pill(s)
                .map(|pill| row().w_full().px(10.0).pb(8.0).child(pill)),
        )
        .child(list)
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
                .continuous_corners()
                .items_center()
                .fill(c.surface)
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

fn bots_section(s: &AppState, _k: &Kit) -> El {
    let c = theme::c();
    let bot = s.shell.active_bot();
    let mut body = col()
        .key("mobile-bots-body")
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .padding(10.0)
        .gap(10.0);

    let header_row = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .children(bot.map(|b| components::avatar_tile(&b.name, 34.0)))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .children(bot.map(|b| {
                    text(b.name.clone())
                        .font(TextStyle::new(16.0, 600.0).lh(20.0))
                        .color(c.primary)
                        .truncate()
                }))
                .children(bot.map(|b| {
                    let mut sub = b.harness.clone();
                    if let Some(model) = &b.model {
                        sub.push_str(" · ");
                        sub.push_str(model);
                    }
                    text(sub)
                        .font(TextStyle::new(12.0, 400.0).lh(16.0))
                        .color(c.text_muted)
                        .truncate()
                })),
        )
        .children(
            bot.and_then(|b| b.host.as_ref())
                .map(|h| components::host_badge(h)),
        )
        .child(
            row()
                .role("button")
                .label("Switch bot")
                .h(30.0)
                .px(10.0)
                .radius(8.0)
                .center()
                .fill(c.chip_bg)
                .hover_fill(c.chip_hover)
                .press_scale(0.96)
                .on_press(|st: &mut AppState| st.shell.bot_picker_open = true)
                .child(
                    text("Switch")
                        .font(TextStyle::new(12.0, 520.0).lh(15.0))
                        .color(c.text_soft)
                        .single_line(),
                ),
        );

    body = body.child(header_row);

    if let Some(bot) = bot {
        body = body.child(
            col()
                .key("bot-slot")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .radius(12.0)
                .continuous_corners()
                .fill(c.surface)
                .border(1.0, c.border_shell)
                .padding(14.0)
                .gap(8.0)
                .child(icon(&icons::BOT, 22.0).color(c.text_muted))
                .child(
                    text(format!("{} is ready", bot.name))
                        .font(TextStyle::new(15.0, 560.0).lh(20.0))
                        .color(c.primary),
                )
                .child(
                    text(
                        "Bot conversations render in this slot. The bot chat wave \
                         plugs its transcript and composer in here.",
                    )
                    .font(TextStyle::new(13.0, 400.0).lh(19.0))
                    .color(c.text_muted)
                    .wrap(),
                )
                .child(
                    text(format!("last_bot_id · {}", bot.id))
                        .font(TextStyle::new(11.5, 400.0).mono().lh(14.0))
                        .color(c.text_faint)
                        .single_line(),
                )
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .pt(4.0)
                        .center_y()
                        .child(
                            row()
                                .grow(1.0)
                                .min_w(0.0)
                                .h(34.0)
                                .px(10.0)
                                .radius(9.0)
                                .center_y()
                                .fill(c.composer_bg)
                                .border(1.0, c.border_subtle)
                                .child(
                                    text(format!("Message {}", bot.name))
                                        .font(TextStyle::new(13.0, 400.0).lh(16.0))
                                        .color(c.text_faint)
                                        .truncate(),
                                ),
                        )
                        .child(
                            row()
                                .w(34.0)
                                .h(34.0)
                                .radius(17.0)
                                .center()
                                .fill(c.muted)
                                .child(icon(&icons::ARROW_UP, 15.0).color(c.text_faint)),
                        ),
                ),
        );
    } else {
        body = body.child(components::empty_state(
            "mobile-bots-empty",
            "No bots yet",
            Some("Create a bot to chat with it from your phone.".into()),
            false,
        ));
    }

    col()
        .key("mobile-bots")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .child(header(s, "Bots", None, false))
        .child(body)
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
            .fill(if selected { c.row_active } else { c.frame })
            .hover_fill(c.row_hover)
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

    let body = col()
        .key("mobile-context-body")
        .w_full()
        .min_h(0.0)
        .grow(1.0)
        .padding(8.0)
        .gap(2.0)
        .scroll(ScrollSpec::default())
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
        .child(header(s, "Context", None, true))
        .child(body)
}

fn nav_item(s: &AppState, section: MobileSection) -> El {
    let c = theme::c();
    let active = s.shell.mobile_section == section;
    let bot = (section == MobileSection::Bots)
        .then(|| s.shell.active_bot())
        .flatten();
    let icon_color = if active { c.primary } else { c.text_muted };

    let glyph = match section {
        MobileSection::Threads => row().child(icon(&icons::COMMENT, 18.0).color(icon_color)),
        MobileSection::Bots => match bot {
            Some(bot) => row().child(components::avatar_tile(&bot.name, 20.0)),
            None => row().child(icon(&icons::BOT, 18.0).color(icon_color)),
        },
        MobileSection::Terminals => row().child(icon(&icons::TERMINAL, 18.0).color(icon_color)),
        MobileSection::Diff => row().child(icon(&icons::BRANCH, 18.0).color(icon_color)),
        MobileSection::Context => row().child(icon(&icons::MORE, 18.0).color(icon_color)),
    };

    col()
        .key(format!("mobile-nav-{}", section.label()))
        .role("tab")
        .label(section.label())
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(3.0)
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            st.open_mobile_section(section);
        })
        .child(row().h(3.0).w_full().center().children(active.then(|| {
            el().key("mobile-nav-pill")
                .matched("mobile-nav-pill")
                .matched_in_place()
                .matched_motion(motion::INDICATOR)
                .w(20.0)
                .h(3.0)
                .radius(1.5)
                .fill(c.primary)
        })))
        .child(row().h(22.0).center().child(glyph))
        .child(
            text(section.label().to_owned())
                .font(TextStyle::new(10.5, if active { 620.0 } else { 440.0 }).lh(13.0))
                .color(if active { c.primary } else { c.text_muted })
                .single_line(),
        )
        .children(
            (section == MobileSection::Bots)
                .then(|| s.shell.active_bot().map(|b| short_bot_name(&b.name)))
                .flatten()
                .map(|name| {
                    text(name)
                        .font(TextStyle::new(9.0, 440.0).lh(11.0))
                        .color(c.text_faint)
                        .single_line()
                }),
        )
}

fn short_bot_name(name: &str) -> String {
    let first = name.split_whitespace().next().unwrap_or(name);
    if first.chars().count() > 9 {
        format!("{}…", first.chars().take(8).collect::<String>())
    } else {
        first.to_owned()
    }
}

fn bottom_nav(s: &AppState, bottom_pad: f32) -> El {
    let c = theme::c();
    row()
        .key("mobile-nav")
        .w_full()
        .px(4.0)
        .pt(5.0)
        .pb(5.0 + bottom_pad)
        .gap(2.0)
        .fill(c.surface)
        .border_sides([1.0, 0.0, 0.0, 0.0], c.border_shell)
        .children(
            MobileSection::ALL
                .into_iter()
                .map(|section| nav_item(s, section)),
        )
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
                .fill(if selected { c.row_active } else { c.popover })
                .hover_fill(c.row_hover)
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
    let c = theme::c();
    let selected_bot = s.shell.last_bot_id.clone();
    let items: Vec<El> = s
        .shell
        .bots
        .iter()
        .map(|bot| {
            let selected = selected_bot.as_deref() == Some(bot.id.as_str());
            let id = bot.id.clone();
            row()
                .key(format!("bot-pick-{}", bot.id))
                .role("button")
                .label(bot.name.clone())
                .w_full()
                .min_h(50.0)
                .px(10.0)
                .gap(10.0)
                .radius(10.0)
                .center_y()
                .fill(if selected { c.row_active } else { c.popover })
                .hover_fill(c.row_hover)
                .press_fill(c.row_active)
                .on_press_tx(move |st: &mut AppState, tx| {
                    tx.instant();
                    st.open_bot(&id);
                })
                .child(components::avatar_tile(&bot.name, 28.0))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(bot.name.clone())
                                .font(
                                    TextStyle::new(14.5, if selected { 560.0 } else { 460.0 })
                                        .lh(18.0),
                                )
                                .color(c.primary)
                                .truncate(),
                        )
                        .child(
                            text({
                                let mut sub = bot.harness.clone();
                                if let Some(model) = &bot.model {
                                    sub.push_str(" · ");
                                    sub.push_str(model);
                                }
                                sub
                            })
                            .font(TextStyle::new(12.0, 400.0).lh(15.0))
                            .color(c.text_muted)
                            .truncate(),
                        ),
                )
                .children(bot.host.as_ref().map(|h| components::host_badge(h)))
                .children(selected.then(|| icon(&icons::CHECK, 15.0).color(c.primary)))
        })
        .collect();

    let mut items = items;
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
