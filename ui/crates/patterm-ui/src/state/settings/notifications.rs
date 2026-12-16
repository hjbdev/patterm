//! Notification settings and delivery state.
//!
//! Owns the Settings › Notifications page's draft, load/save/test fencing,
//! the workday time field, browser push device state, and the native Linux
//! desktop notifier. Server writes are pinned to the host the page showed when
//! the control changed; replies are fenced to the host generation and a
//! monotonic operation sequence so a host switch, reconnect or sign-in never
//! applies stale data or replays a write.

pub mod desktop;
mod push;

pub(crate) use push::PushSnapshot;

use patterm_protocol::notifications::{
    DeliveryLevel, NotificationChange, NotificationSettings, NotificationTested,
    NotificationUrgency,
};
use patterm_protocol::push::PushSubscriptionSummary;
use rune_kit::{TimeFieldState, TimeValue};
use serde_json::{Value, json};

use super::super::hosts::{HostList, HostPin, HostScope};
use super::SettingsSection;
use crate::net::NetCommand;
use crate::state::shell::Feedback;
use crate::state::{AppState, ConnState, Tab};

/// The notification sources in Settings order: key, label and hint.
pub const NOTIFICATION_SOURCES: [(&str, &str, &str); 7] = [
    (
        "agent_requests",
        "Agent requests",
        "An agent calls notify_user because it needs you.",
    ),
    (
        "integrated_permission",
        "Permission prompts",
        "An agent is waiting for approval.",
    ),
    (
        "integrated_turn_finished",
        "Turn finished",
        "An agent finished its turn.",
    ),
    (
        "agent_failures",
        "Agent failures",
        "An agent exits with an error.",
    ),
    (
        "process_terminal",
        "Process notifications",
        "A command or script sends a terminal notification, for example OSC 9.",
    ),
    (
        "process_failures",
        "Process failures",
        "A command exits with a non-zero code.",
    ),
    (
        "process_bells",
        "Bells from processes",
        "The terminal bell rings in a command or shell.",
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevicePlatform {
    Desktop,
    Browser,
    AndroidApp,
}

impl DevicePlatform {
    pub fn current() -> Self {
        #[cfg(target_arch = "wasm32")]
        {
            Self::Browser
        }
        #[cfg(target_os = "android")]
        {
            Self::AndroidApp
        }
        #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
        {
            Self::Desktop
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PushPermission {
    #[default]
    Default,
    Granted,
    Denied,
}

impl PushPermission {
    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "granted" => Some(Self::Granted),
            "denied" => Some(Self::Denied),
            "default" => Some(Self::Default),
            _ => None,
        }
    }
}

pub struct PushUiState {
    pub platform: DevicePlatform,
    pub supported: bool,
    pub permission: PushPermission,
    pub standalone: bool,
    pub apple_mobile: bool,
    pub devices: Vec<PushSubscriptionSummary>,
    pub current_endpoint: Option<String>,
    pub devices_loaded: bool,
    pub devices_loading: bool,
    pub busy: bool,
}

impl PushUiState {
    fn platform_default() -> Self {
        let platform = DevicePlatform::current();
        let capabilities = if platform == DevicePlatform::Browser {
            push::capabilities().unwrap_or_default()
        } else {
            Default::default()
        };
        Self {
            platform,
            supported: capabilities.supported,
            permission: capabilities.permission,
            standalone: capabilities.standalone,
            apple_mobile: capabilities.apple_mobile,
            devices: Vec::new(),
            current_endpoint: None,
            devices_loaded: false,
            devices_loading: false,
            busy: false,
        }
    }

    fn reset(&mut self) {
        self.devices.clear();
        self.current_endpoint = None;
        self.devices_loaded = false;
        self.devices_loading = false;
        self.busy = false;
    }

    pub fn subscribed(&self) -> bool {
        self.current_endpoint.as_deref().is_some_and(|endpoint| {
            self.devices
                .iter()
                .any(|device| device.endpoint == endpoint)
        })
    }

    /// `deviceHint` in `NotificationSettings.vue`.
    pub fn hint(&self) -> &'static str {
        if !self.supported {
            if self.apple_mobile && !self.standalone {
                "On iPhone and iPad, add Patterm to your home screen first, then open it from there to enable notifications."
            } else {
                "This browser does not support push notifications. Push needs HTTPS and an installed or supported browser."
            }
        } else if self.permission == PushPermission::Denied {
            "Notifications are blocked for this site. Allow them in the browser settings, then try again."
        } else {
            "Get notifications on this device while you are away from Patterm, even when the tab is closed."
        }
    }
}

pub struct NotificationsUiState {
    pub error: Option<String>,
    pub test_pending: bool,
    pub test_sent: bool,
    pub workday: TimeFieldState,
    pub push: PushUiState,
    pub(crate) load_seq: u64,
    pub(crate) save_seq: u64,
    pub(crate) test_seq: u64,
    pub(crate) push_seq: u64,
    pub(crate) load_pending: bool,
    keep_error_on_load: bool,
    desktop: desktop::DesktopDelivery,
}

impl Default for NotificationsUiState {
    fn default() -> Self {
        Self {
            error: None,
            test_pending: false,
            test_sent: false,
            workday: workday_state(&NotificationSettings::default().workday_start),
            push: PushUiState::platform_default(),
            load_seq: 0,
            save_seq: 0,
            test_seq: 0,
            push_seq: 0,
            load_pending: false,
            keep_error_on_load: false,
            desktop: desktop::DesktopDelivery::default(),
        }
    }
}

fn workday_state(value: &str) -> TimeFieldState {
    let (hour, minute) = value
        .split_once(':')
        .and_then(|(hour, minute)| Some((hour.parse::<u8>().ok()?, minute.parse::<u8>().ok()?)))
        .filter(|(hour, minute)| *hour < 24 && *minute < 60)
        .unwrap_or((9, 0));
    TimeFieldState::new(TimeValue::hm(hour, minute))
}

impl NotificationsUiState {
    fn sync_workday(&mut self, value: &str) {
        let current = self
            .workday
            .value()
            .map(|time| format!("{:02}:{:02}", time.hour(), time.minute()));
        if current.as_deref() == Some(value) {
            return;
        }
        self.workday = workday_state(value);
    }

    fn reset(&mut self) {
        self.error = None;
        self.test_pending = false;
        self.test_sent = false;
        self.keep_error_on_load = false;
        self.load_pending = false;
        self.workday = workday_state(&NotificationSettings::default().workday_start);
        self.push.reset();
        self.load_seq = self.load_seq.wrapping_add(1);
        self.save_seq = self.save_seq.wrapping_add(1);
        self.test_seq = self.test_seq.wrapping_add(1);
        self.push_seq = self.push_seq.wrapping_add(1);
    }

    pub(crate) fn desktop_clear(&mut self) {
        self.desktop.clear();
    }
}

impl super::SettingsUiState {
    pub(crate) fn notifications_loading(&self) -> bool {
        !self.notifications_loaded
    }

    /// Drops this page's notification draft, test/device state and pending
    /// operation generations. The native desktop queue is cleared separately
    /// on disconnect/reconnect so host switches don't discard a local notice.
    pub(crate) fn notifications_reset_state(&mut self, reset_draft: bool) {
        if reset_draft {
            self.notifications = NotificationSettings::default();
        }
        self.notifications_loaded = false;
        self.notifications_ui.reset();
        self.notifications_ui
            .sync_workday(&self.notifications.workday_start);
    }
}

pub(crate) fn notifications_load_command(scope: &HostScope, seq: u64) -> NetCommand {
    NetCommand::HttpGet {
        id: scope.fence(&format!("settings:notifications_load:{seq}")),
        path: scope.path("/api/settings/notifications"),
    }
}

pub(crate) fn notifications_save_command(
    scope: &HostScope,
    seq: u64,
    path: String,
    settings: &NotificationSettings,
) -> NetCommand {
    NetCommand::HttpPut {
        id: scope.fence(&format!("settings:notifications_save:{seq}")),
        path,
        body: serde_json::to_value(settings).ok(),
    }
}

pub(crate) fn notifications_test_command(scope: &HostScope, seq: u64, path: String) -> NetCommand {
    NetCommand::HttpPost {
        id: scope.fence(&format!("settings:notifications_test:{seq}")),
        path,
        body: Some(json!({})),
    }
}

enum PushAction {
    Enable,
    Disable,
    Remove(String),
}

impl AppState {
    fn notifications_write_path(&mut self, pin: &HostPin, path: &str) -> Option<String> {
        let remote_down = pin.host.is_some() && !self.settings_live();
        let target = self
            .host_write_path(HostList::Connected, &self.settings.host, pin, path)
            .filter(|_| !remote_down);
        if target.is_none() {
            self.settings.notifications_ui.error = Some(match pin.host.as_deref() {
                Some(host) if self.settings.host.holds(pin) => {
                    format!("{host} isn't connected, so nothing was changed.")
                }
                _ => "Settings moved to another host, so nothing was changed.".into(),
            });
        }
        target
    }

    fn notifications_apply_settings(&mut self, settings: NotificationSettings) {
        self.settings.notifications = settings;
        self.settings.notifications_loaded = true;
        self.settings
            .notifications_ui
            .sync_workday(&self.settings.notifications.workday_start);
    }

    /// Read the notification settings for the host shown in Settings. Every
    /// reply carries a fresh sequence and the host fence.
    pub(crate) fn settings_read_notifications(&mut self) {
        if !self.settings_live() {
            return;
        }
        let seq = {
            let ui = &mut self.settings.notifications_ui;
            ui.load_seq = ui.load_seq.wrapping_add(1);
            ui.load_pending = true;
            ui.load_seq
        };
        self.settings_send(notifications_load_command(&self.settings.host, seq));
    }

    /// Called when the Notifications page opens or regains focus, so a missing
    /// first read and browser push devices are loaded without duplicate reads.
    pub(crate) fn ensure_notifications_page_loaded(&mut self) {
        if self.settings_live()
            && !self.settings.notifications_loaded
            && !self.settings.notifications_ui.load_pending
        {
            self.settings_read_notifications();
        }
        self.ensure_notifications_push_loaded();
    }

    pub(crate) fn settings_notifications_reset_for_connection(&mut self) {
        self.settings.notifications_reset_state(true);
        self.settings.notifications_ui.desktop.clear();
    }

    pub(crate) fn settings_notifications_desktop_clear(&mut self) {
        self.settings.notifications_ui.desktop.clear();
    }

    fn notifications_update(&mut self, change: impl FnOnce(&mut NotificationSettings)) {
        if self.settings_live() && !self.settings.notifications_loaded {
            self.settings.notifications_ui.error =
                Some("Still loading notification settings — retrying from server".into());
            self.settings_read_notifications();
            return;
        }
        let pin = self.settings.host.pin();
        let Some(path) = self.notifications_write_path(&pin, "/api/settings/notifications") else {
            return;
        };
        change(&mut self.settings.notifications);
        self.settings
            .notifications_ui
            .sync_workday(&self.settings.notifications.workday_start);
        if self.settings_live() {
            let seq = {
                let ui = &mut self.settings.notifications_ui;
                ui.save_seq = ui.save_seq.wrapping_add(1);
                ui.save_seq
            };
            self.settings_send(notifications_save_command(
                &self.settings.host,
                seq,
                path,
                &self.settings.notifications,
            ));
        }
    }

    pub fn settings_notifications_set_source(&mut self, key: &str, level: DeliveryLevel) {
        self.notifications_update(move |settings| super::set_source_level(settings, key, level));
    }

    pub fn settings_notifications_set_urgency(&mut self, urgency: NotificationUrgency) {
        self.notifications_update(move |settings| settings.minimum_urgency = urgency);
    }

    pub fn settings_notifications_toggle(&mut self, key: &str) {
        match key {
            "toasts" => self.notifications_update(|settings| settings.toasts = !settings.toasts),
            "subagents" => {
                self.notifications_update(|settings| {
                    settings.subagent_notifications = !settings.subagent_notifications
                })
            }
            "quiet" => {
                self.notifications_update(|settings| {
                    settings.quiet_routine_turns = !settings.quiet_routine_turns
                })
            }
            _ => {}
        }
    }

    pub fn settings_notifications_workday_changed(&mut self, value: Option<TimeValue>) {
        let Some(value) = value else { return };
        let text = format!("{:02}:{:02}", value.hour(), value.minute());
        if text == self.settings.notifications.workday_start {
            return;
        }
        self.notifications_update(move |settings| settings.workday_start = text);
    }

    pub fn settings_notifications_test(&mut self) {
        if self.settings.notifications_ui.test_pending {
            return;
        }
        if self.settings_live() && !self.settings.notifications_loaded {
            self.settings.notifications_ui.error =
                Some("Still loading notification settings — retrying from server".into());
            self.settings_read_notifications();
            return;
        }
        if self.conn == ConnState::Demo {
            self.settings.notifications_ui.error = None;
            self.settings.notifications_ui.test_sent = true;
            return;
        }
        self.settings.notifications_ui.error = None;
        self.settings.notifications_ui.test_sent = false;
        let pin = self.settings.host.pin();
        let Some(path) = self.notifications_write_path(&pin, "/api/notifications/test") else {
            return;
        };
        if !self.settings_live() {
            self.settings.notifications_ui.test_pending = false;
            self.settings.notifications_ui.error =
                Some("The test notification was not sent.".into());
            return;
        }
        let seq = {
            let ui = &mut self.settings.notifications_ui;
            ui.test_seq = ui.test_seq.wrapping_add(1);
            ui.test_pending = true;
            ui.test_seq
        };
        self.settings_send(notifications_test_command(
            &self.settings.host,
            seq,
            path,
        ));
    }

    pub fn settings_notifications_enable_push(&mut self) {
        self.notifications_push_action(PushAction::Enable);
    }

    pub fn settings_notifications_disable_push(&mut self) {
        self.notifications_push_action(PushAction::Disable);
    }

    pub fn settings_notifications_remove_push_device(&mut self, id: &str) {
        let Some(device) = self
            .settings
            .notifications_ui
            .push
            .devices
            .iter()
            .find(|device| device.id == id)
            .cloned()
        else {
            return;
        };
        if self
            .settings
            .notifications_ui
            .push
            .current_endpoint
            .as_deref()
            == Some(device.endpoint.as_str())
        {
            self.notifications_push_action(PushAction::Disable);
        } else {
            self.notifications_push_action(PushAction::Remove(id.to_owned()));
        }
    }

    fn notifications_push_action(&mut self, action: PushAction) {
        if self.settings.host.selected().is_some() || self.conn == ConnState::Demo {
            return;
        }
        if !self.settings_live() {
            return;
        }
        let ui = &mut self.settings.notifications_ui;
        if ui.push.platform != DevicePlatform::Browser
            || !ui.push.supported
            || ui.push.busy
        {
            return;
        }
        ui.error = None;
        ui.push.busy = true;
        ui.push_seq = ui.push_seq.wrapping_add(1);
        let seq = ui.push_seq;
        match action {
            PushAction::Enable => push::start_enable(seq),
            PushAction::Disable => push::start_disable(seq),
            PushAction::Remove(id) => push::start_remove(seq, &id),
        }
    }

    /// Load the local browser's push devices once for the Notifications page.
    pub(crate) fn ensure_notifications_push_loaded(&mut self) {
        if self.settings.host.selected().is_some()
            || self.tab != Tab::Settings
            || self.settings.section != SettingsSection::Notifications
            || !self.settings_live()
            || !self.settings.notifications_loaded
        {
            return;
        }
        let ui = &mut self.settings.notifications_ui;
        if ui.push.platform != DevicePlatform::Browser
            || !ui.push.supported
            || ui.push.devices_loaded
            || ui.push.devices_loading
            || ui.push.busy
        {
            return;
        }
        ui.push.devices_loading = true;
        ui.push_seq = ui.push_seq.wrapping_add(1);
        let seq = ui.push_seq;
        push::start_load(seq);
    }

    /// Apply a finished browser push operation; only the newest generation
    /// may change the page's device list or error.
    pub(crate) fn settings_notifications_apply_push_result(
        &mut self,
        seq: u64,
        result: Result<PushSnapshot, String>,
    ) -> bool {
        if seq != self.settings.notifications_ui.push_seq {
            return false;
        }
        let ui = &mut self.settings.notifications_ui;
        ui.push.busy = false;
        ui.push.devices_loading = false;
        match result {
            Ok(snapshot) => {
                ui.push.devices = snapshot.devices;
                ui.push.current_endpoint = snapshot.current_endpoint;
                if let Some(permission) = snapshot.permission {
                    ui.push.permission = permission;
                }
                ui.push.devices_loaded = true;
                ui.error = None;
            }
            Err(error) => {
                ui.error = Some(error);
            }
        }
        true
    }

    pub(crate) fn settings_notifications_poll_push(&mut self) -> bool {
        let events = push::drain_events();
        let mut changed = false;
        for event in events {
            changed |= self.settings_notifications_apply_push_result(event.seq, event.result);
        }
        changed
    }

    /// Handle notification settings, test, and push replies. Returns false for
    /// reply IDs this page does not own so the rest of Settings handles them.
    pub(super) fn settings_notifications_on_reply(
        &mut self,
        kind: &str,
        fenced: bool,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) -> bool {
        let Some((prefix, rest)) = kind.split_once(':') else {
            return false;
        };
        if !matches!(
            prefix,
            "notifications_load" | "notifications_save" | "notifications_test"
        ) {
            return false;
        }
        if !fenced {
            return true;
        }
        let Some(seq) = rest.parse::<u64>().ok() else {
            return true;
        };
        match prefix {
            "notifications_load" => {
                if seq != self.settings.notifications_ui.load_seq {
                    return true;
                }
                self.settings.notifications_ui.load_pending = false;
                let parsed = result
                    .filter(|_| ok)
                    .and_then(|value| serde_json::from_value::<NotificationSettings>(value).ok());
                match parsed {
                    Some(settings) => {
                        self.notifications_apply_settings(settings);
                        let keep_error = std::mem::take(
                            &mut self.settings.notifications_ui.keep_error_on_load,
                        );
                        if !keep_error {
                            self.settings.notifications_ui.error = None;
                        }
                        self.ensure_notifications_push_loaded();
                    }
                    None => {
                        self.settings.notifications_loaded = false;
                        self.settings.notifications_ui.error = Some(
                            "Could not load notification settings. Close and reopen Settings to retry."
                                .into(),
                        );
                    }
                }
            }
            "notifications_save" => {
                if seq != self.settings.notifications_ui.save_seq {
                    return true;
                }
                if ok {
                    let parsed = result.and_then(|value| {
                        serde_json::from_value::<NotificationSettings>(value).ok()
                    });
                    if let Some(settings) = parsed {
                        self.notifications_apply_settings(settings);
                        self.settings.notifications_ui.error = None;
                        self.settings.notifications_ui.keep_error_on_load = false;
                        if self.tab == Tab::Settings {
                            self.shell.feedback = Some((Feedback::Saved, None));
                        }
                    }
                } else {
                    self.settings.notifications_loaded = false;
                    self.settings.notifications_ui.error =
                        Some(error.unwrap_or_else(|| "Settings request failed".into()));
                    self.settings.notifications_ui.keep_error_on_load = true;
                    self.settings_read_notifications();
                }
            }
            "notifications_test" => {
                if seq != self.settings.notifications_ui.test_seq {
                    return true;
                }
                self.settings.notifications_ui.test_pending = false;
                if ok {
                    let raised = result
                        .and_then(|value| {
                            serde_json::from_value::<NotificationTested>(value).ok()
                        })
                        .map(|tested| tested.raised)
                        .unwrap_or(true);
                    if raised {
                        self.settings.notifications_ui.test_sent = true;
                        self.settings.notifications_ui.error = None;
                    } else {
                        self.settings.notifications_ui.test_sent = false;
                        self.settings.notifications_ui.error =
                            Some("The test notification was not sent.".into());
                    }
                } else {
                    self.settings.notifications_ui.test_sent = false;
                    self.settings.notifications_ui.error =
                        Some(error.unwrap_or_else(|| "The test notification was not sent.".into()));
                }
            }
            _ => return false,
        }
        true
    }

    /// Feed a `notifications-changed` change to the native desktop queue.
    pub(crate) fn settings_notifications_on_change(&mut self, change: &NotificationChange) {
        if self.conn != ConnState::Live || !desktop::supported() {
            return;
        }
        let delivery = &mut self.settings.notifications_ui.desktop;
        match change {
            NotificationChange::Raised { notification } => {
                let now = delivery.clock();
                delivery.schedule(notification, now);
            }
            NotificationChange::Updated { notification } => {
                if !desktop::deliverable(notification) {
                    delivery.cancel(std::slice::from_ref(&notification.id));
                }
            }
            NotificationChange::Read { ids } | NotificationChange::Resolved { ids } => {
                delivery.cancel(ids);
            }
            NotificationChange::Reset => delivery.clear(),
            NotificationChange::Counts => {}
        }
    }

    /// Remove due native notifications for `now`. Public to the workspace so
    /// the shell's poll and the offline tests exercise the same gating.
    pub(crate) fn settings_notifications_take_desktop_due(
        &mut self,
        now: f64,
        focused: bool,
    ) -> Vec<desktop::NativeNotification> {
        if !desktop::supported() {
            return Vec::new();
        }
        self.settings
            .notifications_ui
            .desktop
            .take_due(now, focused)
    }

    pub(crate) fn settings_notifications_desktop_poll(
        &mut self,
        now: f64,
        focused: bool,
        tx: &mut rune::Tx,
    ) {
        let due = self.settings_notifications_take_desktop_due(now, focused);
        for note in due {
            desktop::deliver(note);
        }
        if let Some(deadline) = self.settings.notifications_ui.desktop.next_deadline() {
            tx.wake_after(std::time::Duration::from_secs_f64(
                (deadline - now).max(0.05),
            ));
        }
    }
}

/// Register the runtime waker used when browser push promises finish.
pub(crate) fn set_waker(waker: rune::Waker) {
    push::set_waker(waker);
}
