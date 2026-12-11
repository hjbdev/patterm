//! Notification bell, desktop tray popover (`380px`, single-row header, `divide-border/40`),
//! and shared tray list matching `NotificationTray.vue` & `NotificationHistory.vue` (Penpot Page 03).

use rune::{Color, El, ScrollSpec, col, el, icon, row, spacer, text};

use crate::ds::{self, icons, r, sz, ty};
use crate::state::{AppState, shell::NotificationItem};

use super::overlay::popover_card;
use super::status::host_badge;

fn badge_fill(s: &AppState) -> Color {
    let c = ds::c();
    if s.shell.highest_urgency() == Some(patterm_protocol::notifications::NotificationUrgency::High)
    {
        c.amber_badge
    } else {
        c.primary
    }
}

/// Mode rail notification bell (`36×36`, `r=12`) with `14px` badge inset `right-1 top-1`.
pub fn bell_button(s: &AppState) -> El {
    let c = ds::c();
    let count = s.shell.unread_total();
    let open = s.shell.notification_tray_open;
    row()
        .key("rail-bell")
        .role("button")
        .focusable(true)
        .label(if count > 0 {
            format!("Notifications, {count} unread")
        } else {
            "Notifications".to_owned()
        })
        .help("Notifications")
        .w(36.0)
        .h(36.0)
        .radius(r::XL)
        .center()
        .fill(if open { c.rail_active } else { Color::TRANSPARENT })
        .hover_fill(if open { c.rail_active } else { c.chip_bg })
        .press_fill(if open { c.rail_active } else { c.chip_hover })
        .on_press_tx(|st: &mut AppState, tx| {
            tx.instant();
            st.shell.notification_tray_open = !st.shell.notification_tray_open;
        })
        .child(icon(&icons::BELL, 18.0).color(if open { c.primary } else { c.text_muted }))
        .children((count > 0).then(|| {
            row()
                .key("rail-bell-badge")
                .pin(None, Some(4.0), Some(4.0), None)
                .h(14.0)
                .min_w(14.0)
                .px(3.0)
                .radius(r::FULL)
                .center()
                .fill(badge_fill(s))
                .child(
                    text(if count > 9 {
                        "9+".to_owned()
                    } else {
                        count.to_string()
                    })
                    .font(ty::badge_9())
                    .color(c.surface)
                    .single_line(),
                )
        }))
}

fn item_row(item: &NotificationItem, compact: bool, prefix: &str, with_top_divider: bool) -> El {
    let c = ds::c();
    let read = item.read;
    let id = item.id.clone();
    let process_id = item.process_id.clone();
    let title = item.title.clone();
    let body = item.body.clone();
    let host = item.host.clone();
    let urgency = item.urgency;
    let when = item.created_at.clone();

    let kind_icon = if urgency == patterm_protocol::notifications::NotificationUrgency::High {
        icon(&icons::QUESTION_MARK, 15.0).color(c.warning)
    } else {
        icon(&icons::CHECK, 15.0).color(c.success)
    };

    let mut r_el = row()
        .key(format!("{prefix}-{}", item.id))
        .role("button")
        .focusable(true)
        .label(title.clone())
        .w_full()
        .px(12.0)
        .py(if compact { 8.0 } else { 10.0 })
        .gap(10.0)
        .items_start()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            st.read_notification(&id);
            st.open_notification_target(process_id.as_deref());
        })
        .child(col().pt(2.0).child(kind_icon))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(title)
                                .font(if read { ty::caption() } else { ty::compact() })
                                .color(if read { c.text_soft } else { c.primary })
                                .min_w(0.0)
                                .truncate(),
                        )
                        .children(host.map(|h| host_badge(&h)))
                        .child(
                            text(when)
                                .font(ty::micro())
                                .color(c.text_muted)
                                .single_line(),
                        ),
                )
                .child(
                    text(body)
                        .font(ty::phone_tab(false))
                        .color(c.text_muted)
                        .wrap(),
                ),
        )
        .children((!read).then(|| {
            col().pt(5.0).child(
                el().w(6.0).h(6.0).radius(3.0).fill(
                    if urgency == patterm_protocol::notifications::NotificationUrgency::High {
                        c.amber_badge
                    } else {
                        c.primary
                    },
                ),
            )
        }));

    if with_top_divider {
        r_el = r_el.border_sides([1.0, 0.0, 0.0, 0.0], c.border_40);
    }
    r_el
}

/// Shared tray rows for the desktop panel and the mobile sheet.
pub fn tray_items(s: &AppState, compact: bool) -> Vec<El> {
    tray_items_prefixed(s, compact, "notif")
}

/// Tray rows with a key prefix, so two copies mounted at once never share keys.
pub fn tray_items_prefixed(s: &AppState, compact: bool, prefix: &str) -> Vec<El> {
    if s.shell.notifications.is_empty() {
        let c = ds::c();
        return vec![
            col()
                .w_full()
                .py(24.0)
                .center()
                .gap(4.0)
                .child(
                    text("No notifications")
                        .font(ty::ui_control())
                        .color(c.text_soft),
                )
                .child(
                    text("Agent requests and failures land here.")
                        .font(ty::caption())
                        .color(c.text_muted),
                ),
        ];
    }
    s.shell
        .notifications
        .iter()
        .take(if compact { 12 } else { 30 })
        .enumerate()
        .map(|(i, item)| item_row(item, compact, prefix, i > 0))
        .collect()
}

/// Desktop NotificationTray popover (`w=380`, single-row header, `divide-border/40`, no footer).
pub fn desktop_panel(s: &AppState) -> El {
    let c = ds::c();
    let header = row()
        .key("notif-panel-header")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_60)
        .child(
            text("Notifications")
                .font(ty::ui_control())
                .color(c.primary),
        )
        .child(spacer())
        .child(
            row()
                .role("button")
                .focusable(true)
                .label("Mark all read")
                .h(sz::BTN_XS)
                .px(8.0)
                .gap(5.0)
                .radius(r::MD)
                .center()
                .hover_fill(c.row_hover)
                .press_scale(0.97)
                .on_press_tx(|st: &mut AppState, tx| {
                    tx.instant();
                    st.mark_all_notifications_read();
                })
                .child(icon(&icons::CHECK_CHECK, 14.0).color(c.text_muted))
                .child(
                    text("Mark all read")
                        .font(ty::caption())
                        .color(c.text_muted)
                        .single_line(),
                ),
        )
        .child(
            row()
                .role("button")
                .focusable(true)
                .label("Close notifications")
                .w(sz::BTN_XS)
                .h(sz::BTN_XS)
                .radius(r::MD)
                .center()
                .hover_fill(c.row_hover)
                .press_scale(0.95)
                .on_press_tx(|st: &mut AppState, tx| {
                    tx.instant();
                    st.shell.notification_tray_open = false;
                })
                .child(icon(&icons::CLOSE, 14.0).color(c.text_muted)),
        );

    let list = col()
        .key("notif-panel-list")
        .w_full()
        .min_h(0.0)
        .max_h(430.0)
        .scroll(ScrollSpec::default())
        .children(tray_items(s, false));

    col()
        .key("notif-panel-slot")
        .pin(Some(64.0), None, None, Some(10.0))
        .w(sz::NOTIF_POPOVER_W)
        .child(
            popover_card("notif-panel", vec![header, list])
                .padding(0.0)
                .gap(0.0),
        )
}
