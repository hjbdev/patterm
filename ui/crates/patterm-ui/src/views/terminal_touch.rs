//! Android's IME needs an editor. Keep composition local until the user sends
//! the line, so corrections and partial composing spans never reach the PTY.
use rune::{El, TextEdit, col, row, text};
use rune_kit::{Kit, TextInput};

use crate::ds::{r, ty};
use crate::state::AppState;
use crate::theme;

pub(super) fn bar(s: &AppState, k: &Kit) -> El {
    let c = theme::c();
    let ui = &s.terminal_grid.ui;
    let subscription = s.terminal_subscribe_seq;
    let mut field = TextInput::new(&ui.line)
        .label("Terminal input")
        .placeholder("Type or paste, then Enter")
        .spellcheck(false)
        .width(None)
        .on_input_paste(|st: &mut AppState, content, _| {
            st.mcp_intercept_callback_paste(content.text())
        })
        .on_edit(|st: &mut AppState| &mut st.terminal_grid.ui.line)
        .on_submit(move |st: &mut AppState, _| {
            if st.terminal_controlling && st.terminal_subscribe_seq == subscription {
                send(st, "\r");
            }
        });
    if ui.mask_line {
        field = field.secure();
    }
    let button = move |label: &'static str, action: &'static str| {
        row()
            .key(format!("pty-touch-{label}"))
            .role("button")
            .label(label)
            .h(40.0)
            .min_w(42.0)
            .px(9.0)
            .radius(r::MD)
            .fill(c.muted.alpha(0.5))
            .center()
            .on_press(move |st: &mut AppState| {
                if !st.terminal_controlling || st.terminal_subscribe_seq != subscription {
                    return;
                }
                match action {
                    "older" => {
                        st.send_terminal_scroll(-8);
                    }
                    "newer" => {
                        st.send_terminal_scroll(8);
                    }
                    "mask" => {
                        let ui = &mut st.terminal_grid.ui;
                        ui.mask_line = !ui.mask_line;
                    }
                    "\r" | "\t" | "" => send(st, action),
                    bytes => st.send_terminal_bytes(bytes),
                }
            })
            .child(
                text(label)
                    .font(ty::ui_control())
                    .color(c.primary)
                    .single_line(),
            )
    };
    let keys = [
        ("Esc", "\x1b"),
        ("Tab", "\t"),
        ("Ctrl+C", "\x03"),
        ("←", "\x1b[D"),
        ("↑", "\x1b[A"),
        ("↓", "\x1b[B"),
        ("→", "\x1b[C"),
        ("⌫", "\x7f"),
        ("PgUp", "older"),
        ("PgDn", "newer"),
        ("Ctrl+D", "\x04"),
        (if ui.mask_line { "Show" } else { "Hide" }, "mask"),
    ];
    col()
        .key("terminal-touch")
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .py(4.0)
        .gap(4.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .center_y()
                .child(col().grow(1.0).min_w(0.0).child(field.build(k)))
                .child(button("Send", ""))
                .child(button("Enter", "\r")),
        )
        .child(
            col().w_full().min_w(0.0).scroll_x().child(
                row().gap(4.0).children(
                    keys.into_iter()
                        .map(|(label, action)| button(label, action)),
                ),
            ),
        )
}

fn send(st: &mut AppState, suffix: &str) {
    let mut bytes = st.terminal_grid.ui.line.text.clone();
    if bytes.chars().any(char::is_control) {
        return;
    }
    bytes.push_str(suffix);
    st.send_terminal_bytes(&bytes);
    st.terminal_grid.ui.line = TextEdit::new("");
}
