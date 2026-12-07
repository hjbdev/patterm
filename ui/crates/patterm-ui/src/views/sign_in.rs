//! Sign-in gate when the live `patterm-server` requires a password.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Callout, ControlSize, Kit, TextInput};

use crate::state::AppState;

pub fn view(s: &AppState, k: &Kit) -> El {
    let server_label = if s.server_url.is_empty() {
        "Current Origin".to_owned()
    } else {
        s.server_url.clone()
    };

    let card = col()
        .key("sign-in-card")
        .w(380.0)
        .padding(24.0)
        .gap(14.0)
        .radius(12.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_weak)
        .child(
            col()
                .gap(4.0)
                .child(
                    text("Sign in to Patterm")
                        .font(k.ty.body_medium)
                        .color(k.c.text_base),
                )
                .child(
                    text(format!("Server: {server_label}"))
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                ),
        )
        .children(s.auth_error.as_ref().map(|err| {
            Callout::danger()
                .description(err.clone())
                .build(k)
        }))
        .child(
            TextInput::new(&s.password)
                .secure()
                .placeholder("Server password")
                .label("Password")
                .width(None)
                .autofocus()
                .on_edit(|st: &mut AppState| &mut st.password)
                .on_submit(|st: &mut AppState, _| st.submit_sign_in())
                .build(k),
        )
        .child(
            row()
                .gap(8.0)
                .child(
                    Button::new("Sign in")
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Large)
                        .on_press(|st: &mut AppState| st.submit_sign_in())
                        .build(k),
                )
                .child(
                    Button::new("Preview Demo")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Large)
                        .on_press(|st: &mut AppState| st.load_demo_data())
                        .build(k),
                ),
        );

    col()
        .w_full()
        .h_full()
        .fill(k.c.bg_base)
        .center()
        .child(card)
}
