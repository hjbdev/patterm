//! Reusable Patterm UI primitives shared across desktop and mobile views.

pub mod chips;
pub mod forms;
pub mod modal;
pub mod notifications;
pub mod overlay;
pub mod rows;
pub mod select;
pub mod status;
pub mod transcript;

pub use chips::{
    context_chip, diff_seg_groove, icon_button, mobile_back_button, seg_button, status_dot,
};
pub use modal::{confirm_dialog, modal_dialog};
pub use notifications::{
    bell_button, desktop_panel as notification_panel, list_header as notification_list_header,
    tray_items, tray_items_prefixed, tray_list as notification_list,
    tray_sentinel as notification_sentinel,
};
pub use overlay::{
    bottom_sheet, bottom_sheet_passive, bottom_sheet_with_body, popover_card,
};
pub use rows::{empty_state, section_label, session_subtitle};
pub use select::{
    SEARCH_SELECT_MAX_H, choice_sheet, host_picker, host_picker_mobile, inline_select,
    inline_select_mobile, inline_trigger, mention_popup, mention_popup_mobile, searchable_select,
    searchable_select_mobile,
};
pub use status::{
    avatar_tile, host_badge, initials, next_waiting_pill, project_logo, snooze_indicator,
    status_label_pill, unread_badge, unread_dot, waiting_chip,
};
