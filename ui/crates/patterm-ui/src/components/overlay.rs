//! Spring-animated popovers and mobile bottom sheets tuned 1:1 to Penpot Page 03.

use std::rc::Rc;

use crate::components::UsageTelemetryHost;
use crate::ds::{self, r, ty};
use rune::{Color, El, ScrollSpec, Tx, col, el, row, text};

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
pub fn bottom_sheet<S: UsageTelemetryHost>(
    key_prefix: &str,
    title: &str,
    bottom_pad: f32,
    on_close: impl Fn(&mut S) + 'static,
    body_children: impl IntoIterator<Item = El>,
) -> El {
    let scroll = col()
        .key(format!("{key_prefix}-scroll"))
        .w_full()
        .min_h(0.0)
        .max_h(440.0)
        .shrink()
        .gap(2.0)
        .scroll(ScrollSpec::default())
        .children(body_children);
    sheet_shell(key_prefix, title, bottom_pad, on_close, scroll, true, 0.65, false)
}

/// A modal bottom sheet whose body controls its own layout (for a pinned search field above a
/// scrolling list, or a listbar that scrolls itself). Dismisses on Escape, the backdrop and Back.
pub fn bottom_sheet_with_body<S: UsageTelemetryHost>(
    key_prefix: &str,
    title: &str,
    bottom_pad: f32,
    on_close: impl Fn(&mut S) + 'static,
    body: El,
) -> El {
    let body = col().w_full().min_h(0.0).shrink().child(body);
    sheet_shell(key_prefix, title, bottom_pad, on_close, body, true, 0.65, false)
}

/// A non-modal bottom drawer that keeps focus where it is (composer `@` and `/` menus).
/// Outside presses and Escape still dismiss it, and it never traps or steals keyboard focus.
/// Its `bottom_pad` sits outside the sheet so the composer beneath stays visible and usable.
pub fn bottom_sheet_passive<S: UsageTelemetryHost>(
    key_prefix: &str,
    title: &str,
    bottom_pad: f32,
    on_close: impl Fn(&mut S) + 'static,
    body: El,
) -> El {
    let body = col().w_full().min_h(0.0).shrink().preserve_focus_on_press(true).child(body);
    sheet_shell(key_prefix, title, bottom_pad, on_close, body, false, 0.35, true)
}

#[allow(clippy::too_many_arguments)]
fn sheet_shell<S: UsageTelemetryHost>(
    key_prefix: &str,
    title: &str,
    bottom_pad: f32,
    on_close: impl Fn(&mut S) + 'static,
    body: El,
    modal: bool,
    backdrop_alpha: f32,
    outer_bottom: bool,
) -> El {
    let c = ds::c();
    let sheet = motion::apply_sheet(
        col()
            .key(format!("{key_prefix}-sheet"))
            .w_full()
            .max_h_full()
            .min_h(0.0)
            .shrink()
            .corners([r::R2XL, r::R2XL, 0.0, 0.0])
            .fill(c.surface)
            .border(1.0, c.border)
            .shadow(12.0, 28.0, Color::BLACK.alpha(0.55))
            .pt(10.0)
            .px(16.0)
            .pb(if outer_bottom {
                14.0
            } else {
                14.0 + bottom_pad
            })
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .center()
                    .py(2.0)
                    .child(el().w(48.0).h(6.0).radius(r::FULL).fill(c.text_muted.alpha(0.40))),
            )
            .child(
                text(title.to_owned())
                    .font(ty::dialog_title())
                    .color(c.primary)
                    .min_w(0.0)
                    .single_line()
                    .truncate(),
            )
            .child(body),
    );

    let close: Rc<dyn Fn(&mut S)> = Rc::new(on_close);
    let sheet = if modal {
        sheet.on_any_press(|s: &mut S, button, press, tx| {
            s.observe_usage_press(button, press, tx);
        })
    } else {
        sheet
    };
    let close_backdrop = close.clone();
    let root = col()
        .key(format!("{key_prefix}-overlay"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .pb(if outer_bottom { bottom_pad } else { 0.0 })
        .role("dialog")
        .label(title.to_owned())
        .fill(Color::BLACK.alpha(backdrop_alpha))
        .child(
            el().key(format!("{key_prefix}-backdrop"))
                .grow(1.0)
                .w_full()
                .on_press(move |st: &mut S| close_backdrop(st)),
        )
        .child(sheet);
    let root = if modal {
        root.modal(false, move |st: &mut S| close(st))
    } else {
        root.on_escape(move |st: &mut S, tx: &mut Tx| {
            tx.instant();
            close(st);
        })
    };
    motion::apply_backdrop(root)
}
