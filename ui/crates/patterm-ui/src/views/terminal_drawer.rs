//! Bottom terminal drawer docked inside the desktop workspace card (`TerminalDrawer.vue`):
//! a `h-9` tab strip of the project's processes with `+`, pop-out and hide actions, over the
//! GPU terminal surface.

use rune::{Color, El, KeyEvent, TextStyle, Tx, col, el, icon, row, text};

use crate::components;
use crate::ds::{r, ty};
use crate::state::AppState;
use crate::state::palette::command_port;
use crate::terminal::TERM_SLOT;
use crate::theme::{self, icons};

/// The drawer's height (`useTerminalDrawer.ts:5` `DEFAULT_HEIGHT`).
pub const DRAWER_H: f32 = 280.0;

pub fn view(s: &AppState) -> El {
    let c = theme::c();
    let procs = s.project_processes();
    let active_pty = s.selected_pty_id.as_deref();
    let active = procs.iter().find(|p| active_pty == Some(p.pty_process_id.as_str())).copied();

    let tabs = row()
        .key("term-drawer-tabs")
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .children(procs.iter().map(|p| {
            let selected = active.is_some_and(|a| a.id == p.id);
            let pty = p.pty_process_id.clone();
            let close_id = p.id.clone();
            let menu_id = p.id.clone();
            // The agent that started it, by name (`ownerOf`).
            let owner = p
                .owner_process_id
                .as_deref()
                .and_then(|owner| s.sessions.iter().find(|x| x.process_id == owner))
                .map(|x| x.title.clone());
            row()
                .key(format!("term-drawer-tab-{}", p.id))
                .hover_group()
                .role("tab")
                .label(p.name.clone())
                .checked(selected)
                .focusable(true)
                .h(28.0)
                .max_w(224.0)
                .min_w(0.0)
                .pl(8.0)
                .pr(24.0)
                .gap(6.0)
                .radius(r::TAB)
                .center_y()
                .fill(if selected {
                    c.primary.alpha(0.10)
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if selected {
                    c.primary.alpha(0.10)
                } else {
                    c.muted.alpha(0.50)
                })
                .on_secondary_press_local(move |st: &mut AppState, ev, _| {
                    st.open_sidebar_process_menu(&menu_id, ev.window(), ev.touch());
                })
                .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.select_drawer_pty(&pty);
                })
                .child(theme::status_dot(p.activity.as_str()))
                .child(
                    text(p.name.clone())
                        .font(TextStyle::new(12.5, 400.0).lh(17.0))
                        .color(if selected { c.primary } else { c.text_muted })
                        .group_color(c.primary)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .children(command_port(&p.command).map(|port| {
                    // `font-mono text-[11px]`.
                    text(format!(":{port}"))
                        .font(TextStyle::new(11.0, 400.0).mono().lh(16.0))
                        .color(c.text_muted)
                        .single_line()
                }))
                .children(owner.map(|owner| {
                    text(format!("· {owner}"))
                        .font(TextStyle::new(11.0, 400.0).lh(16.0))
                        .color(c.text_muted)
                        .shrink()
                        .min_w(0.0)
                        .truncate()
                }))
                .children(p.host.as_deref().map(components::host_badge))
                .child(
                    row()
                        .key(format!("term-drawer-close-{}", p.id))
                        .pin(None, Some(5.0), Some(2.0), None)
                        .role("button")
                        .label(format!("Close {}", p.name))
                        .help("Close terminal")
                        .focusable(true)
                        .w(18.0)
                        .h(18.0)
                        .radius(r::BASE)
                        .center()
                        .group_opacity(if selected { 0.7 } else { 0.0 }, 1.0)
                        .fill(Color::TRANSPARENT)
                        .hover_fill(c.chip_hover)
                        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
                            tx.instant();
                            st.ask_close_process(&close_id);
                        })
                        .child(icon(&icons::CLOSE, 12.0).color(c.text_muted)),
                )
        }))
        .child(drawer_btn(
            "term-drawer-new",
            &icons::PLUS,
            "New terminal",
            14.0,
            |st| {
                st.spawn_drawer_terminal();
            },
        ));

    let header = row()
        .key("term-drawer-header")
        .w_full()
        .h(36.0)
        .px(8.0)
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(tabs)
        .children(active.map(|_| {
            drawer_btn("term-drawer-find", &icons::SEARCH, "Find in terminal", 14.0, |st| {
                let open = !st.terminal_grid.ui.search.open;
                st.terminal_grid.toggle_search(open);
            })
        }))
        .children(active.map(|_| {
            drawer_btn(
                "term-drawer-popout",
                &icons::MAXIMIZE_2,
                "Open terminal full page",
                14.0,
                |st| st.pop_out_drawer_terminal(),
            )
        }))
        .child(drawer_btn(
            "term-drawer-hide",
            &icons::CHEVRON_DOWN,
            "Hide terminals",
            16.0,
            |st| st.shell.terminal_drawer_open = false,
        ));

    let away = s.missing_terminal_host();
    let body_inner = if active.is_some() || away.is_some() {
        el().key("term-drawer-canvas")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .focusable(true)
            .focus_on_press()
            .role("region")
            .label("Interactive terminal surface")
            .effect(TERM_SLOT)
            .effect_fallback(c.surface)
            .on_layout(move |st: &mut AppState, rect| {
                st.fit_terminal(rect[2], rect[3], false);
            })
            .on_key(|st: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
                super::terminal::handle_terminal_key(st, ev, tx, false)
            })
            .on_drag(|st: &mut AppState, drag: &mut rune::Drag, tx: &mut Tx| {
                super::terminal::selection_drag(st, drag, tx, false);
            })
            .on_wheel(|st: &mut AppState, ev: rune::WheelEvent, _tx: &mut Tx| {
                super::terminal::wheel_scroll(st, &ev, false)
            })
    } else {
        col()
            .key("term-drawer-empty")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .padding(16.0)
            .gap(10.0)
            .center()
            .child(
                text("No terminals running in this view.")
                    .font(TextStyle::new(13.0, 400.0).lh(18.0))
                    .color(c.text_muted)
                    .single_line(),
            )
            .children(s.selected_project_id.is_some().then(|| {
                row()
                    .key("term-drawer-open")
                    .role("button")
                    .label("Open a terminal")
                    .focusable(true)
                    .h(32.0)
                    .px(12.0)
                    .gap(6.0)
                    .radius(r::MD)
                    .center_y()
                    .fill(Color::TRANSPARENT)
                    .border(1.0, c.border)
                    .hover_fill(c.muted)
                    .press_scale(0.98)
                    .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                        tx.instant();
                        st.spawn_drawer_terminal();
                    })
                    .child(icon(&icons::SQUARE_TERMINAL, 14.0).color(c.primary))
                    .child(
                        text("Open a terminal").font(ty::compact()).color(c.primary).single_line(),
                    )
            }))
    };

    let search_open = s.terminal_grid.ui.search.open;
    let body = col()
        .key("term-drawer-body")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .children(away.map(super::terminal::away_notice))
        .children(search_open.then(|| super::terminal::search_bar(s, crate::ds::patterm_kit())))
        .child(body_inner);
    #[cfg(target_os = "android")]
    let body = body.children(
        (s.terminal_controlling && active.is_some() && !search_open)
            .then(|| super::terminal_touch::bar(s, crate::ds::patterm_kit())),
    );

    col()
        .key("terminal-drawer")
        .animated_changes()
        .transition(rune::Transition::offset(0.0, 40.0).combined(rune::Transition::opacity()))
        .transition_motion(crate::motion::SHELF_GLIDE, crate::motion::sheet_exit())
        .enter_in_instant()
        .role("region")
        .label("Terminals")
        .w_full()
        .h(DRAWER_H)
        .min_h(DRAWER_H)
        .fill(c.surface)
        // `TerminalDrawer.vue:4`: `border-t border-white/[0.08]`.
        .border_sides([1.0, 0.0, 0.0, 0.0], Color::WHITE.alpha(0.08))
        .child(header)
        .child(body)
}

/// A 28×28 `rounded-tab` ghost action in the drawer header.
fn drawer_btn(
    key: &'static str,
    glyph: &'static rune::Icon,
    label: &'static str,
    glyph_size: f32,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let c = theme::c();
    row()
        .key(key)
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .w(28.0)
        .h(28.0)
        .radius(r::TAB)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.50))
        .press_fill(c.row_active)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            on_press(st);
        })
        .child(icon(glyph, glyph_size).color(c.text_muted))
}
