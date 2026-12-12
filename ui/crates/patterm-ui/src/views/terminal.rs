//! Live GPU-composited terminal view backed by `TERM_SLOT` and v3 binary PTY frames.

use rune::{El, Key, KeyEvent, col, el, icon, row, spacer, text};
use rune_kit::Kit;

use crate::components::forms;
use crate::ds::{r, sz, ty};
use crate::state::AppState;
use crate::terminal::{TERM_SLOT, cell_metrics_pt};
use crate::theme::{self, icons};

pub fn view(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let active_pty = s.selected_pty_id.as_deref();
    let active_proc = s
        .processes
        .iter()
        .find(|p| active_pty == Some(p.pty_process_id.as_str()));

    // Vue `TerminalPage.vue:37-40` & Penpot Page 04: `h-9` (36px), `border-b white/[0.06]`,
    // RowStatus + `14/500` name + right ghost `h-7` (28px) action buttons with 14px icons.
    let mut header = row()
        .key("term-header")
        .w_full()
        .min_w(0.0)
        .h(if mobile { 44.0 } else { sz::TERMINAL_HEADER_H })
        .px(if mobile { 8.0 } else { 14.0 })
        .gap(8.0)
        .center_y()
        .fill(c.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell);

    if mobile {
        header = header.child(super::mobile_back_btn());
    }

    if let Some(proc_item) = active_proc {
        header = header
            .child(theme::status_dot("idle"))
            .child(
                text(proc_item.name.clone())
                    .font(ty::ui_control())
                    .color(c.primary)
                    .shrink()
                    .truncate(),
            );
    }

    let proj_procs: Vec<_> = s
        .processes
        .iter()
        .filter(|p| {
            s.selected_project_id
                .as_deref()
                .is_none_or(|pid| p.project_id == pid)
        })
        .take(if mobile { 2 } else { 5 })
        .collect();
    if proj_procs.len() > 1 {
        let pty_chips = row().gap(4.0).min_w(0.0).center_y().children(
            proj_procs.into_iter().map(|p| {
                let selected = active_pty == Some(p.pty_process_id.as_str());
                let pty_id = p.pty_process_id.clone();
                row()
                    .key(format!("term-tab-{}", p.id))
                    .role("tab")
                    .label(p.name.clone())
                    .focusable(true)
                    .h(24.0)
                    .px(8.0)
                    .radius(r::TAB)
                    .center_y()
                    .fill(if selected {
                        c.row_active
                    } else {
                        rune::Color::TRANSPARENT
                    })
                    .hover_fill(if selected { c.row_active } else { c.row_hover })
                    .on_press(move |st: &mut AppState| st.select_pty(&pty_id))
                    .child(
                        text(p.name.clone())
                            .font(ty::caption_medium())
                            .color(if selected { c.primary } else { c.text_muted })
                            .single_line(),
                    )
            }),
        );
        header = header.child(pty_chips);
    }

    header = header.child(spacer()).children((!mobile).then(|| {
        text(format!(
            "{}×{}",
            s.terminal_grid.cols, s.terminal_grid.rows
        ))
        .font(ty::mono_xs())
        .color(c.text_muted)
        .single_line()
    }));

    if let Some(proc_item) = active_proc {
        let close_id = proc_item.id.clone();
        header = header.child(
            row()
                .key("term-close-btn")
                .role("button")
                .label("Close terminal")
                .focusable(true)
                .h(28.0)
                .px(8.0)
                .gap(5.0)
                .radius(r::MD)
                .center_y()
                .hover_fill(c.row_hover)
                .press_fill(c.row_active)
                .on_press(move |st: &mut AppState| st.ask_close_process(&close_id))
                .child(icon(&icons::CLOSE, 14.0).color(c.text_muted))
                .child(
                    text("Close")
                        .font(ty::caption_medium())
                        .color(c.text_soft)
                        .single_line(),
                ),
        );
    }

    // Vue browser-only shared terminal banner (Penpot Page 05).
    let shared_banner = (!s.terminal_controlling).then(|| {
        row()
            .key("term-shared-banner")
            .w_full()
            .px(14.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .fill(c.muted.alpha(0.40))
            .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
            .child(
                text("Viewing shared terminal — another window has control.")
                    .font(ty::caption())
                    .color(c.text_muted)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .child(forms::xs_secondary_button(
                "Take control",
                false,
                |st: &mut AppState| st.claim_terminal_control(),
                k,
            ))
    });

    let canvas = el()
        .key("term-canvas")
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
            let (cw, ch) = cell_metrics_pt(st.terminal_size(mobile));
            let cols = ((rect[2] - 20.0) / cw).floor().max(10.0) as u16;
            let rows = ((rect[3] - 16.0) / ch).floor().max(4.0) as u16;
            st.update_terminal_layout(cols, rows);
        })
        .on_key(|st: &mut AppState, ev: &KeyEvent, _| {
            if let Some(seq) = encode_key_to_vt(ev) {
                st.send_terminal_bytes(&seq);
                true
            } else {
                false
            }
        });

    let canvas_frame = col()
        .key("term-frame")
        .max_w(if s.settings.appearance.terminal_container {
            960.0
        } else {
            f32::MAX
        })
        .self_center()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .fill(c.surface)
        .child(canvas);

    col()
        .key("term-pane")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(c.surface)
        .child(header)
        .children(shared_banner)
        .child(canvas_frame)
}

pub(crate) fn encode_key_to_vt(ev: &KeyEvent) -> Option<String> {
    if ev.mods.cmd {
        return None;
    }
    if ev.mods.ctrl {
        if let Key::Text(t) = &ev.key {
            let mut chars = t.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                let lower = c.to_ascii_lowercase();
                if lower.is_ascii_lowercase() {
                    let ctrl_byte = (lower as u8 - b'a' + 1) as char;
                    return Some(ctrl_byte.to_string());
                }
            }
        }
    }
    match &ev.key {
        Key::Text(t) => Some(t.clone()),
        Key::Enter => Some("\r".to_owned()),
        Key::Backspace => Some("\x7f".to_owned()),
        Key::Tab => Some(if ev.mods.shift { "\x1b[Z" } else { "\t" }.to_owned()),
        Key::Escape => Some("\x1b".to_owned()),
        Key::Up => Some("\x1b[A".to_owned()),
        Key::Down => Some("\x1b[B".to_owned()),
        Key::Right => Some("\x1b[C".to_owned()),
        Key::Left => Some("\x1b[D".to_owned()),
        Key::Home => Some("\x1b[H".to_owned()),
        Key::End => Some("\x1b[F".to_owned()),
        Key::Delete => Some("\x1b[3~".to_owned()),
        Key::PageUp => Some("\x1b[5~".to_owned()),
        Key::PageDown => Some("\x1b[6~".to_owned()),
        _ => None,
    }
}
