//! Web Push to the owner's devices, and the presence that decides when it
//! is sent: only while no client is visible and focused.

use serde::{Deserialize, Serialize};

/// `GET /api/push/key`: the VAPID public key a browser subscribes with,
/// base64url.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushPublicKey {
    pub public_key: String,
}

/// `POST /api/push/subscriptions`: a browser's `PushSubscription.toJSON()`
/// and a label for the device. Other fields it carries, such as
/// `expirationTime`, are ignored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSubscribe {
    pub endpoint: String,
    pub keys: PushSubscriptionKeys,
    #[serde(default)]
    pub label: Option<String>,
}

/// The subscription's ECDH public key and authentication secret, base64url.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSubscriptionKeys {
    pub p256dh: String,
    pub auth: String,
}

/// A subscribed device, without its keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSubscriptionSummary {
    pub id: String,
    pub endpoint: String,
    pub label: String,
    pub created_at: String,
    pub last_success_at: Option<String>,
    pub failure_count: i64,
}

/// `DELETE /api/push/subscriptions`: a device by endpoint or ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushUnsubscribe {
    pub endpoint: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushUnsubscribed {
    pub removed: bool,
}

/// `patterm:presence:update`: whether the client is in view, and its page.
/// It lasts as long as the socket, so clients send it again on reconnecting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceUpdate {
    pub visible: bool,
    pub focused: bool,
    #[serde(default)]
    pub route: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceUpdated {
    pub ok: bool,
}
