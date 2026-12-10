//! Bottom terminal drawer docked inside the desktop workspace card (`TerminalDrawer.vue`):
//! a `h-9` tab strip of the project's processes with `+`, pop-out and hide actions, over the
//! GPU terminal surface.

use rune::{Color, El, KeyEvent, col, el, icon, row, text};

use crate::ds::{r, ty};
use crate::state::AppState;
use crate::terminal::{TERM_SLOT, cell_metrics_pt};
use crate::theme::{self, icons};

/// The drawer's height (`terminalDrawer.height` default).
pub const DRAWER_H: f32 = 260.0;

pub fn view(s: &AppState) -> El {
    let c = theme::c();
    let procs = s.project_processes();
    let active_pty = s.selected_pty_id.as_deref();
    let active = procs
        .iter()
        .find(|p| active_pty == Some(p.pty_process_id.as_str()))
        .copied();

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
            row()
                .key(format!("term-drawer-tab-{}", p.id))
                .hover_group()
                .role("tab")
                .label(p.name.clone())
                .focusable(true)
                .h(28.0)
                .max_w(224.0)
                .min_w(0.0)
                .pl(8.0)
                .pr(4.0)
                .gap(6.0)
                .radius(r::TAB)
                .center_y()
                .fill(if selected { c.primary.alpha(0.10) } else { Color::TRANSPARENT })
                .hover_fill(if selected { c.primary.alpha(0.10) } else { c.muted.alpha(0.50) })
                .on_press_tx(move |st: &mut AppState, tx| {
                    tx.instant();
                    st.select_drawer_pty(&pty);
                })
                .child(theme::status_dot(p.activity.as_str()))
                .child(
                    text(p.name.clone())
                        .font(ty::caption_medium())
                        .color(if selected { c.primary } else { c.text_muted })
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    row()
                        .key(format!("term-drawer-close-{}", p.id))
                        .role("button")
                        .label(format!("Close {}", p.name))
                        .help("Close terminal")
                        .focusable(true)
                        .w(20.0)
                        .h(20.0)
                        .radius(r::BASE)
                        .center()
                        .group_opacity(if selected { 0.7 } else { 0.0 }, 1.0)
                        .fill(Color::TRANSPARENT)
                        .hover_fill(c.chip_hover)
                        .on_press(move |st: &mut AppState| st.ask_close_process(&close_id))
                        .child(icon(&icons::CLOSE, 12.0).color(c.text_muted)),
                )
        }))
        .child(drawer_btn("term-drawer-new", &icons::PLUS, "New terminal", |st| {
            st.spawn_drawer_terminal();
        }));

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
            drawer_btn(
                "term-drawer-popout",
                &icons::ARROW_UP_RIGHT,
                "Open terminal full page",
                |st| st.pop_out_drawer_terminal(),
            )
        }))
        .child(drawer_btn(
            "term-drawer-hide",
            &icons::CHEVRON_DOWN,
            "Hide terminals",
            |st| st.shell.terminal_drawer_open = false,
        ));

    let body = if active.is_some() {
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
            .on_layout(|st: &mut AppState, rect| {
                let (cw, ch) = cell_metrics_pt(13.0);
                let cols = ((rect[2] - 20.0) / cw).floor().max(10.0) as u16;
                let rows = ((rect[3] - 16.0) / ch).floor().max(4.0) as u16;
                st.update_terminal_layout(cols, rows);
            })
            .on_key(|st: &mut AppState, ev: &KeyEvent, _| {
                match super::terminal::encode_key_to_vt(ev) {
                    Some(seq) => {
                        st.send_terminal_bytes(&seq);
                        true
                    }
                    None => false,
                }
            })
    } else {
        col()
            .key("term-drawer-empty")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .center()
            .child(
                text("No terminals running in this view.")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .single_line(),
            )
    };

    col()
        .key("terminal-drawer")
        .role("region")
        .label("Terminals")
        .w_full()
        .h(DRAWER_H)
        .min_h(DRAWER_H)
        .fill(c.surface)
        .border_sides([1.0, 0.0, 0.0, 0.0], c.border_shell)
        .child(header)
        .child(body)
}

/// A 28×28 `rounded-tab` ghost action in the drawer header.
fn drawer_btn(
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
        .help(label)
        .focusable(true)
        .w(28.0)
        .h(28.0)
        .radius(r::TAB)
        .center()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.50))
        .press_fill(c.row_active)
        .on_press(on_press)
        .child(icon(glyph, 14.0).color(c.text_muted))
}
