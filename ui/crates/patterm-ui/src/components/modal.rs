//! Reusable, focus-trapped modal dialogs backed by `rune_kit::Dialog`, tuned 1:1 to
//! `DialogContent.vue` & `CloseConfirmDialog.vue` (Penpot Page 03):
//! - `bg-background` (`#151515`), `1px #27272A`, `rounded-lg` (`12.8px`), `p-6` (`24px`),
//! - `18px / 600` title, `14px` muted body, **NO header or footer divider lines**,
//! - `sm:max-w-sm` (`384px`) confirm dialog width, right-aligned Secondary Cancel + CTA.

use rune::{El, ScrollSpec, col, row, spacer, text};
use rune_kit::{Dialog, Kit};

use crate::components::forms;
use crate::ds::{self, sz, ty};
use crate::state::AppState;

/// Focus-trapped, viewport-clamped modal dialog backed by `rune_kit::Dialog`.
///
/// Renders any footer inside the padded body column (with `pt(16.0)`) so there is no
/// horizontal divider rule — matching `DialogContent.vue`.
#[allow(clippy::too_many_arguments)]
pub fn modal_dialog(
    key: impl Into<String>,
    title: impl Into<String>,
    description: Option<String>,
    open: bool,
    width: f32,
    body: El,
    footer: Option<El>,
    on_close: impl Fn(&mut AppState) + Clone + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let mut stack = col()
        .w_full()
        .min_w(0.0)
        .shrink()
        .min_h(0.0)
        .px(24.0)
        .pb(24.0)
        .gap(16.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(body),
        );
    if let Some(f) = footer {
        stack = stack.child(row().w_full().center_y().child(spacer()).child(f));
    }
    let stack = stack.on_any_press(crate::state::telemetry::observe_press);

    let mut dlg = Dialog::new(key, title)
        .open(open)
        .fit()
        .width(width)
        .on_close(on_close)
        .child(stack);
    if let Some(desc) = description {
        dlg = dlg.description(desc);
    }
    dlg.build(k, layer);
}

/// Standard confirmation dialog matching `CloseConfirmDialog.vue` (`384px`, no dividers).
#[allow(clippy::too_many_arguments)]
pub fn confirm_dialog(
    key: impl Into<String>,
    heading: impl Into<String>,
    body: impl Into<String>,
    note: Option<String>,
    confirm_label: impl Into<String>,
    danger: bool,
    open: bool,
    mobile: bool,
    on_cancel: impl Fn(&mut AppState) + Clone + 'static,
    on_confirm: impl Fn(&mut AppState) + 'static,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let c = ds::c();
    let cancel_for_btn = on_cancel.clone();
    let content = col()
        .w_full()
        .gap(8.0)
        .child(
            text(body.into())
                .font(ty::body())
                .color(c.text_muted)
                .wrap(),
        )
        .children(note.map(|n| {
            text(n)
                .font(ty::caption())
                .color(c.text_muted_80)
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
        if mobile { 356.0 } else { sz::CONFIRM_DIALOG_W },
        content,
        Some(footer),
        on_cancel,
        k,
        layer,
    );
}
