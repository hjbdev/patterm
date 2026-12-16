//! Settings › Notifications (`NotificationSettings.vue`): delivery choices for each source,
//! the delivery preferences and workday time, the test action, and the platform-specific
//! This device / Paired delivery section.

use patterm_protocol::notifications::{DeliveryLevel, NotificationUrgency};
use rune::{El, col, icon, row, text};
use rune_kit::{HourCycle, Kit, TimeField, TimeValue};

use crate::components::forms;
use crate::ds::{self, icons, ty};
use crate::state::settings::notifications::{DevicePlatform, NOTIFICATION_SOURCES};
use crate::state::settings::source_level;
use crate::state::{AppState, ConnState};

use super::{Fit, settings_panel, settings_row, settings_section};

const DELIVERY: [&str; 3] = ["Everywhere", "In app", "Off"];
const URGENCY: [&str; 3] = ["Low", "Normal", "High"];

pub(super) fn panel(s: &AppState, k: &Kit, fit: Fit) -> El {
    let ui = &s.settings.notifications_ui;
    let loading = s.conn == ConnState::Live && s.settings.notifications_loading();

    let test_button = forms::compact_outline_button(
        "Send test notification",
        loading || ui.test_pending,
        |st: &mut AppState| st.settings_notifications_test(),
        k,
    )
    .key("settings-notifications-test");
    let mut actions = row().gap(8.0).center_y().child(test_button);
    if ui.test_sent && !ui.test_pending {
        actions = actions.child(
            row()
                .key("settings-notifications-test-sent")
                .role("status")
                .gap(4.0)
                .center_y()
                .child(icon(&icons::CHECK, 12.0).color(ds::c().success))
                .child(
                    text("Test notification sent")
                        .font(ty::caption())
                        .color(ds::c().text_muted)
                        .single_line()
                        .help(
                            "Switch away from Patterm within five seconds to see a desktop or push notification.",
                        ),
                ),
        );
    }

    let sections = vec![
        sources_section(s, k, fit, loading),
        delivery_section(s, k, fit, loading),
        device_section(s, k, fit),
    ];
    settings_panel(
        crate::state::settings::SettingsSection::Notifications,
        "Notifications",
        "Choose how each source reaches you. Desktop and push notifications are only sent while no Patterm window is focused.",
        Some(actions),
        ui.error.clone(),
        sections,
        fit,
    )
}

fn sources_section(s: &AppState, k: &Kit, fit: Fit, loading: bool) -> El {
    let settings = &s.settings.notifications;
    let mut content = col().w_full().gap(20.0);
    for (key, label, hint) in NOTIFICATION_SOURCES {
        let index = match source_level(settings, key) {
            DeliveryLevel::All => 0,
            DeliveryLevel::InApp => 1,
            DeliveryLevel::Off => 2,
        };
        let control = if loading {
            forms::segmented_disabled(&DELIVERY, Some(index), label, k)
        } else {
            forms::segmented(
                &DELIVERY,
                None,
                Some(index),
                label,
                move |st: &mut AppState, index, _| {
                    let level = match index {
                        0 => DeliveryLevel::All,
                        1 => DeliveryLevel::InApp,
                        _ => DeliveryLevel::Off,
                    };
                    st.settings_notifications_set_source(key, level);
                },
                k,
            )
        };
        content = content.child(
            settings_row(
                label,
                Some(hint.to_owned()),
                control.key(format!("settings-notifications-source-{key}")),
                false,
                fit,
            )
            .key(format!("settings-notifications-source-row-{key}")),
        );
    }
    settings_section("sources", "Sources", None, None, content, fit)
}

fn delivery_section(s: &AppState, k: &Kit, fit: Fit, loading: bool) -> El {
    let settings = &s.settings.notifications;
    let urgency_index = match settings.minimum_urgency {
        NotificationUrgency::Low => 0,
        NotificationUrgency::Normal => 1,
        NotificationUrgency::High => 2,
    };
    let urgency = if loading {
        forms::segmented_disabled(&URGENCY, Some(urgency_index), "Minimum urgency", k)
    } else {
        forms::segmented(
            &URGENCY,
            None,
            Some(urgency_index),
            "Minimum urgency",
            |st: &mut AppState, index, _| {
                st.settings_notifications_set_urgency(match index {
                    0 => NotificationUrgency::Low,
                    1 => NotificationUrgency::Normal,
                    _ => NotificationUrgency::High,
                });
            },
            k,
        )
    }
    .key("settings-notifications-urgency");

    let mut content = col()
        .w_full()
        .gap(20.0)
        .child(
            settings_row(
                "Minimum urgency",
                Some(
                    "Desktop and push notifications below this level stay in the app. Low includes bells; high sends only permission prompts and failures."
                        .into(),
                ),
                urgency,
                false,
                fit,
            )
            .key("settings-notifications-urgency-row"),
        )
        .child(notification_toggle(
            "Show toasts in the app",
            "Unread dots on tabs and projects stay on either way.",
            settings.toasts,
            "toasts",
            loading,
            k,
            fit,
        ))
        .child(notification_toggle(
            "Subagent notifications",
            "Show alerts and unread dots from agents spawned by another agent. Parent agents still receive their alerts and reports when this is off.",
            settings.subagent_notifications,
            "subagents",
            loading,
            k,
            fit,
        ))
        .child(notification_toggle(
            "Quiet routine turns",
            "When an Integrated agent is only waiting on other agents or reporting progress, its finished turn stays in the app without a toast or push. Questions, decisions and results still reach you.",
            settings.quiet_routine_turns,
            "quiet",
            loading,
            k,
            fit,
        ));

    let workday = TimeField::new(&s.settings.notifications_ui.workday)
        .key("settings-notifications-workday")
        .label("Work starts at")
        .description("Snoozing a project until tomorrow holds its notifications until this time.")
        .hour_cycle(HourCycle::H24)
        .show_seconds(false)
        .allow_empty(false)
        .width(Some(112.0))
        .height(32.0)
        .disabled(loading)
        .on_edit(|st: &mut AppState| &mut st.settings.notifications_ui.workday)
        .on_change(|st: &mut AppState, value: Option<TimeValue>| {
            st.settings_notifications_workday_changed(value)
        })
        .build(k)
        .key("settings-notifications-workday");
    content = content.child(
        settings_row(
            "Work starts at",
            Some("Snoozing a project until tomorrow holds its notifications until this time.".into()),
            workday,
            false,
            fit,
        )
        .key("settings-notifications-workday-row"),
    );
    settings_section("delivery", "Delivery", None, None, content, fit)
}

fn notification_toggle(
    label: &str,
    description: &str,
    value: bool,
    key: &'static str,
    loading: bool,
    k: &Kit,
    fit: Fit,
) -> El {
    let switch = if loading {
        rune_kit::Switch::new(value)
            .flat()
            .label(label.to_owned())
            .hide_label()
            .disabled(true)
            .build(k)
    } else {
        forms::switch_only(
            value,
            label.to_owned(),
            move |st: &mut AppState| st.settings_notifications_toggle(key),
            k,
        )
    }
    .key(format!("settings-notifications-{key}"));
    settings_row(
        label,
        Some(description.to_owned()),
        switch,
        true,
        fit,
    )
    .key(format!("settings-notifications-{key}-row"))
}

fn device_section(s: &AppState, k: &Kit, fit: Fit) -> El {
    if let Some(host) = s.settings.host.selected() {
        let description = format!(
            "Notifications from {host} stream into this app while it is connected and shown."
        );
        let body = text(format!(
            "To manage phone push subscriptions on {host}, open its browser server directly on that device."
        ))
        .key("settings-notifications-paired-note")
        .font(ty::caption())
        .color(ds::c().text_muted)
        .wrap();
        return settings_section(
            "device",
            "Paired delivery",
            Some(description.as_str()),
            None,
            col().w_full().child(body),
            fit,
        );
    }
    let push = &s.settings.notifications_ui.push;
    match push.platform {
        DevicePlatform::Browser => browser_device_section(s, k, fit),
        DevicePlatform::AndroidApp => {
            let body = text(
                "To get notifications on a phone, open Patterm’s browser server in your browser there and turn them on in this tab.",
            )
            .key("settings-notifications-android-note")
            .font(ty::caption())
            .color(ds::c().text_muted)
            .wrap();
            settings_section(
                "device",
                "This device",
                Some("Push notifications are not available in the Patterm Android app yet."),
                None,
                col().w_full().child(body),
                fit,
            )
        }
        DevicePlatform::Desktop => {
            let body = text(
                "To get notifications on a phone, open Patterm’s browser server there and turn them on in this tab.",
            )
            .key("settings-notifications-desktop-note")
            .font(ty::caption())
            .color(ds::c().text_muted)
            .wrap();
            settings_section(
                "device",
                "This device",
                Some("The desktop app shows native notifications."),
                None,
                col().w_full().child(body),
                fit,
            )
        }
    }
}

fn browser_device_section(s: &AppState, k: &Kit, fit: Fit) -> El {
    let push = &s.settings.notifications_ui.push;
    let subscribed = push.subscribed();
    let label = if subscribed {
        "Notifications are on for this device"
    } else {
        "Push notifications"
    };
    let description = if subscribed {
        "Turn them off here, or remove other devices below."
    } else {
        "Ask this browser for permission to show notifications."
    };
    let button = if subscribed {
        forms::compact_outline_button(
            "Turn off on this device",
            push.busy,
            |st: &mut AppState| st.settings_notifications_disable_push(),
            k,
        )
        .key("settings-notifications-disable-push")
    } else {
        forms::compact_outline_button(
            if push.busy {
                "Enabling…"
            } else {
                "Enable on this device"
            },
            push.busy || !push.supported,
            |st: &mut AppState| st.settings_notifications_enable_push(),
            k,
        )
        .key("settings-notifications-enable-push")
    };
    let mut content = col().w_full().gap(20.0).child(
        settings_row(
            label,
            Some(description.to_owned()),
            button,
            false,
            fit,
        )
        .key("settings-notifications-device-current"),
    );
    for device in &push.devices {
        let current = push.current_endpoint.as_deref() == Some(device.endpoint.as_str());
        let device_label = format!(
            "{}{}",
            if device.label.is_empty() {
                "Browser"
            } else {
                device.label.as_str()
            },
            if current { " (this device)" } else { "" }
        );
        let meta = match device.last_success_at.as_deref() {
            Some(at) => format!("Last delivered {}", format_delivered(at)),
            None => "Not delivered yet".to_owned(),
        };
        let id = device.id.clone();
        let remove = forms::xs_ghost_danger_button("Remove", move |st: &mut AppState| {
            st.settings_notifications_remove_push_device(&id)
        })
        .key(format!("settings-notifications-remove-{}", device.id));
        content = content.child(
            settings_row(&device_label, Some(meta), remove, false, fit)
                .key(format!("settings-notifications-device-row-{}", device.id)),
        );
    }
    let hint = push.hint();
    settings_section(
        "device",
        "This device",
        Some(hint),
        None,
        content,
        fit,
    )
}

fn format_delivered(value: &str) -> String {
    let Ok(timestamp) = value.parse::<jiff::Timestamp>() else {
        return value.to_owned();
    };
    let local = jiff::tz::TimeZone::system().to_datetime(timestamp);
    format!(
        "{} at {:02}:{:02}",
        local.date(),
        local.hour(),
        local.minute()
    )
}
