//! Status dots, context chips, segmented pills, and icon buttons.

use rune::{El, Icon, TextStyle, col, el, icon, row, text};

use crate::state::AppState;
use crate::theme::{self, icons};

/// Activity indicator matching Patterm's status column.
pub fn status_dot(activity: &str) -> El {
    let p = theme::c();
    let dot = match activity {
        "working" | "thinking" => el().w(8.0).h(8.0).radius(4.0).fill(p.success),
        "permission" | "question" => el().w(8.0).h(8.0).radius(4.0).fill(p.warning),
        "error" => el().w(8.0).h(8.0).radius(4.0).fill(p.danger),
        _ => el()
            .w(8.0)
            .h(8.0)
            .radius(4.0)
            .border(1.5, p.text_muted.alpha(0.55)),
    };
    col().w(14.0).h(14.0).center().child(dot)
}

/// Translucent context header chip matching `CHIP` in `resources/js/Components/session-context/rowAction.ts`.
pub fn context_chip<S: 'static>(
    glyph: &'static Icon,
    label: impl Into<String>,
    active: bool,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let p = theme::c();
    let label = label.into();
    let rest_fill = if active { p.chip_active } else { p.chip_bg };
    let mut chip = row()
        .role("button")
        .label(label.clone())
        .h(30.0)
        .px(10.0)
        .gap(6.0)
        .radius(7.0)
        .continuous_corners()
        .center_y()
        .fill(rest_fill)
        .hover_fill(if active { p.chip_active } else { p.chip_hover })
        .press_fill(p.chip_active)
        .press_scale(0.97)
        .on_press(on_press)
        .child(icon(glyph, 13.5).color(if active { p.primary } else { p.text_muted }))
        .child(
            text(label)
                .font(TextStyle::new(13.0, 440.0).lh(16.0))
                .color(if active { p.primary } else { p.text_soft })
                .single_line(),
        );
    if active {
        chip = chip.border(1.0, p.border_strong);
    }
    chip
}

/// Compact segmented toggle button (used for diff scope/mode, filter bars, etc.).
pub fn seg_button<S: 'static>(
    label: impl Into<String>,
    active: bool,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let c = theme::c();
    let label = label.into();
    row()
        .role("button")
        .label(label.clone())
        .h(28.0)
        .px(10.0)
        .radius(7.0)
        .continuous_corners()
        .center()
        .fill(if active { c.chip_active } else { c.chip_bg })
        .hover_fill(c.chip_hover)
        .press_fill(c.chip_active)
        .press_scale(0.97)
        .on_press(on_press)
        .child(
            text(label)
                .font(TextStyle::new(12.5, if active { 540.0 } else { 440.0 }).lh(16.0))
                .color(if active { c.primary } else { c.text_soft })
                .single_line(),
        )
}

/// Square icon button with crisp hover fill and subtle press scale.
pub fn icon_button<S: 'static>(
    key: impl Into<String>,
    glyph: &'static Icon,
    label: impl Into<String>,
    size: f32,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let c = theme::c();
    row()
        .key(key.into())
        .role("button")
        .label(label.into())
        .w(size)
        .h(size)
        .radius(9.0)
        .continuous_corners()
        .center()
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .press_scale(0.95)
        .on_press(on_press)
        .child(icon(glyph, 16.0).color(c.text_soft))
}

/// Shared back button (`<-` to Phone Home list) matching `PhoneBackButton.vue`.
pub fn mobile_back_button() -> El {
    let c = theme::c();
    row()
        .key("mobile-back-btn")
        .role("button")
        .label("Back to agents")
        .w(38.0)
        .h(38.0)
        .radius(9.0)
        .continuous_corners()
        .center()
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .press_scale(0.95)
        .on_press_tx(|st: &mut AppState, tx| {
            tx.instant();
            st.open_mobile_home();
        })
        .child(icon(&icons::ARROW_LEFT, 18.0).color(c.text_soft))
}
