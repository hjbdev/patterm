//! Responsive root layout (`>= 640pt` desktop sidebar + top bar, `< 640pt` mobile drawer + bottom tabs).

pub mod conversation;
pub mod diff;
pub mod figure;
pub mod sidebar;
pub mod sign_in;
pub mod terminal;

use rune::{Cursor, Cx, El, col, el, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};

use crate::state::{AppState, ConnState, Tab};

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let dark = cx.system_dark();
    let kit = rune_theme_opencode::kit(dark);
    cx.foreground(kit.c.text_base);
    cx.press_cursor(Cursor::Pointer);
    cx.focus_ring(2.0, 1.0, kit.c.border_focus);

    if s.show_sign_in() {
        return sign_in::view(s, kit);
    }

    let (w, _h) = cx.window_size();
    let mobile = w < 640.0;

    if mobile {
        mobile_layout(s, kit, cx)
    } else {
        desktop_layout(s, kit, cx)
    }
}

fn desktop_layout(s: &AppState, k: &Kit, cx: &mut Cx<AppState>) -> El {
    col()
        .key("root-desktop")
        .w_full()
        .h_full()
        .fill(k.c.bg_base)
        .child(top_bar(s, k, false))
        .child(
            row()
                .key("desktop-body")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .child(sidebar::view(s, k, false))
                .child(main_pane(s, k, cx)),
        )
}

fn mobile_layout(s: &AppState, k: &Kit, cx: &mut Cx<AppState>) -> El {
    let safe = cx.safe_area();
    let kbd = cx.keyboard_inset();
    let bottom_pad = safe[2].max(kbd);

    let mut stage = col()
        .key("mobile-stage")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(main_pane(s, k, cx));

    if s.drawer_open {
        let scrim = el()
            .key("drawer-scrim")
            .grow(1.0)
            .h_full()
            .fill(rune::Color::BLACK.alpha(0.45))
            .on_press(|st: &mut AppState| {
                st.drawer_open = false;
            });
        let overlay = row()
            .key("drawer-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .child(sidebar::view(s, k, true))
            .child(scrim);
        stage = stage.child(overlay);
    }

    col()
        .key("root-mobile")
        .w_full()
        .h_full()
        .fill(k.c.bg_base)
        .pt(safe[0])
        .pb(bottom_pad)
        .child(top_bar(s, k, true))
        .child(stage)
        .child(mobile_bottom_nav(s, k))
}

fn main_pane(s: &AppState, k: &Kit, cx: &mut Cx<AppState>) -> El {
    let content = match s.tab {
        Tab::Conversation => conversation::view(s, k, cx),
        Tab::Terminal => terminal::view(s, k),
        Tab::Diff => diff::view(s, k),
        Tab::Figure => figure::view(s, k, cx),
    };
    col()
        .key("main-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .child(content)
}

fn top_bar(s: &AppState, k: &Kit, mobile: bool) -> El {
    let proj_name = s
        .active_project()
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "Patterm".into());

    let (conn_label, conn_variant) = match s.conn {
        ConnState::Live => ("Live", BadgeVariant::Success),
        ConnState::Connecting => ("Connecting", BadgeVariant::Warning),
        ConnState::AuthRequired => ("Locked", BadgeVariant::Warning),
        ConnState::Disconnected => ("Offline", BadgeVariant::Danger),
        ConnState::Demo => ("Demo", BadgeVariant::Neutral),
    };

    let mut bar = row()
        .key("top-bar")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .fill(k.c.layer_01)
        .border_sides([0.0, 0.0, 1.0, 0.0], k.c.border_weak);

    if mobile {
        bar = bar.child(
            Button::new(if s.drawer_open { "Close" } else { "Menu" })
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.drawer_open = !st.drawer_open)
                .build(k),
        );
    }

    bar = bar
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(el().w(8.0).h(8.0).radius(4.0).fill(k.c.bg_accent))
                .child(
                    text("PATTERM")
                        .font(k.ty.small_medium)
                        .color(k.c.text_base)
                        .single_line(),
                ),
        )
        .child(
            text("/")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .single_line(),
        )
        .child(
            text(proj_name)
                .font(k.ty.small_medium)
                .color(k.c.text_weak)
                .truncate(),
        );

    if !mobile {
        bar = bar
            .child(spacer())
            .child(
                row()
                    .key("desktop-tabs")
                    .gap(4.0)
                    .child(tab_btn(s, k, Tab::Conversation, "Conversation"))
                    .child(tab_btn(s, k, Tab::Terminal, "Terminal"))
                    .child(tab_btn(s, k, Tab::Diff, "Diff"))
                    .child(tab_btn(s, k, Tab::Figure, "Figure")),
            );
    }

    bar.child(spacer())
        .child(Badge::new(conn_label).variant(conn_variant).build(k))
}

fn tab_btn(s: &AppState, k: &Kit, tab: Tab, label: &str) -> El {
    let active = s.tab == tab;
    Button::new(label)
        .variant(if active {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::Ghost
        })
        .control_size(ControlSize::Regular)
        .on_press(move |st: &mut AppState| {
            st.tab = tab;
            st.drawer_open = false;
        })
        .build(k)
}

fn mobile_bottom_nav(s: &AppState, k: &Kit) -> El {
    row()
        .key("mobile-bottom-nav")
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(4.0)
        .fill(k.c.layer_01)
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_weak)
        .child(mobile_tab_btn(s, k, Tab::Conversation, "Chat"))
        .child(mobile_tab_btn(s, k, Tab::Terminal, "Term"))
        .child(mobile_tab_btn(s, k, Tab::Diff, "Diff"))
        .child(mobile_tab_btn(s, k, Tab::Figure, "Figure"))
}

fn mobile_tab_btn(s: &AppState, k: &Kit, tab: Tab, label: &str) -> El {
    let active = s.tab == tab;
    row()
        .role("tab")
        .label(label)
        .grow(1.0)
        .py(8.0)
        .radius(6.0)
        .center()
        .fill(if active { k.c.layer_03 } else { k.c.layer_01 })
        .on_press(move |st: &mut AppState| {
            st.tab = tab;
            st.drawer_open = false;
        })
        .child(
            text(label)
                .font(if active { k.ty.small_medium } else { k.ty.small })
                .color(if active { k.c.text_base } else { k.c.text_muted })
                .single_line(),
        )
}
