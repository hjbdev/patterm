//! Sign-in gate when the live `patterm-server` requires a password.

use rune::{El, TextStyle, col, row, text};
use rune_kit::{Button, ButtonVariant, Callout, ControlSize, Kit, TextInput};

use crate::state::AppState;
use crate::theme;

pub fn view(s: &AppState, k: &Kit) -> El {
    let c = theme::c();
    let server_label = if s.server_url.is_empty() {
        "Current Origin".to_owned()
    } else {
        s.server_url.clone()
    };

    let card = col()
        .key("sign-in-card")
        .w_full()
        .max_w(380.0)
        .padding(24.0)
        .gap(16.0)
        .radius(14.0)
        .continuous_corners()
        .fill(c.surface)
        .border(1.0, c.border_shell)
        .shadow(4.0, 20.0, rune::Color::BLACK.alpha(0.5))
        .child(
            col()
                .gap(4.0)
                .child(
                    text("Sign in to Patterm")
                        .font(TextStyle::new(16.0, 600.0).lh(22.0))
                        .color(c.primary),
                )
                .child(
                    text(format!("Server: {server_label}"))
                        .font(TextStyle::new(12.5, 400.0).lh(17.0))
                        .color(c.text_muted),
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
        .padding(16.0)
        .fill(c.frame)
        .center()
        .child(card)
}
