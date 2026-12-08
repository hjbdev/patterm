//! Spring-animated popovers and mobile bottom sheets.

use rune::{Color, El, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};

use crate::motion;
use crate::theme::{self, icons};

/// Raised popover container with subtle top-down spring pop-in.
pub fn popover_card(key: impl Into<String>, children: impl IntoIterator<Item = El>) -> El {
    let c = theme::c();
    motion::apply_popover(
        col()
            .key(key.into())
            .w_full()
            .padding(4.0)
            .gap(2.0)
            .radius(9.0)
            .continuous_corners()
            .fill(c.popover)
            .border(1.0, c.border_subtle)
            .children(children),
    )
}

/// Mobile bottom sheet with dimmed backdrop fade and spring slide-up entrance.
pub fn bottom_sheet<S: 'static>(
    key_prefix: &str,
    title: &str,
    bottom_pad: f32,
    on_close: fn(&mut S),
    body_children: impl IntoIterator<Item = El>,
) -> El {
    let c = theme::c();
    let sheet = motion::apply_sheet(
        col()
            .key(format!("{key_prefix}-sheet"))
            .w_full()
            .corners([16.0, 16.0, 0.0, 0.0])
            .continuous_corners()
            .fill(c.popover)
            .border_sides([1.0, 0.0, 0.0, 0.0], c.border_strong)
            .pt(14.0)
            .px(12.0)
            .pb(14.0 + bottom_pad)
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .px(6.0)
                    .center_y()
                    .child(
                        text(title.to_owned())
                            .font(TextStyle::new(16.0, 600.0).lh(22.0))
                            .color(c.primary),
                    )
                    .child(spacer())
                    .child(
                        row()
                            .role("button")
                            .label(format!("Close {title}"))
                            .w(32.0)
                            .h(32.0)
                            .radius(8.0)
                            .center()
                            .hover_fill(c.row_hover)
                            .press_scale(0.94)
                            .on_press(on_close)
                            .child(icon(&icons::CLOSE, 15.0).color(c.text_muted)),
                    ),
            )
            .child(
                col()
                    .key(format!("{key_prefix}-scroll"))
                    .w_full()
                    .min_h(0.0)
                    .max_h(440.0)
                    .gap(4.0)
                    .scroll(ScrollSpec::default())
                    .children(body_children),
            ),
    );

    motion::apply_backdrop(
        col()
            .key(format!("{key_prefix}-overlay"))
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .fill(Color::BLACK.alpha(0.55))
            .child(el().grow(1.0).w_full().on_press(on_close))
            .child(sheet),
    )
}
