//! Responsive Patterm layout (`>= 640pt` desktop rail + sidebar + floating card; `< 640pt` phone F5 shell).

pub mod bots;
pub mod conversation;
pub mod composer;
pub mod context_sidebar;
pub mod conversation_cards;
pub mod diff;
pub mod figure;
pub mod launch;
pub mod mobile;
pub mod project_pages;
pub mod sidebar;
pub mod sign_in;
pub mod terminal;

use rune::{Cursor, Cx, El, col, el, icon, row, spacer};
use rune_kit::Kit;

use crate::components;
use crate::motion;
use crate::state::{AppState, ConnState, Tab};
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
    let mobile = w < 640.0;
    let mut root = if mobile {
        mobile::view(s, kit, cx)
    } else {
        desktop_layout(s, kit, cx)
    };

    let bottom_pad = if mobile {
        cx.safe_area()[2].max(cx.keyboard_inset())
    } else {
        0.0
    };
    if s.shell.new_project_open {
        root = root.child(launch::new_project_overlay(s, kit, mobile, bottom_pad));
    }
    if s.shell.new_agent_open {
        root = root.child(launch::new_agent_overlay(s, kit, mobile, bottom_pad));
    }
    if s.shell.confirm.is_some() {
        root = root.child(launch::confirm_overlay(s, mobile));
    }
    root
}

fn desktop_layout(s: &AppState, k: &Kit, cx: &mut Cx<AppState>) -> El {
    let c = theme::c();
    let mut root = row()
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
        .child(context_sidebar::view(s, k, cx));
    if s.shell.notification_tray_open {
        root = root.child(components::notification_panel(s));
    }
    root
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
                .child(rail_btn(
                    s,
                    Tab::Conversation,
                    &icons::COMMENT,
                    "Conversation",
                ))
                .child(rail_btn(
                    s,
                    Tab::Bots,
                    &rune_theme_opencode::icons::MODELS,
                    "Bots",
                ))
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
                .child(components::bell_button(s))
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
    let mut wrap = row().key(format!("rail-{label}")).w_full().h(40.0).center();

    if active {
        wrap = wrap.child(
            el().key("rail-active-bar")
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

pub(crate) fn workspace_card(s: &AppState, k: &Kit, cx: &mut Cx<AppState>, mobile: bool) -> El {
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
