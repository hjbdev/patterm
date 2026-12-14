//! Patterm's intentional motion grammar for Rune.
//!
//! Policy:
//! - Desktop routes and in-page session swaps land immediately (`El::instant_changes` on the
//!   workspace/route container) so unrelated transcripts never ghost-crossfade over each other.
//! - Micro-interactions, active indicators, accordions, popovers, and mobile sheets opt in
//!   explicitly with tuned springs from this module.

use rune::{Anim, Curve, Easing, El, Spring, Transition};

/// Tactile spring for matched active indicators (mode rail bar, segmented pill).
pub const INDICATOR: Spring = Spring::new(0.22, 0.08);

/// Critically-damped glide for expanding/collapsing tool groups & accordions.
pub const ACCORDION: Spring = Spring::new(0.22, 0.0);

/// Smooth critically-damped glide for the upward-opening Background tasks shelf
/// (matching Vue's `IntegratedTaskShelf.vue` 300ms ease-out).
pub const SHELF_GLIDE: Spring = Spring::new(0.26, 0.0);

/// Bottom sheet entrance spring (snappy, slight settle, zero wobble).
pub const SHEET_ENTER: Spring = Spring::new(0.28, 0.04);

/// Popover / dropdown entrance spring.
pub const POPOVER_ENTER: Spring = Spring::new(0.18, 0.04);

/// Crisp hover feedback spring for interactive rows and buttons.
pub const HOVER_ENTER: Spring = Spring::new(0.12, 0.0);
pub const HOVER_EXIT: Spring = Spring::new(0.16, 0.0);

/// Quick opacity fade for sheet backdrops.
pub fn backdrop_enter() -> Anim {
    Curve::tween(0.18, Easing::EASE_OUT).into()
}

pub fn backdrop_exit() -> Anim {
    Curve::tween(0.14, Easing::EASE_IN).into()
}

pub fn sheet_exit() -> Anim {
    Curve::tween(0.16, Easing::EASE_IN).into()
}

pub fn popover_exit() -> Anim {
    Curve::tween(0.11, Easing::EASE_IN).into()
}

/// Move one phone page as a unit. The outgoing page fades quickly so text stays legible.
pub fn phone_page(el: El, backwards: bool, tabs: bool) -> El {
    let (distance, duration) = if tabs { (20.0, 0.18) } else { (48.0, 0.24) };
    let dx = if backwards { -distance } else { distance };
    el.animated_changes()
        .transition(Transition::asymmetric(
            Transition::offset(dx, 0.0).combined(Transition::opacity()),
            Transition::opacity(),
        ))
        .transition_motion(
            Curve::tween(duration, Easing::EASE_OUT),
            Curve::tween(0.10, Easing::EASE_IN),
        )
        .enter_in_instant()
}

/// Apply Patterm's mobile bottom-sheet slide+fade spring transition.
pub fn apply_sheet(el: El) -> El {
    el.animated_changes()
        .transition(Transition::offset(0.0, 220.0).combined(Transition::opacity()))
        .transition_motion(SHEET_ENTER, sheet_exit())
        .enter_in_instant()
}

/// Apply Patterm's modal/sheet backdrop fade transition.
pub fn apply_backdrop(el: El) -> El {
    el.animated_changes()
        .transition(Transition::opacity())
        .transition_motion(backdrop_enter(), backdrop_exit())
        .enter_in_instant()
}

/// Apply Patterm's popover/dropdown entrance and exit.
pub fn apply_popover(el: El) -> El {
    el.animated_changes()
        .transition(Transition::offset(0.0, -6.0).combined(Transition::opacity()))
        .transition_motion(POPOVER_ENTER, popover_exit())
        .enter_in_instant()
}

/// Apply Patterm's accordion glide on collapsible containers (tool groups, tool details).
pub fn apply_accordion(el: El) -> El {
    el.animated_changes().fold_glide(ACCORDION)
}

/// Local changes only. Never apply this to every row in a hydrated transcript.
pub fn reveal(el: El, dy: f32) -> El {
    el.animated_changes()
        .transition(Transition::asymmetric(
            Transition::offset(0.0, dy).combined(Transition::opacity()),
            Transition::opacity(),
        ))
        .transition_motion(Curve::tween(0.16, Easing::EASE_OUT), popover_exit())
        .enter_in_instant()
}

pub fn badge(el: El) -> El {
    el.animated_changes()
        .transition(Transition::scale(0.88).combined(Transition::opacity()))
        .transition_motion(POPOVER_ENTER, popover_exit())
        .enter_in_instant()
}
