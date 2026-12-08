//! Shared list section headers, subtitles, and empty states.

use rune::{El, TextStyle, col, text};

use crate::state::SessionEntry;
use crate::theme;

/// Muted uppercase/small section header used inside sidebars and lists.
pub fn section_label(label: &str) -> El {
    let c = theme::c();
    text(label)
        .px(8.0)
        .pb(2.0)
        .font(TextStyle::new(12.0, 500.0).lh(16.0))
        .color(c.text_faint)
        .single_line()
}

/// Centered empty or loading notice inside a pane.
pub fn empty_state(
    key: impl Into<String>,
    title: impl Into<String>,
    subtitle: Option<String>,
    is_error: bool,
) -> El {
    let c = theme::c();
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
                .font(TextStyle::new(14.5, 500.0).lh(20.0))
                .color(if is_error { c.danger } else { c.primary })
                .wrap(),
        )
        .children(subtitle.map(|sub| {
            text(sub)
                .font(TextStyle::new(13.0, 400.0).lh(18.0))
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
