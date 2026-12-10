//! Shared list section headers, subtitles, and empty states tuned to `ds::ty`.

use rune::{El, col, text};

use crate::ds::{self, ty};
use crate::state::SessionEntry;

/// Section header inside sidebars and lists (`12.5px / 500` muted).
pub fn section_label(label: &str) -> El {
    let c = ds::c();
    text(label)
        .px(8.0)
        .pb(2.0)
        .font(ty::compact_125())
        .color(c.text_muted)
        .single_line()
}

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
        .children(subtitle.map(|sub| {
            text(sub)
                .font(ty::tool_row())
                .color(c.text_muted)
                .wrap()
        }))
}

/// Format `"harness · model · host"` consistently across desktop sidebar and phone home list.
pub fn session_subtitle(sess: &SessionEntry) -> String {
    let mut sub = sess.harness.clone();
    if let Some(model) = &sess.model {
        sub.push_str(" · ");
        sub.push_str(model);
    }
    if let Some(host) = &sess.host {
        sub.push_str(" · ");
        sub.push_str(host);
    }
    sub
}
