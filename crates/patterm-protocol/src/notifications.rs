//! Notifications: records of what needs the user, their unread counts, the
//! changes clients hear about, and agents' close requests.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// What raised a notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "notifications.ts")]
pub enum NotificationSource {
    /// An agent's own `notify_user` or close request.
    Mcp,
    Terminal,
    Integrated,
    Runtime,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "notifications.ts")]
pub enum NotificationKind {
    Attention,
    Permission,
    TurnFinished,
    Bell,
    Message,
    Failure,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS,
)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "notifications.ts")]
pub enum NotificationUrgency {
    Low,
    #[default]
    Normal,
    High,
}

/// Where a notification shows: only in the app, or also on the desktop and
/// subscribed phones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "notifications.ts")]
pub enum NotificationDelivery {
    InApp,
    All,
}

/// Child agents' records are for their parent: they mark the tab but never
/// toast.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "notifications.ts")]
pub enum NotificationAudience {
    User,
    Parent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "notifications.ts")]
pub struct NotificationRecord {
    pub id: String,
    pub project_id: Option<String>,
    pub process_id: Option<String>,
    pub session_id: Option<String>,
    pub source: NotificationSource,
    pub kind: NotificationKind,
    pub urgency: NotificationUrgency,
    pub delivery: NotificationDelivery,
    /// Raised while its project was snoozed: kept in the app, never toasted
    /// or pushed.
    pub held: bool,
    pub audience: NotificationAudience,
    pub routed_to_process_id: Option<String>,
    pub title: String,
    pub body: String,
    #[ts(type = "number")]
    pub occurrences: i64,
    pub created_at: String,
    pub updated_at: String,
    pub read_at: Option<String>,
    pub resolved_at: Option<String>,
    /// The client page it opens.
    pub url: String,
    /// Where it came from, for history lists. Null once the process is
    /// deleted.
    pub project_name: Option<String>,
    pub process_name: Option<String>,
    /// The paired host it was relayed from; absent for this host's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host: Option<String>,
}

/// `GET /api/notifications`: newest activity first. Pass the previous
/// page's `next_cursor` to page back; unlike offsets, cursors stay stable
/// while new records arrive.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "notifications.ts")]
pub struct NotificationListQuery {
    #[serde(default)]
    #[ts(optional)]
    pub project_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub process_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub include_resolved: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub unread_only: Option<bool>,
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub limit: Option<u32>,
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub offset: Option<u32>,
    #[serde(default)]
    #[ts(optional)]
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "notifications.ts")]
pub struct NotificationPage {
    pub items: Vec<NotificationRecord>,
    #[ts(type = "number")]
    pub total: i64,
    pub next_cursor: Option<String>,
}

/// Unread, unresolved notifications for one process (or a project's
/// process-less ones), for tab and project indicators.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "notifications.ts")]
pub struct NotificationUnread {
    pub process_id: Option<String>,
    pub project_id: Option<String>,
    #[ts(type = "number")]
    pub count: i64,
    pub urgency: NotificationUrgency,
    /// Its project is snoozed: it marks the tab but stays out of the tray's
    /// total.
    pub snoozed: bool,
    /// The newest unread notification's plain-text body.
    pub preview: Option<String>,
}

/// `GET /api/notifications/state`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "notifications.ts")]
pub struct NotificationState {
    pub unread: Vec<NotificationUnread>,
}

/// `POST /api/notifications/read`: the first of `ids`, `process_id`,
/// `session_id` and `all` that is set chooses the records.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "notifications.ts")]
pub struct NotificationRead {
    #[serde(default)]
    #[ts(optional)]
    pub ids: Option<Vec<String>>,
    #[serde(default)]
    #[ts(optional)]
    pub process_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub session_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub all: Option<bool>,
}

/// `POST /api/notifications/resolve`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "notifications.ts")]
pub struct NotificationResolve {
    #[serde(default)]
    #[ts(optional)]
    pub ids: Option<Vec<String>>,
    #[serde(default)]
    #[ts(optional)]
    pub process_id: Option<String>,
}

/// How many records a read or resolve changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "notifications.ts")]
pub struct NotificationsUpdated {
    #[ts(type = "number")]
    pub updated: u64,
}

/// A change to notification records, sent to every client as
/// `notifications-changed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "notifications.ts")]
pub enum NotificationChange {
    Raised {
        notification: NotificationRecord,
    },
    Updated {
        notification: NotificationRecord,
    },
    Read {
        ids: Vec<String>,
    },
    Resolved {
        ids: Vec<String>,
    },
    /// Unread totals changed, such as when a project was snoozed or woke.
    Counts,
    /// Cached notification views are stale: a paired host connected, left,
    /// was renamed, or its visibility changed. Read the list again.
    Reset,
}

/// Off, in the app only, or in the app plus desktop and push.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "notifications.ts")]
pub enum DeliveryLevel {
    Off,
    InApp,
    All,
}

/// The owner's notification settings (`notifications.v1`). Patterm reads
/// them to route notifications; Settings edits them (M5).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export_to = "notifications.ts")]
pub struct NotificationSettings {
    pub sources: NotificationSources,
    pub minimum_urgency: NotificationUrgency,
    pub toasts: bool,
    pub subagent_notifications: bool,
    /// Integrated turns that only report progress or wait on other agents
    /// stay in the app instead of toasting and pushing.
    pub quiet_routine_turns: bool,
    /// When the workday starts, as HH:MM local time.
    pub workday_start: String,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            sources: NotificationSources::default(),
            minimum_urgency: NotificationUrgency::Normal,
            toasts: true,
            subagent_notifications: true,
            quiet_routine_turns: false,
            workday_start: "09:00".to_owned(),
        }
    }
}

/// How far each kind of notification goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "notifications.ts")]
pub struct NotificationSources {
    pub agent_requests: DeliveryLevel,
    pub process_terminal: DeliveryLevel,
    pub integrated_permission: DeliveryLevel,
    pub integrated_turn_finished: DeliveryLevel,
    pub agent_failures: DeliveryLevel,
    pub process_failures: DeliveryLevel,
    pub process_bells: DeliveryLevel,
}

impl Default for NotificationSources {
    fn default() -> Self {
        Self {
            agent_requests: DeliveryLevel::All,
            process_terminal: DeliveryLevel::All,
            integrated_permission: DeliveryLevel::All,
            integrated_turn_finished: DeliveryLevel::All,
            agent_failures: DeliveryLevel::All,
            process_failures: DeliveryLevel::InApp,
            process_bells: DeliveryLevel::Off,
        }
    }
}

/// `POST /api/notifications/test`: whether a test notice was raised.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "notifications.ts")]
pub struct NotificationTested {
    pub raised: bool,
}

/// `POST /api/processes/{id}/close-request`: the user's answer to an agent
/// that asked to be closed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "notifications.ts")]
pub struct CloseRequestAnswer {
    pub decision: CloseRequestDecision,
    /// Typed into the agent when the user keeps it open with a reason.
    #[serde(default)]
    #[ts(optional)]
    pub feedback: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "notifications.ts")]
pub enum CloseRequestDecision {
    Close,
    KeepOpen,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export_to = "notifications.ts")]
pub enum CloseRequestAnswered {
    Closed { closed: Vec<String> },
    KeptOpen { kept_open: bool },
}
