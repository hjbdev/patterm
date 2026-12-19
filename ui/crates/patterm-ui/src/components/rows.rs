//! Shared list section headers and empty states tuned to `ds::ty`.

use rune::{El, col, text};

use crate::ds::{self, ty};

/// Centered empty or loading notice inside a pane (`EmptyState.vue`).
pub fn empty_state(
    key: impl Into<String>,
    title: impl Into<String>,
    subtitle: Option<String>,
    is_error: bool,
) -> El {
    let c = ds::c();
    col()
        .key(key.into())
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .center()
        .padding(24.0)
        .gap(6.0)
        .child(
            text(title.into())
                .font(ty::ui_control())
                .color(if is_error { c.danger } else { c.primary })
                .wrap(),
        )
        .children(subtitle.map(|sub| text(sub).font(ty::tool_row()).color(c.text_muted).wrap()))
}
