//! Notification bell, desktop tray popover (`380px`, single-row header with All / Unread
//! tabs, `divide-border/40`), and the shared tray list matching `NotificationTray.vue` and
//! `NotificationHistory.vue` (Penpot Page 03).

use patterm_protocol::notifications::{NotificationKind as RecordKind, NotificationUrgency};
use rune::{
    Color, El, Icon, IntersectionEntry, IntersectionSpec, ScrollSpec, col, el, icon, row, spacer,
    text,
};

use crate::ds::{self, icons, r, sz, ty};
use crate::state::routines::parse_iso;
use crate::state::usage::ago_label;
use crate::state::{AppState, shell::NotificationItem};

use super::overlay::popover_card;
use super::status::host_badge;

fn badge_fill(s: &AppState) -> Color {
    let c = ds::c();
    if s.shell.highest_urgency() == Some(NotificationUrgency::High) {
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
    let bell = row()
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
        .fill(if open {
            c.rail_active
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if open { c.rail_active } else { c.chip_bg })
        .press_fill(if open { c.rail_active } else { c.chip_hover })
        .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.shell.notification_tray_open = true;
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
                    text(if count > 99 {
                        "99+".to_owned()
                    } else {
                        count.to_string()
                    })
                    .font(ty::badge_9())
                    .color(c.surface)
                    .single_line(),
                )
        }));
    if open {
        bell.on_press(|st: &mut AppState| st.shell.notification_tray_open = false)
            .press_on_down()
    } else {
        bell
    }
}

/// Lucide `shield-alert`, for permission requests.
static SHIELD_ALERT: Icon = Icon {
    name: "shield-alert",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="M12 8v4"/><path d="M12 16h.01"/></g>"#,
};

/// Lucide `bell-off`, for the empty list.
static BELL_OFF: Icon = Icon {
    name: "bell-off",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10.268 21a2 2 0 0 0 3.464 0"/><path d="M17 17H4a1 1 0 0 1-.74-1.673C4.59 13.956 6 12.499 6 8a6 6 0 0 1 .258-1.742"/><path d="m2 2 20 20"/><path d="M8.668 3.01A6 6 0 0 1 18 8c0 2.687.77 4.653 1.707 6.05"/></g>"#,
};

/// Lucide `message-square`, for agent requests and messages.
static MESSAGE_SQUARE: Icon = Icon {
    name: "message-square",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M22 17a2 2 0 0 1-2 2H6.828a2 2 0 0 0-1.414.586l-2.202 2.202A.71.71 0 0 1 2 21.286V5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2z"/></g>"#,
};

/// What a notification is about, as its icon shows it (`kindIcon` in `NotificationHistory.vue`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationKind {
    Failure,
    Permission,
    Finished,
    Bell,
    Message,
}

/// The record's own `kind`.
pub fn notification_kind(item: &NotificationItem) -> NotificationKind {
    match item.kind {
        RecordKind::Permission => NotificationKind::Permission,
        RecordKind::Failure => NotificationKind::Failure,
        RecordKind::TurnFinished => NotificationKind::Finished,
        RecordKind::Bell => NotificationKind::Bell,
        RecordKind::Attention | RecordKind::Message => NotificationKind::Message,
    }
}

/// `kindIcon` and `kindTone`: a read or handled record's icon fades to muted.
fn kind_glyph(item: &NotificationItem) -> (&'static Icon, Color) {
    let c = ds::c();
    let kind = notification_kind(item);
    let glyph = match kind {
        NotificationKind::Failure => &icons::ALERT_TRIANGLE,
        NotificationKind::Permission => &SHIELD_ALERT,
        NotificationKind::Finished => &icons::CIRCLE_CHECK,
        NotificationKind::Bell => &icons::BELL,
        NotificationKind::Message => &MESSAGE_SQUARE,
    };
    let tone = if !item.unread() {
        c.text_muted.alpha(0.6)
    } else if kind == NotificationKind::Failure {
        c.danger
    } else if item.urgency == NotificationUrgency::High {
        c.warning
    } else {
        c.primary
    };
    (glyph, tone)
}

fn item_row(item: &NotificationItem, now: i64, prefix: &str, with_top_divider: bool) -> El {
    let c = ds::c();
    let read = !item.unread();
    let id = item.id.clone();
    let urgency = item.urgency;
    let meta = item.meta();
    let (glyph, tone) = kind_glyph(item);

    let mut r_el = row()
        .key(format!("{prefix}-{}", item.id))
        .role("button")
        .focusable(true)
        .label(item.title.clone())
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(12.0)
        .items_start()
        .fill(Color::TRANSPARENT)
        .hover_fill(c.muted.alpha(0.5))
        .press_fill(c.muted)
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.open_notification(&id);
        })
        .child(
            col().pt(2.0).child(
                icon(glyph, 16.0)
                    .key(format!("{prefix}-icon-{}", item.id))
                    .color(tone),
            ),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(item.title.clone())
                                .key(format!("{prefix}-title-{}", item.id))
                                .font(if read { ty::caption() } else { ty::compact() })
                                .color(if read { c.text_muted } else { c.primary })
                                .min_w(0.0)
                                .truncate(),
                        )
                        .children(item.host.as_deref().map(host_badge))
                        .children((item.occurrences > 1).then(|| {
                            text(format!("×{}", item.occurrences))
                                .font(ty::micro())
                                .color(c.text_muted)
                                .single_line()
                        }))
                        // `ml-auto`: the time sits at the row's right edge.
                        .child(spacer())
                        .child(
                            text(time_label(&item.updated_at, now))
                                .key(format!("{prefix}-time-{}", item.id))
                                .font(ty::micro())
                                .color(c.text_muted)
                                .single_line(),
                        ),
                )
                .children((!item.body.is_empty()).then(|| {
                    text(item.body.clone())
                        .font(ty::phone_tab(false))
                        .color(c.text_muted)
                        .max_lines(2)
                        .wrap()
                }))
                .children((!meta.is_empty()).then(|| {
                    text(meta)
                        .key(format!("{prefix}-meta-{}", item.id))
                        .font(ty::micro())
                        .color(c.text_muted.alpha(0.7))
                        .mt(2.0)
                        .min_w(0.0)
                        .truncate()
                })),
        )
        .children((!read).then(|| {
            col().pt(6.0).child(el().w(6.0).h(6.0).radius(3.0).fill(
                if urgency == NotificationUrgency::High {
                    c.amber_badge
                } else {
                    c.primary
                },
            ))
        }));

    if with_top_divider {
        r_el = r_el.border_sides([1.0, 0.0, 0.0, 0.0], c.border_40);
    }
    r_el
}

/// `relativeTime(updated_at)`; a stamp the server already phrased is shown as it is.
fn time_label(at: &str, now: i64) -> String {
    if parse_iso(at).is_some() {
        ago_label(at, now)
    } else {
        at.to_owned()
    }
}

/// Shared tray rows for the desktop panel and the mobile sheet.
pub fn tray_items(s: &AppState, compact: bool) -> Vec<El> {
    tray_items_prefixed(s, compact, "notif")
}

/// A muted status line under the list: loading, or how long records are kept.
fn list_note(key: String, label: &str, loading: bool) -> El {
    let c = ds::c();
    row()
        .key(key)
        .w_full()
        .py(12.0)
        .gap(8.0)
        .center()
        .children(loading.then(|| icon(&icons::LOADER_CIRCLE, 14.0).color(c.text_muted)))
        .child(
            text(label.to_owned())
                .font(if loading { ty::phone_tab(false) } else { ty::micro() })
                .color(if loading { c.text_muted } else { c.text_muted.alpha(0.6) })
                .single_line(),
        )
}

/// Tray rows with a key prefix, so two copies mounted at once never share keys. Every
/// loaded page shows; older pages load as the list's end comes into view.
pub fn tray_items_prefixed(s: &AppState, _compact: bool, prefix: &str) -> Vec<El> {
    let c = ds::c();
    let unread_only = s.nav.notifications_unread_only;
    if let Some(error) = s.shell.notifications_error() {
        return vec![
            text(error.to_owned())
                .key(format!("{prefix}-error"))
                .role("alert")
                .font(ty::caption())
                .color(c.danger)
                .w_full()
                .px(16.0)
                .py(24.0)
                .wrap(),
        ];
    }
    let items: Vec<&NotificationItem> = s
        .shell
        .notifications
        .iter()
        .filter(|n| !unread_only || n.unread())
        .collect();
    let loading = s.shell.notifications_loading();
    if items.is_empty() && !s.shell.notifications_more() {
        return vec![
            col()
                .key(format!("{prefix}-empty"))
                .w_full()
                .px(16.0)
                .py(40.0)
                .items_center()
                .gap(8.0)
                .child(icon(&BELL_OFF, 20.0).color(c.text_muted.alpha(0.6)))
                .child(
                    text(if unread_only {
                        "You're all caught up."
                    } else {
                        "No notifications yet. Agent requests, terminal notifications, and \
                         failures appear here."
                    })
                    .font(ty::caption())
                    .color(c.text_muted)
                    .min_w(0.0)
                    .wrap(),
                ),
        ];
    }
    let now = s.usage.now();
    let mut rows: Vec<El> = items
        .iter()
        .enumerate()
        .map(|(i, item)| item_row(item, now, prefix, i > 0))
        .collect();
    if loading {
        rows.push(list_note(format!("{prefix}-loading"), "Loading…", true));
    } else if !items.is_empty() && !s.shell.notifications_more() && !unread_only {
        rows.push(list_note(
            format!("{prefix}-kept"),
            "Notifications are kept for 30 days after they are read.",
            false,
        ));
    }
    rows
}

/// The list's scroll viewport: pages older records in within `200px` of its end
/// (`IntersectionObserver` with `rootMargin: 200px`).
pub fn tray_list(s: &AppState, key: &str, prefix: &str) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .on_scroll_tail_gap_if(200.0, |st: &mut AppState, far| st.notifications_near_end(!far))
        .children(tray_items_prefixed(s, false, prefix))
}

/// The list's end marker (`sentinel` in `NotificationHistory.vue`): while older pages
/// remain, it pages them in once it comes within `200px` of the `root` scroll viewport.
pub fn tray_sentinel(s: &AppState, prefix: &str, root: &str) -> Option<El> {
    s.shell.notifications_more().then(|| {
        el().key(format!("{prefix}-sentinel")).w_full().h(1.0).on_intersection(
            IntersectionSpec::new()
                .root(root.to_owned())
                .root_margin([200.0, 0.0, 200.0, 0.0]),
            |st: &mut AppState, entry: IntersectionEntry, _tx: &mut rune::Tx| {
                st.notifications_near_end(entry.is_intersecting);
            },
        )
    })
}

/// One `TabsTrigger` (`h-6 px-2 text-xs`) in the All / Unread list.
fn view_tab(key: &str, label: &str, active: bool, unread_only: bool) -> El {
    let c = ds::c();
    let mut tab = row()
        .key(key.to_owned())
        .role("tab")
        .label(label.to_owned())
        .checked(active)
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .radius(r::MD)
        .center()
        .fill(if active {
            c.surface
        } else {
            Color::TRANSPARENT
        })
        .on_press(move |st: &mut AppState, tx: &mut rune::Tx| {
            tx.instant();
            st.set_notifications_view(unread_only);
        })
        .child(
            text(label.to_owned())
                .font(ty::compact())
                .color(if active { c.primary } else { c.text_muted })
                .single_line(),
        );
    if active {
        tab = tab.shadow(1.0, 3.0, Color::BLACK.alpha(0.25));
    }
    tab
}

/// The list's header row (`NotificationHistory.vue:3-14`): title, All / Unread tabs and
/// `Mark all read` pushed right.
pub fn list_header(s: &AppState, show_title: bool) -> El {
    let c = ds::c();
    let unread_only = s.nav.notifications_unread_only;
    let any_unread = s.shell.any_unread();
    let tabs = row()
        .key("notif-tabs")
        .role("tablist")
        .h(28.0)
        .padding(2.0)
        .radius(r::LG)
        .center_y()
        .fill(c.muted)
        .child(view_tab("notif-tab-all", "All", !unread_only, false))
        .child(view_tab("notif-tab-unread", "Unread", unread_only, true));
    let mut mark = row()
        .key("notif-mark-all")
        .role("button")
        .focusable(any_unread)
        .label("Mark all read")
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .radius(r::MD)
        .center()
        .opacity(if any_unread { 1.0 } else { 0.5 })
        .child(icon(&icons::CHECK_CHECK, 14.0).color(c.text_muted))
        .child(
            text("Mark all read")
                .font(ty::caption())
                .color(c.text_muted)
                .single_line(),
        );
    if any_unread {
        mark =
            mark.hover_fill(c.row_hover)
                .press_scale(0.97)
                .on_press(|st: &mut AppState, tx: &mut rune::Tx| {
                    tx.instant();
                    st.mark_all_notifications_read();
                });
    }
    row()
        .key("notif-panel-header")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .children(show_title.then(|| {
            text("Notifications")
                .font(ty::ui_control())
                .color(c.primary)
                .single_line()
        }))
        .child(tabs)
        .child(spacer())
        .child(mark)
}

/// `h-[min(560px,calc(100dvh-4rem))]` popover.
pub const NOTIF_PANEL_H: f32 = 560.0;
/// The bell's bottom edge above the window's: the rail's `pb-2` plus Scheduled, Usage
/// and Settings (`36px` each, `gap-1`) below it.
const BELL_BOTTOM_INSET: f32 = 8.0 + 3.0 * 36.0 + 3.0 * 4.0;

/// Desktop NotificationTray popover (`side="right" align="end"`, `w-[380px]`): beside the
/// rail bell with its bottom edge level with the bell's.
pub fn desktop_panel(s: &AppState) -> El {
    let c = ds::c();
    let list = tray_list(s, "notif-panel-list", "notif").border_sides([1.0, 0.0, 0.0, 0.0], c.border_60);

    col()
        .key("notif-panel-slot")
        .pin(Some(64.0), Some(32.0), None, Some(BELL_BOTTOM_INSET))
        .w(sz::NOTIF_POPOVER_W)
        .justify_end()
        .child(
            popover_card("notif-panel", vec![
                rune_kit::headless::dialog_focus_shield(),
                list_header(s, true),
                list,
            ])
                .on_any_press(|st: &mut AppState, _, p, _| {
                    if p.x < 0.0 || p.y < 0.0 || p.x >= p.w || p.y >= p.h {
                        st.shell.notification_tray_open = false;
                    }
                })
                .h(NOTIF_PANEL_H)
                .shrink()
                .min_h(0.0)
                .padding(0.0)
                .gap(0.0),
        )
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn find(rt: &Runtime<AppState>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    fn open_tray() -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.shell.notification_tray_open = true;
        let mut rt = Runtime::new(
            state,
            crate::views::view,
            (1280.0, 800.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);
        rt
    }

    #[test]
    fn header_has_all_unread_tabs_and_no_close_button() {
        let mut rt = open_tray();
        let c = ds::c();
        let header = find(&rt, "notif-panel-header").expect("header");
        for key in [
            "notif-tabs",
            "notif-tab-all",
            "notif-tab-unread",
            "notif-mark-all",
        ] {
            let el = find(&rt, key).unwrap_or_else(|| panic!("{key} missing"));
            assert!(
                el.target[1] >= header.target[1]
                    && el.target[1] + el.target[3] <= header.target[1] + header.target[3] + 0.5
            );
        }
        assert!((find(&rt, "notif-tabs").unwrap().target[3] - 28.0).abs() < 0.5);
        assert!((find(&rt, "notif-tab-all").unwrap().target[3] - 24.0).abs() < 0.5);
        let mark = find(&rt, "notif-mark-all").unwrap();
        assert!(
            (mark.target[0] + mark.target[2] - (header.target[0] + header.target[2] - 12.0)).abs()
                < 0.5,
            "Mark all read sits at the right edge"
        );
        assert!(
            rt.elements()
                .iter()
                .all(|e| e.label.as_deref() != Some("Close notifications")),
            "no close button on the desktop popover"
        );

        // The panel sits beside the rail with its bottom level with the bell's.
        let panel = find(&rt, "notif-panel-slot").unwrap();
        let bell = find(&rt, "rail-bell").unwrap();
        assert!((panel.target[2] - 380.0).abs() < 0.5);
        assert!(
            (panel.target[1] + panel.target[3] - (bell.target[1] + bell.target[3])).abs() < 0.5,
            "panel {:?} bell {:?}",
            panel.target,
            bell.target
        );

        // Kind icons and read tone.
        let read_title = find(&rt, "notif-title-notif_fail").unwrap();
        assert_eq!(read_title.text_color, Some(c.text_muted));
        let unread_title = find(&rt, "notif-title-notif_turn").unwrap();
        assert_eq!(unread_title.text_color, Some(c.primary));
        let items = &rt.state.shell.notifications;
        let kind = |id: &str| notification_kind(items.iter().find(|n| n.id == id).unwrap());
        assert_eq!(kind("notif_fail"), NotificationKind::Failure);
        assert_eq!(kind("notif_perm"), NotificationKind::Permission);
        assert_eq!(kind("notif_turn"), NotificationKind::Finished);
        let time = find(&rt, "notif-time-notif_turn").unwrap();
        let row = find(&rt, "notif-notif_turn").unwrap();
        assert!(
            time.target[0] + time.target[2] > row.target[0] + row.target[2] - 40.0,
            "time is right-aligned"
        );

        // Unread hides read records; with none left it is all caught up.
        rt.update(|s, _| s.nav.notifications_unread_only = true);
        settle(&mut rt);
        assert!(find(&rt, "notif-notif_fail").is_none());
        assert!(find(&rt, "notif-notif_turn").is_some());
        rt.update(|s, _| s.mark_all_notifications_read());
        settle(&mut rt);
        assert!(find(&rt, "notif-empty").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("You're all caught up."))
        );

        // A row opens the page its URL names and closes the tray; an unknown URL opens
        // nothing but the agent the record names.
        rt.update(|s, _| {
            s.set_notifications_view(false);
            s.shell.notifications[1].url = "/settings?tab=about".into();
            s.open_notification("notif_turn");
        });
        settle(&mut rt);
        assert_eq!(rt.state.tab, crate::state::Tab::Settings);
        assert_eq!(
            rt.state.settings.section,
            crate::state::settings::SettingsSection::About
        );
        assert!(!rt.state.shell.notification_tray_open);
        rt.update(|s, _| {
            s.shell.notification_tray_open = true;
            s.shell.notifications[2].url = "https://example.test/x".into();
            s.open_notification("notif_fail");
        });
        settle(&mut rt);
        assert_eq!(rt.state.tab, crate::state::Tab::Conversation);
        assert_eq!(rt.state.selected_session_id.as_deref(), Some("sess_protocol"));
    }

    #[test]
    fn bell_badge_caps_at_99_plus() {
        let mut state = AppState::demo();
        let template = state.shell.notifications[0].clone();
        state.shell.notifications = (0..120)
            .map(|i| NotificationItem {
                id: format!("n{i}"),
                read: false,
                ..template.clone()
            })
            .collect();
        let mut rt = Runtime::new(
            state,
            crate::views::view,
            (1280.0, 800.0),
            Env::new(true, 1.0),
        );
        settle(&mut rt);
        let badge = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.text.as_deref() == Some("99+"));
        assert!(badge.is_some(), "badge reads 99+");
    }
}
