//! A touch keyboard needs an editor. Keep composition local until the user sends
//! the line, so corrections and partial composing spans never reach the PTY.
use rune::{Cx, El, TextEdit, col, row, text};
use rune_kit::{Kit, TextInput};

use crate::ds::{self, r, ty};
use crate::net::UploadFile;
use crate::state::AppState;

/// Whether terminals get the bar. A desktop app's touchscreen reports touch only until the mouse
/// next moves, which would resize the terminal back and forth.
pub(super) fn shown(cx: &Cx<AppState>) -> bool {
    cfg!(target_os = "android") || (cfg!(any(target_arch = "wasm32", test)) && cx.touch_controls())
}

pub(super) fn bar(s: &AppState, k: &Kit) -> El {
    let c = ds::c();
    let ui = &s.terminal.ui;
    let subscription = s.terminal_subscribe_seq;
    let mut field = TextInput::new(&ui.line)
        .label("Terminal input")
        .placeholder("Type or paste, then Enter")
        .spellcheck(false)
        .width(None)
        .on_input_paste(|st: &mut AppState, content, _| {
            if st.mcp_intercept_callback_paste(content.text()) {
                return true;
            }
            let files = UploadFile::from_clipboard(content);
            let uploads = !files.is_empty();
            if uploads {
                st.upload_to_terminal(files);
            }
            uploads
        })
        .on_edit(|st: &mut AppState| &mut st.terminal.ui.line)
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
                        let ui = &mut st.terminal.ui;
                        ui.mask_line = !ui.mask_line;
                    }
                    "\r" | "\t" | "" => send(st, action),
                    bytes => st.send_terminal_bytes(bytes),
                }
            })
            .child(text(label).font(ty::ui_control()).color(c.primary).single_line())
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
                row()
                    .gap(4.0)
                    .children(keys.into_iter().map(|(label, action)| button(label, action))),
            ),
        )
}

fn send(st: &mut AppState, suffix: &str) {
    let mut bytes = st.terminal.ui.line.text.clone();
    if bytes.chars().any(char::is_control) {
        return;
    }
    bytes.push_str(suffix);
    st.send_terminal_bytes(&bytes);
    st.terminal.ui.line = TextEdit::new("");
}
