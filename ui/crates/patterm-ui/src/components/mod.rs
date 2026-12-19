//! Reusable Patterm UI primitives shared across desktop and mobile views.
//!
//! Nothing here knows about `crate::state` or `crate::views`. A piece that reads app state, such
//! as the project logo or the notification tray, belongs in `views/`.

use rune::{PointerButton, PointerEvent, Tx};

pub mod chips;
pub mod forms;
pub mod modal;
pub mod overlay;
pub mod rows;
pub mod select;
pub mod status;

pub use chips::{
    context_chip, diff_seg_groove, icon_button, seg_button, status_dot, touch_icon_button,
};
pub use modal::{confirm_dialog, modal_dialog};
pub use overlay::{bottom_sheet, bottom_sheet_passive, bottom_sheet_with_body, popover_card};
pub use rows::empty_state;
pub use select::{
    SEARCH_SELECT_MAX_H, choice_sheet, inline_select, inline_trigger, mention_popup,
    mention_popup_mobile, searchable_select,
};
pub use status::{
    avatar_tile, error_banner, error_line, host_badge, initials, snooze_indicator,
    status_label_pill,
};

/// A state whose overlays report pointer presses to usage telemetry.
pub trait UsageTelemetryHost: 'static {
    fn observe_usage_press(&mut self, button: PointerButton, press: PointerEvent, tx: &mut Tx);
}
