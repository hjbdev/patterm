//! Spring-animated popovers and mobile bottom sheets tuned 1:1 to Penpot Page 03.

use rune::{Color, El, ScrollSpec, col, el, row, text};

use crate::ds::{self, r, ty};
use crate::motion;

/// Outside presses close the popover and still reach their original target.
/// When that target is the open trigger, close on down too, so release cannot
/// toggle the newly closed popover back open.
pub fn popover<S: 'static>(
    key: impl Into<String>,
    trigger: El,
    open: bool,
    close: fn(&mut S),
) -> rune_kit::Popover {
    let trigger = if open {
        trigger.on_press(close).press_on_down()
    } else {
        trigger
    };
    rune_kit::Popover::new(key)
        .trigger(trigger)
        .open(open)
        .non_blocking_dismiss(true)
        .on_close(close)
}

/// Raised popover container matching `PopoverContent.vue` (`bg-popover #1C1C1C`,
/// `1px solid #27272A`, `rounded-md` 10.8px, `shadow-md`).
pub fn popover_card(key: impl Into<String>, children: impl IntoIterator<Item = El>) -> El {
    let c = ds::c();
    motion::apply_popover(
        col()
            .key(key.into())
            .w_full()
            .padding(4.0)
            .gap(2.0)
            .radius(r::MD)
            .fill(c.popover)
            .border(1.0, c.border)
            .shadow(4.0, 14.0, Color::BLACK.alpha(0.42))
            .children(children),
    )
}

/// Mobile bottom sheet matching `ResponsiveMenu.vue` & `IntegratedControlDrawer.vue` (Penpot Page 03):
/// - `bg-background` (`#151515`), full `border-border` (`#27272A`), `rounded-t-2xl` (`16px`),
/// - centred `48×6` drag handle (`muted-foreground/40`), `18px / 600` title (no Done button).
pub fn bottom_sheet<S: 'static>(
    key_prefix: &str,
    title: &str,
    bottom_pad: f32,
    on_close: fn(&mut S),
    body_children: impl IntoIterator<Item = El>,
) -> El {
    let c = ds::c();
    let sheet = motion::apply_sheet(
        col()
            .key(format!("{key_prefix}-sheet"))
            .w_full()
            .corners([r::R2XL, r::R2XL, 0.0, 0.0])
            .fill(c.surface)
            .border(1.0, c.border)
            .shadow(12.0, 28.0, Color::BLACK.alpha(0.55))
            .pt(10.0)
            .px(16.0)
            .pb(14.0 + bottom_pad)
            .gap(10.0)
            .child(
                row().w_full().center().py(2.0).child(
                    el().w(48.0)
                        .h(6.0)
                        .radius(r::FULL)
                        .fill(c.text_muted.alpha(0.40)),
                ),
            )
            .child(
                text(title.to_owned())
                    .font(ty::dialog_title())
                    .color(c.primary)
                    .single_line(),
            )
            .child(
                col()
                    .key(format!("{key_prefix}-scroll"))
                    .w_full()
                    .min_h(0.0)
                    .max_h(440.0)
                    .gap(2.0)
                    .scroll(ScrollSpec::default())
                    .children(body_children),
            ),
    );

    motion::apply_backdrop(
        col()
            .key(format!("{key_prefix}-overlay"))
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .fill(Color::BLACK.alpha(0.65))
            .child(el().grow(1.0).w_full().on_press(on_close))
            .child(sheet),
    )
}
