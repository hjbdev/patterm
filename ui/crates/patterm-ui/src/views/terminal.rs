//! Live GPU-composited terminal view backed by `TERM_SLOT` and v3 binary PTY frames.

use rune::{El, Key, KeyEvent, TextStyle, col, el, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};

use crate::state::AppState;
use crate::terminal::{TERM_SLOT, cell_metrics_pt};
use crate::theme::{self, icons};

pub fn view(s: &AppState, k: &Kit, mobile: bool) -> El {
    let c = theme::c();
    let active_pty = s.selected_pty_id.as_deref();

    let mut header = row()
        .key("term-header")
        .w_full()
        .min_w(0.0)
        .px(if mobile { 8.0 } else { 16.0 })
        .py(8.0)
        .gap(8.0)
        .center_y()
        .fill(c.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell);

    if mobile {
        header = header.child(super::mobile_back_btn());
    }

    let pty_chips = row().gap(4.0).min_w(0.0).center_y().children(
        s.processes
            .iter()
            .filter(|p| {
                s.selected_project_id
                    .as_deref()
                    .is_none_or(|pid| p.project_id == pid)
            })
            .take(if mobile { 3 } else { 6 })
            .map(|p| {
                let selected = active_pty == Some(p.pty_process_id.as_str());
                let pty_id = p.pty_process_id.clone();
                theme::context_chip(&icons::TERMINAL, p.name.clone(), selected, move |st: &mut AppState| {
                    st.select_pty(&pty_id);
                })
            }),
    );

    let ctrl_badge = if s.terminal_controlling {
        Badge::new("controlling")
            .variant(BadgeVariant::Success)
            .build(k)
    } else {
        Badge::new("read-only")
            .variant(BadgeVariant::Warning)
            .build(k)
    };

    header = header
        .child(pty_chips)
        .child(spacer())
        .children((!mobile).then(|| {
            text(format!(
                "{}x{}",
                s.terminal_grid.cols, s.terminal_grid.rows
            ))
            .font(TextStyle::new(12.0, 440.0).mono().lh(16.0))
            .color(c.text_muted)
            .single_line()
        }))
        .child(ctrl_badge)
        .children((!s.terminal_controlling).then(|| {
            Button::new("Take control")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press(|st: &mut AppState| st.claim_terminal_control())
                .build(k)
        }));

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
        .on_layout(|st: &mut AppState, rect| {
            let (cw, ch) = cell_metrics_pt(13.0);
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
        .child(canvas_frame)
}

fn encode_key_to_vt(ev: &KeyEvent) -> Option<String> {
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
