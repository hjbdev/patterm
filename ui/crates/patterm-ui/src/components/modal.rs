//! Reusable, focus-trapped modal dialogs backed by `rune_kit::Dialog`.
//!
//! Every dialog mounts into the root overlay `layer` (`rune_kit::root`) so it traps Tab focus,
//! dismisses on Escape and outside press, restores focus to the triggering element on close,
//! clamps its height to the viewport, and scrolls overflowing bodies cleanly.

use rune::{El, ScrollSpec, TextStyle, col, row, text};
use rune_kit::{Dialog, Kit};

use crate::components::forms;
use crate::theme;

/// Focus-trapped, viewport-clamped modal dialog backed by `rune_kit::Dialog`.
#[allow(clippy::too_many_arguments)]
pub fn modal_dialog<S: 'static>(
    key: impl Into<String>,
    title: impl Into<String>,
    description: Option<String>,
    open: bool,
    width: f32,
    body: El,
    footer: Option<El>,
    on_close: impl Fn(&mut S) + Clone + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let mut dlg = Dialog::new(key, title)
        .open(open)
        .fit()
        .width(width)
        .on_close(on_close)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .shrink()
                .min_h(0.0)
                .px(16.0)
                .pb(14.0)
                .scroll(ScrollSpec::default())
                .child(body),
        );
    if let Some(desc) = description {
        dlg = dlg.description(desc);
    }
    if let Some(f) = footer {
        dlg = dlg.footer(f);
    }
    dlg.build(k, layer);
}

/// Standard confirmation modal dialog with Cancel + primary/danger confirm action.
#[allow(clippy::too_many_arguments)]
pub fn confirm_dialog<S: 'static>(
    key: impl Into<String>,
    heading: impl Into<String>,
    body: impl Into<String>,
    note: Option<String>,
    confirm_label: impl Into<String>,
    danger: bool,
    open: bool,
    mobile: bool,
    on_cancel: impl Fn(&mut S) + Clone + 'static,
    on_confirm: impl Fn(&mut S) + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let c = theme::c();
    let cancel_for_btn = on_cancel.clone();
    let content = col()
        .w_full()
        .gap(8.0)
        .child(
            text(body.into())
                .font(TextStyle::new(13.0, 400.0).lh(18.0))
                .color(c.text_muted)
                .wrap(),
        )
        .children(note.map(|n| {
            text(n)
                .font(TextStyle::new(11.5, 440.0).lh(15.0))
                .color(c.text_faint)
                .wrap()
        }));

    let confirm_btn = if danger {
        forms::danger_button(confirm_label, false, on_confirm, k)
    } else {
        forms::primary_button(confirm_label, false, on_confirm, k)
    };

    let footer = row()
        .gap(8.0)
        .center_y()
        .child(forms::secondary_button("Cancel", false, cancel_for_btn, k))
        .child(confirm_btn);

    modal_dialog(
        key,
        heading,
        None,
        open,
        if mobile { 356.0 } else { 420.0 },
        content,
        Some(footer),
        on_cancel,
        k,
        layer,
    );
}
