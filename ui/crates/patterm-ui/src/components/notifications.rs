//! Notification bell, desktop tray panel, and the shared tray list used by
//! the mobile sheet.

use rune::{El, ScrollSpec, TextStyle, col, el, icon, row, spacer, text};

use crate::state::{AppState, shell::NotificationItem};
use crate::theme::{self, icons};

use super::overlay::popover_card;
use super::status::{host_badge, unread_badge};

fn badge_fill(s: &AppState) -> rune::Color {
    let c = theme::c();
    if s.shell.highest_urgency() == Some(patterm_protocol::notifications::NotificationUrgency::High)
    {
        c.warning
    } else {
        c.primary
    }
}

/// The mode rail bell with an unread count badge.
pub fn bell_button(s: &AppState) -> El {
    let c = theme::c();
    let count = s.shell.unread_total();
    row()
        .key("rail-bell")
        .role("button")
        .label(if count > 0 {
            format!("Notifications, {count} unread")
        } else {
            "Notifications".to_owned()
        })
        .help("Notifications")
        .w(36.0)
        .h(36.0)
        .radius(10.0)
        .continuous_corners()
        .center()
        .fill(if s.shell.notification_tray_open {
            c.rail_active
        } else {
            c.frame
        })
        .hover_fill(c.row_hover)
        .press_fill(c.row_active)
        .press_scale(0.94)
        .on_press(|st: &mut AppState| {
            st.shell.notification_tray_open = !st.shell.notification_tray_open;
        })
        .child(
            icon(&icons::BELL, 17.0).color(if s.shell.notification_tray_open {
                c.primary
            } else {
                c.text_muted
            }),
        )
        .children((count > 0).then(|| {
            row()
                .pin(Some(21.0), Some(2.0), None, None)
                .h(14.0)
                .min_w(14.0)
                .px(3.0)
                .radius(7.0)
                .center()
                .fill(badge_fill(s))
                .child(
                    text(if count > 9 {
                        "9+".to_owned()
                    } else {
                        count.to_string()
                    })
                    .font(TextStyle::new(9.0, 680.0).lh(10.0))
                    .color(c.primary_fg)
                    .single_line(),
                )
        }))
}

fn item_row(item: &NotificationItem, compact: bool, prefix: &str) -> El {
    let c = theme::c();
    let read = item.read;
    let id = item.id.clone();
    let process_id = item.process_id.clone();
    let title = item.title.clone();
    let body = item.body.clone();
    let host = item.host.clone();
    let urgency = item.urgency;
    let when = item.created_at.clone();
    row()
        .key(format!("{prefix}-{}", item.id))
        .role("button")
        .label(title.clone())
        .w_full()
        .px(9.0)
        .py(if compact { 7.0 } else { 8.0 })
        .gap(8.0)
        .radius(8.0)
        .continuous_corners()
        .items_start()
        .fill(if read { c.popover } else { c.row_hover })
        .hover_fill(c.row_active)
        .press_fill(c.row_active)
        .on_press_tx(move |st: &mut AppState, tx| {
            tx.instant();
            st.read_notification(&id);
            st.open_notification_target(process_id.as_deref());
        })
        .child(col().w(8.0).pt(5.0).children((!read).then(|| {
            el().w(7.0).h(7.0).radius(3.5).fill(
                if urgency == patterm_protocol::notifications::NotificationUrgency::High {
                    c.warning
                } else {
                    c.primary
                },
            )
        })))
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
                                .font(TextStyle::new(13.0, if read { 460.0 } else { 560.0 }))
                                .color(if read { c.text_soft } else { c.primary })
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                        )
                        .children(host.map(|h| host_badge(&h))),
                )
                .child(
                    text(body)
                        .font(TextStyle::new(12.0, 400.0).lh(16.0))
                        .color(c.text_muted)
                        .wrap(),
                )
                .child(
                    text(when)
                        .font(TextStyle::new(10.5, 400.0).lh(13.0))
                        .color(c.text_faint)
                        .single_line(),
                ),
        )
}

/// Shared tray rows for the desktop panel and the mobile sheet.
pub fn tray_items(s: &AppState, compact: bool) -> Vec<El> {
    tray_items_prefixed(s, compact, "notif")
}

/// Tray rows with a key prefix, so two copies mounted at once (the Context
/// section behind an open tray) never share keys.
pub fn tray_items_prefixed(s: &AppState, compact: bool, prefix: &str) -> Vec<El> {
    if s.shell.notifications.is_empty() {
        let c = theme::c();
        return vec![
            col()
                .w_full()
                .py(24.0)
                .center()
                .gap(4.0)
                .child(
                    text("No notifications")
                        .font(TextStyle::new(13.5, 500.0).lh(18.0))
                        .color(c.text_soft),
                )
                .child(
                    text("Agent requests and failures land here.")
                        .font(TextStyle::new(12.0, 400.0).lh(16.0))
                        .color(c.text_muted),
                ),
        ];
    }
    s.shell
        .notifications
        .iter()
        .take(if compact { 12 } else { 30 })
        .map(|item| item_row(item, compact, prefix))
        .collect()
}

/// The desktop tray panel, pinned beside the mode rail.
pub fn desktop_panel(s: &AppState) -> El {
    let c = theme::c();
    let unread = s.shell.unread_total();
    let header = row()
        .key("notif-panel-header")
        .w_full()
        .px(10.0)
        .py(9.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], c.border_shell)
        .child(
            text("Notifications")
                .font(TextStyle::new(14.0, 600.0).lh(18.0))
                .color(c.primary),
        )
        .children((unread > 0).then(|| unread_badge(unread, false)))
        .child(spacer())
        .child(
            row()
                .role("button")
                .label("Mark all read")
                .h(26.0)
                .px(8.0)
                .radius(7.0)
                .center()
                .hover_fill(c.row_hover)
                .press_scale(0.96)
                .on_press(|st: &mut AppState| st.mark_all_notifications_read())
                .child(
                    text("Mark all read")
                        .font(TextStyle::new(11.5, 520.0).lh(14.0))
                        .color(c.text_muted)
                        .single_line(),
                ),
        )
        .child(
            row()
                .role("button")
                .label("Close notifications")
                .w(26.0)
                .h(26.0)
                .radius(7.0)
                .center()
                .hover_fill(c.row_hover)
                .press_scale(0.94)
                .on_press(|st: &mut AppState| st.shell.notification_tray_open = false)
                .child(icon(&icons::CLOSE, 14.0).color(c.text_muted)),
        );

    let list = col()
        .key("notif-panel-list")
        .w_full()
        .min_h(0.0)
        .max_h(430.0)
        .gap(2.0)
        .scroll(ScrollSpec::default())
        .children(tray_items(s, false));

    col()
        .key("notif-panel-slot")
        .pin(Some(64.0), None, None, Some(10.0))
        .w(360.0)
        .child(popover_card(
            "notif-panel",
            vec![
                header,
                list,
                row()
                    .w_full()
                    .px(8.0)
                    .py(7.0)
                    .gap(6.0)
                    .center_y()
                    .border_sides([1.0, 0.0, 0.0, 0.0], c.border_shell)
                    .child(el().w(6.0).h(6.0).radius(3.0).fill(c.success))
                    .child(
                        text(format!("{} unread", s.shell.unread_total()))
                            .font(TextStyle::new(11.0, 440.0).lh(14.0))
                            .color(c.text_faint)
                            .single_line(),
                    ),
            ],
        ))
}
