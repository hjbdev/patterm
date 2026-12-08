//! Responsive Patterm layout (`>= 640pt` desktop rail + sidebar + floating card; `< 640pt` phone home list -> detail stack).

pub mod bots;
pub mod conversation;
pub mod composer;
pub mod context_sidebar;
pub mod conversation_cards;
pub mod diff;
pub mod figure;
pub mod project_pages;
pub mod sidebar;
pub mod sign_in;
pub mod terminal;

use rune::{Cursor, Cx, El, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};
use rune_kit::Kit;

use crate::components;
use crate::motion;
use crate::state::{AppState, ConnState, MobileScreen, Tab};
use crate::theme::{self, icons};

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let kit = theme::patterm_kit();
    cx.foreground(kit.c.text_base);
    cx.press_cursor(Cursor::Pointer);
    cx.focus_ring(2.0, 1.0, kit.c.border_focus);

    if s.show_sign_in() {
        return sign_in::view(s, kit);
    }

    let (w, _h) = cx.window_size();
    if w < 640.0 {
        mobile_layout(s, kit, cx)
    } else {
        desktop_layout(s, kit, cx)
    }
}

fn desktop_layout(s: &AppState, k: &Kit, cx: &mut Cx<AppState>) -> El {
    let c = theme::c();
    row()
        .key("root-desktop")
        .w_full()
        .h_full()
        .fill(c.frame)
        .hover_motion_within(motion::HOVER_ENTER, motion::HOVER_EXIT)
        .child(mode_rail(s))
        .child(sidebar::view(s))
        .child(
            col()
                .key("desktop-main-wrap")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .h_full()
                .py(8.0)
                .pr(8.0)
                .child(workspace_card(s, k, cx, false)),
        )
        .child(context_sidebar::view(s, k, cx))
}

fn mode_rail(s: &AppState) -> El {
    let c = theme::c();
    let conn_dot_color = match s.conn {
        ConnState::Live => c.success,
        ConnState::Connecting => c.warning,
        ConnState::AuthRequired => c.warning,
        ConnState::Disconnected => c.danger,
        ConnState::Demo => c.text_muted,
    };

    col()
        .key("mode-rail")
        .w(56.0)
        .h_full()
        .py(10.0)
        .items_center()
        .fill(c.frame)
        .child(
            col()
                .gap(6.0)
                .w_full()
                .items_center()
                .child(rail_btn(s, Tab::Conversation, &icons::COMMENT, "Conversation"))
                .child(rail_btn(s, Tab::Bots, &rune_theme_opencode::icons::MODELS, "Bots"))
                .child(rail_btn(s, Tab::Terminal, &icons::TERMINAL, "Terminals"))
                .child(rail_btn(s, Tab::Diff, &icons::BRANCH, "Diff Review"))
                .child(rail_btn(s, Tab::Figure, &icons::CUBE, "Figures"))
                .child(rail_btn(s, Tab::ProjectPages, &icons::FOLDER, "Project pages")),
        )
        .child(spacer())
        .child(
            col()
                .gap(8.0)
                .items_center()
                .pt(10.0)
                .child(el().w(28.0).h(1.0).fill(c.border_shell))
                .child(
                    row()
                        .key("rail-context")
                        .role("button")
                        .label("Toggle session context")
                        .help("Session context")
                        .w(36.0)
                        .h(36.0)
                        .radius(10.0)
                        .continuous_corners()
                        .center()
                        .fill(if s.context.sidebar_open {
                            c.rail_active
                        } else {
                            c.frame
                        })
                        .hover_fill(c.row_hover)
                        .press_fill(c.row_active)
                        .press_scale(0.94)
                        .on_press(|st: &mut AppState| {
                            st.context.sidebar_open = !st.context.sidebar_open;
                            if st.context.sidebar_open {
                                st.ensure_session_context_loaded();
                                st.ensure_context_loaded();
                            }
                        })
                        .child(
                            icon(&context_sidebar::icons::TODO, 16.0).color(
                                if s.context.sidebar_open {
                                    c.primary
                                } else {
                                    c.text_muted
                                },
                            ),
                        ),
                )
                .child(
                    row()
                        .w(36.0)
                        .h(24.0)
                        .center()
                        .gap(4.0)
                        .help(s.conn_detail.clone())
                        .child(el().w(7.0).h(7.0).radius(3.5).fill(conn_dot_color)),
                )
                .child(
                    row()
                        .key("rail-reconnect")
                        .role("button")
                        .label("Reconnect to server")
                        .help("Reconnect / Refresh")
                        .w(36.0)
                        .h(36.0)
                        .radius(10.0)
                        .continuous_corners()
                        .center()
                        .fill(c.frame)
                        .hover_fill(c.row_hover)
                        .press_fill(c.row_active)
                        .on_press(|st: &mut AppState| st.reconnect())
                        .child(icon(&icons::REFRESH, 16.0).color(c.text_muted)),
                ),
        )
}

fn rail_btn(s: &AppState, tab: Tab, glyph: &'static rune::Icon, label: &str) -> El {
    let c = theme::c();
    let active = s.tab == tab;
    let mut wrap = row()
        .key(format!("rail-{label}"))
        .w_full()
        .h(40.0)
        .center();

    if active {
        wrap = wrap.child(
            el()
                .key("rail-active-bar")
                .matched("rail-active-bar")
                .matched_in_place()
                .matched_motion(motion::INDICATOR)
                .pin(Some(0.0), Some(10.0), None, None)
                .w(3.0)
                .h(20.0)
                .corners([0.0, 2.0, 2.0, 0.0])
                .fill(c.primary),
        );
    }

    wrap.child(
        row()
            .role("tab")
            .label(label)
            .help(label)
            .w(40.0)
            .h(40.0)
            .radius(11.0)
            .continuous_corners()
            .center()
            .fill(if active { c.rail_active } else { c.frame })
            .hover_fill(if active { c.rail_active } else { c.row_hover })
            .press_fill(c.row_active)
            .press_scale(0.94)
            .on_press(move |st: &mut AppState| {
                st.open_tab(tab);
            })
            .child(icon(glyph, 18.0).color(if active { c.primary } else { c.text_muted })),
    )
}

fn mobile_layout(s: &AppState, k: &Kit, cx: &mut Cx<AppState>) -> El {
    let c = theme::c();
    let safe = cx.safe_area();
    let kbd = cx.keyboard_inset();
    let bottom_pad = safe[2].max(kbd);

    let mut root = col()
        .key("root-mobile")
        .w_full()
        .h_full()
        .fill(c.frame)
        .hover_motion_within(motion::HOVER_ENTER, motion::HOVER_EXIT)
        .instant_changes()
        .pt(safe[0])
        .pb(bottom_pad);

    if s.mobile_screen == MobileScreen::Detail {
        return root.child(
            col()
                .key("mobile-detail-wrap")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .padding(6.0)
                .child(workspace_card(s, k, cx, true)),
        );
    }

    let proj_name = s
        .active_project()
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "Projects".into());
    let active_proj_id = s.selected_project_id.as_deref();
    let proj_sessions: Vec<_> = s
        .sessions
        .iter()
        .filter(|sess| active_proj_id.is_none_or(|pid| sess.project_id == pid))
        .collect();
    let proj_procs_count = s
        .processes
        .iter()
        .filter(|p| active_proj_id.is_none_or(|pid| p.project_id == pid))
        .count();

    let (conn_label, conn_dot) = match s.conn {
        ConnState::Live => ("Live", c.success),
        ConnState::Connecting => ("Syncing", c.warning),
        ConnState::AuthRequired => ("Locked", c.warning),
        ConnState::Disconnected => ("Offline", c.danger),
        ConnState::Demo => ("Demo", c.text_muted),
    };

    let top_bar = row()
        .key("mobile-home-topbar")
        .w_full()
        .h(48.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .fill(c.frame)
        .child(
            row()
                .key("mobile-proj-btn")
                .role("button")
                .label(format!("Switch project ({proj_name})"))
                .h(34.0)
                .px(10.0)
                .gap(7.0)
                .radius(9.0)
                .continuous_corners()
                .center_y()
                .fill(c.frame)
                .hover_fill(c.row_hover)
                .press_fill(c.row_active)
                .on_press(|st: &mut AppState| {
                    st.project_menu_open = !st.project_menu_open;
                })
                .child(icon(&icons::FOLDER, 14.0).color(c.text_muted))
                .child(
                    text(proj_name)
                        .font(TextStyle::new(14.5, 520.0).lh(18.0))
                        .color(c.primary)
                        .truncate(),
                )
                .children((!proj_sessions.is_empty()).then(|| {
                    row()
                        .h(18.0)
                        .px(5.0)
                        .radius(9.0)
                        .center()
                        .fill(c.chip_bg)
                        .child(
                            text(format!("{}", proj_sessions.len()))
                                .font(TextStyle::new(11.0, 500.0).lh(12.0))
                                .color(c.text_muted)
                                .single_line(),
                        )
                }))
                .child(icon(&icons::CHEVRON_DOWN, 14.0).color(c.text_muted)),
        )
        .child(spacer())
        .child(
            row()
                .key("mobile-context-btn")
                .role("button")
                .label("Session context")
                .h(28.0)
                .px(9.0)
                .gap(6.0)
                .radius(14.0)
                .center_y()
                .fill(c.chip_bg)
                .hover_fill(c.chip_hover)
                .press_fill(c.chip_active)
                .press_scale(0.96)
                .on_press(|st: &mut AppState| {
                    st.context.mobile_sheet_open = true;
                    st.ensure_session_context_loaded();
                    st.ensure_context_loaded();
                })
                .child(icon(&context_sidebar::icons::TODO, 13.0).color(c.text_muted))
                .child(
                    text("Context")
                        .font(TextStyle::new(12.0, 500.0).lh(14.0))
                        .color(c.text_soft)
                        .single_line(),
                ),
        )
        .child(
            row()
                .role("button")
                .label("Reconnect")
                .h(28.0)
                .px(9.0)
                .gap(6.0)
                .radius(14.0)
                .center_y()
                .fill(c.chip_bg)
                .hover_fill(c.chip_hover)
                .on_press(|st: &mut AppState| st.reconnect())
                .child(el().w(6.5).h(6.5).radius(3.25).fill(conn_dot))
                .child(
                    text(conn_label)
                        .font(TextStyle::new(12.0, 500.0).lh(14.0))
                        .color(c.text_soft)
                        .single_line(),
                ),
        );

    let list_body = if proj_sessions.is_empty() {
        col()
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .center()
            .padding(24.0)
            .gap(6.0)
            .child(
                text("No active agents")
                    .font(TextStyle::new(15.0, 500.0).lh(20.0))
                    .color(c.primary),
            )
            .child(
                text("Open Terminals or Diff below, or switch project above.")
                    .font(TextStyle::new(13.0, 400.0).lh(18.0))
                    .color(c.text_muted)
                    .wrap(),
            )
    } else {
        col()
            .key("mobile-agent-list")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .padding(8.0)
            .gap(2.0)
            .scroll(ScrollSpec::default())
            .children(proj_sessions.into_iter().map(|sess| {
                let selected = s.selected_session_id.as_deref() == Some(sess.id.as_str());
                let id = sess.id.clone();
                let sub = components::session_subtitle(sess);

                row()
                    .key(format!("m-sess-{}", sess.id))
                    .role("button")
                    .label(sess.title.clone())
                    .w_full()
                    .min_h(54.0)
                    .px(12.0)
                    .py(10.0)
                    .gap(10.0)
                    .radius(10.0)
                    .continuous_corners()
                    .items_center()
                    .fill(if selected { c.row_active } else { c.surface })
                    .hover_fill(c.row_hover)
                    .press_fill(c.row_active)
                    .on_press_tx(move |st: &mut AppState, tx| {
                        tx.instant();
                        st.select_session(&id);
                    })
                    .child(theme::status_dot(&sess.activity))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(3.0)
                            .child(
                                text(sess.title.clone())
                                    .font(TextStyle::new(15.5, 500.0).lh(20.0))
                                    .color(c.primary)
                                    .truncate(),
                            )
                            .child(
                                row()
                                    .gap(6.0)
                                    .center_y()
                                    .child(
                                        icon(icons::harness_icon(&sess.harness), 13.0)
                                            .color(c.text_muted),
                                    )
                                    .child(
                                        text(sub)
                                            .font(TextStyle::new(13.0, 400.0).lh(17.0))
                                            .color(c.text_muted)
                                            .truncate(),
                                    ),
                            ),
                    )
                    .child(icon(&icons::CHEVRON_RIGHT, 15.0).color(c.text_faint))
            }))
    };

    let term_label = if proj_procs_count > 0 {
        format!("Terminals  {proj_procs_count}")
    } else {
        "Terminals".to_owned()
    };

    let home_footer = row()
        .key("mobile-home-footer")
        .w_full()
        .px(8.0)
        .py(8.0)
        .gap(2.0)
        .center_y()
        .fill(c.surface)
        .border_sides([1.0, 0.0, 0.0, 0.0], c.border_shell)
        .child(phone_footer_btn(&rune_theme_opencode::icons::MODELS, "Bots", |st: &mut AppState| {
            st.open_mobile_tab(Tab::Bots);
        }))
        .child(phone_footer_btn(&icons::TERMINAL, &term_label, |st: &mut AppState| {
            st.open_mobile_tab(Tab::Terminal);
        }))
        .child(phone_footer_btn(&icons::BRANCH, "Diff", |st: &mut AppState| {
            st.open_mobile_tab(Tab::Diff);
        }))
        .child(phone_footer_btn(&icons::CUBE, "Figure", |st: &mut AppState| {
            st.open_mobile_tab(Tab::Figure);
        }))
        .child(phone_footer_btn(&icons::FOLDER, "Project", |st: &mut AppState| {
            st.open_mobile_tab(Tab::ProjectPages);
        }))
        .child(spacer());

    let home_card = col()
        .key("mobile-home-card")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .radius(12.0)
        .continuous_corners()
        .clip_soft(0.0)
        .fill(c.surface)
        .border(1.0, c.border_shell)
        .child(list_body)
        .child(home_footer);

    let stage = col()
        .key("mobile-home-stage")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .px(6.0)
        .pb(6.0)
        .child(home_card);

    root = root.child(
        col()
            .key("mobile-home-view")
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .w_full()
            .child(top_bar)
            .child(stage),
    );

    if s.project_menu_open {
        root = root.child(mobile_project_sheet(s, bottom_pad));
    }
    if s.context.mobile_sheet_open {
        root = root.child(context_sidebar::mobile_sheet(s, k, bottom_pad));
    }

    root
}

fn phone_footer_btn<S: 'static>(
    glyph: &'static rune::Icon,
    label: &str,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let c = theme::c();
    let label = label.to_owned();
    row()
        .role("button")
        .label(label.clone())
        .h(38.0)
        .px(7.0)
        .gap(5.0)
        .radius(9.0)
        .continuous_corners()
        .center_y()
        .fill(c.surface)
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .on_press(on_press)
        .child(icon(glyph, 16.0).color(c.text_muted))
        .child(
            text(label)
                .font(TextStyle::new(13.5, 460.0).lh(16.0))
                .color(c.text_soft)
                .single_line(),
        )
}

fn mobile_project_sheet(s: &AppState, bottom_pad: f32) -> El {
    let c = theme::c();
    let active_proj = s.selected_project_id.as_deref();
    let items: Vec<El> = s
        .projects
        .iter()
        .map(|p| {
            let selected = active_proj == Some(p.id.as_str());
            let id = p.id.clone();
            let count = s.sessions.iter().filter(|sess| sess.project_id == p.id).count();
            row()
                .key(format!("sheet-proj-{}", p.id))
                .role("button")
                .label(p.name.clone())
                .w_full()
                .min_h(46.0)
                .px(12.0)
                .gap(10.0)
                .radius(10.0)
                .center_y()
                .fill(if selected { c.row_active } else { c.popover })
                .hover_fill(c.row_hover)
                .press_fill(c.row_active)
                .on_press_tx(move |st: &mut AppState, tx| {
                    tx.instant();
                    st.select_project(&id);
                })
                .child(icon(&icons::FOLDER, 16.0).color(c.text_muted))
                .child(
                    text(p.name.clone())
                        .font(TextStyle::new(14.5, if selected { 540.0 } else { 440.0 }).lh(20.0))
                        .color(c.primary)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .children(p.host.as_ref().map(|h| {
                    text(h.clone())
                        .font(TextStyle::new(12.0, 400.0).lh(16.0))
                        .color(c.text_faint)
                        .single_line()
                }))
                .children((count > 0).then(|| {
                    text(format!("{count}"))
                        .font(TextStyle::new(12.5, 440.0).lh(16.0))
                        .color(c.text_muted)
                        .single_line()
                }))
                .children(selected.then(|| icon(&icons::CHECK, 15.0).color(c.primary)))
        })
        .collect();

    components::bottom_sheet(
        "mobile-proj",
        "Projects",
        bottom_pad,
        |st: &mut AppState| st.project_menu_open = false,
        items,
    )
}

fn workspace_card(s: &AppState, k: &Kit, cx: &mut Cx<AppState>, mobile: bool) -> El {
    let c = theme::c();
    let content = match s.tab {
        Tab::Conversation => conversation::view(s, k, cx, mobile),
        Tab::Bots => bots::view(s, k, cx, mobile),
        Tab::Terminal => terminal::view(s, k, mobile),
        Tab::Diff => diff::view(s, k, mobile),
        Tab::Figure => figure::view(s, k, cx, mobile),
        Tab::ProjectPages => project_pages::view(s, k, mobile),
    };
    col()
        .key("workspace-card")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .radius(12.0)
        .continuous_corners()
        .clip_soft(0.0)
        .instant_changes()
        .fill(c.surface)
        .border(1.0, c.border_shell)
        .child(content)
}

/// Shared back button (`<-` to Phone Home list) matching `PhoneBackButton.vue`.
pub fn mobile_back_btn() -> El {
    components::mobile_back_button()
}
