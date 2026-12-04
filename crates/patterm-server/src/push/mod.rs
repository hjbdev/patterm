//! Web Push to the owner's phones and browsers, ported from `PushService`:
//! subscriptions, the VAPID key pair, and sending one notification to
//! every device.
//!
//! - **Keys.** `push-vapid.json` in the data directory, the TypeScript
//!   server's file read unchanged, so devices subscribed before the move
//!   keep working. It is made 0600 on first use and kept out of `app.db`,
//!   so database backups never carry the private key.
//! - **Subscriptions.** `push_subscriptions`; the authentication secret is
//!   sealed under `push_subscriptions/<id>/auth` (CONVENTIONS, "Sealed
//!   values"). One that won't open is skipped, never read as plain text.
//! - **Endpoints.** Only the browser vendors' push services, over HTTPS on
//!   443, so the server can't be pointed at arbitrary hosts. Redirects are
//!   not followed.
//! - **Failures.** A 404 or 410 removes the device at once; five failures
//!   in a row remove it too.
//!
//! When to send is `delivery`'s business.

pub mod delivery;
pub mod presence;
pub mod webpush;

use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL;
use futures_util::{StreamExt as _, TryStreamExt as _, stream};
use laravel::db;
use laravel::time::Timestamp;
use patterm_protocol::notifications::{NotificationRecord, NotificationUrgency};
use patterm_protocol::push::{PushSubscribe, PushSubscriptionSummary};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::database::APP;
use crate::mcp::refused;
use crate::secrets::Secrets;
use crate::time::now_iso;
use webpush::{MAX_PLAINTEXT, Vapid};

const KEYS_FILE: &str = "push-vapid.json";
pub(crate) const TABLE: &str = "push_subscriptions";
pub(crate) const SEALED_COLUMN: &str = "auth";
/// Browsers only hand out endpoints on their vendor's push service.
const PUSH_HOSTS: &[&str] = &[
    "fcm.googleapis.com",
    "android.googleapis.com",
    "updates.push.services.mozilla.com",
    "push.services.mozilla.com",
    "web.push.apple.com",
    "push.apple.com",
    "notify.windows.com",
];
const FAILURE_LIMIT: i64 = 5;
const CONCURRENT_SENDS: usize = 8;
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const ENDPOINT_LIMIT: usize = 2048;
const KEY_LIMIT: usize = 256;
const LABEL_LIMIT: usize = 120;

/// The Web Push service, an application instance.
pub struct Push {
    data_dir: PathBuf,
    /// Who the push services can contact about this server: the public
    /// origin when it is HTTPS, otherwise a placeholder address.
    subject: String,
    /// Loaded or made once; the lock keeps two first sends from each
    /// writing a pair.
    vapid: Mutex<Option<Arc<Vapid>>>,
    client: OnceLock<reqwest::Client>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VapidFile {
    public_key: String,
    private_key: String,
}

#[derive(db::FromRow)]
struct Row {
    id: String,
    endpoint: String,
    p256dh: String,
    auth: Vec<u8>,
}

#[derive(db::FromRow)]
struct Summary {
    id: String,
    endpoint: String,
    label: String,
    created_at: String,
    last_success_at: Option<String>,
    failure_count: i64,
}

impl From<Summary> for PushSubscriptionSummary {
    fn from(row: Summary) -> Self {
        Self {
            id: row.id,
            endpoint: row.endpoint,
            label: row.label,
            created_at: row.created_at,
            last_success_at: row.last_success_at,
            failure_count: row.failure_count,
        }
    }
}

/// What a push carries: only what the notification shows and where a
/// click goes. `public/sw.js` reads it.
#[derive(Serialize)]
struct Payload<'a> {
    id: &'a str,
    title: &'a str,
    body: String,
    url: &'a str,
    tag: &'a str,
    urgency: NotificationUrgency,
}

impl Push {
    pub fn new(data_dir: &Path, public_origin: &str) -> Self {
        let subject = if public_origin.starts_with("https://") {
            public_origin.to_owned()
        } else {
            "mailto:patterm@localhost".to_owned()
        };
        Self {
            data_dir: data_dir.to_owned(),
            subject,
            vapid: Mutex::new(None),
            client: OnceLock::new(),
        }
    }

    /// The public key browsers subscribe with.
    pub fn public_key(&self) -> laravel::Result<String> {
        Ok(self.vapid()?.public_key().to_owned())
    }

    /// Adds a device, or refreshes the keys and label of one already
    /// subscribed with that endpoint, keeping its ID.
    pub async fn subscribe(
        &self,
        input: PushSubscribe,
    ) -> laravel::Result<PushSubscriptionSummary> {
        let endpoint = input.endpoint;
        if endpoint.chars().count() > ENDPOINT_LIMIT {
            return Err(refused("endpoint is too long"));
        }
        check_endpoint(&endpoint)?;
        let (p256dh, auth) = (input.keys.p256dh, input.keys.auth);
        if [&p256dh, &auth]
            .iter()
            .any(|key| key.is_empty() || key.chars().count() > KEY_LIMIT)
        {
            return Err(refused("keys.p256dh and keys.auth are 1 to 256 characters"));
        }
        webpush::check_subscription(&p256dh, &auth).map_err(|error| refused(error.to_string()))?;
        let label = input.label.unwrap_or_default().trim().to_owned();
        if label.chars().count() > LABEL_LIMIT {
            return Err(refused(format!(
                "label is at most {LABEL_LIMIT} characters"
            )));
        }
        let vault = laravel::resolve::<Secrets>().await?.vault();
        // The secret is sealed to the row's ID, so the ID is settled in the
        // same writer transaction that writes it.
        db::transaction(async |_| {
            let connection = db::connection(APP)?;
            let existing: Option<String> = connection
                .query("select id from push_subscriptions where endpoint = ?")
                .bind(&endpoint)
                .scalar()
                .await?;
            let id = existing.unwrap_or_else(|| format!("push_{}", uuid::Uuid::new_v4()));
            let sealed = vault
                .seal_field(TABLE, &id, SEALED_COLUMN, &auth)
                .map_err(|error| laravel::Error::msg(error.to_string()))?;
            let row = connection
                .query(
                    "insert into push_subscriptions (id, endpoint, p256dh, auth, label, created_at)
                     values (?, ?, ?, ?, ?, ?)
                     on conflict(endpoint) do update set p256dh = excluded.p256dh,
                         auth = excluded.auth, label = excluded.label, failure_count = 0
                     returning id, endpoint, label, created_at, last_success_at, failure_count",
                )
                .bind(&id)
                .bind(&endpoint)
                .bind(&p256dh)
                .bind(&sealed)
                .bind(&label)
                .bind(now_iso())
                .update_returning_all_as::<Summary>()
                .await?
                .pop()
                .ok_or_else(|| laravel::Error::msg("Subscription save returned no row"))?;
            Ok(row.into())
        })
        .await
    }

    /// Removes a device by endpoint or ID.
    pub async fn unsubscribe(&self, endpoint: &str) -> laravel::Result<bool> {
        if endpoint.chars().count() > ENDPOINT_LIMIT {
            return Err(refused("endpoint is too long"));
        }
        let removed = db::connection(APP)?
            .query("delete from push_subscriptions where endpoint = ? or id = ?")
            .bind(endpoint)
            .bind(endpoint)
            .statement()
            .await?
            .rows_affected();
        Ok(removed > 0)
    }

    pub async fn list(&self) -> laravel::Result<Vec<PushSubscriptionSummary>> {
        Ok(db::connection(APP)?
            .query(
                "select id, endpoint, label, created_at, last_success_at, failure_count
                 from push_subscriptions order by created_at",
            )
            .select_as::<Summary>()
            .await?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    /// Sends `notification` to every device. A slow endpoint needn't hold
    /// up delivery to the other devices.
    pub async fn deliver(&self, notification: &NotificationRecord) -> laravel::Result<()> {
        let rows = db::connection(APP)?
            .query("select id, endpoint, p256dh, auth from push_subscriptions")
            .select_as::<Row>()
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let vapid = self.vapid()?;
        let vault = laravel::resolve::<Secrets>().await?.vault();
        // A newer notification for the same thread replaces one the device
        // hasn't received yet.
        let tag = notification
            .process_id
            .as_deref()
            .unwrap_or(&notification.id);
        let payload = payload(notification, tag)?;
        let topic: String = BASE64URL
            .encode(Sha256::digest(tag.as_bytes()))
            .chars()
            .take(32)
            .collect();
        let urgency = notification.urgency;
        stream::iter(rows)
            .map(|row| {
                let (vault, vapid, payload, topic) = (&vault, &vapid, &payload, &topic);
                async move {
                    let auth = match vault.open_field(TABLE, &row.id, SEALED_COLUMN, &row.auth) {
                        Ok(auth) => auth,
                        Err(_) => {
                            tracing::warn!(subscription = %row.id, "a push subscription's secret no longer opens; skipping it");
                            return Ok(());
                        }
                    };
                    let outcome = self.send(vapid, &row, &auth, payload, urgency, topic).await;
                    record(&row, outcome).await
                }
            })
            .buffer_unordered(CONCURRENT_SENDS)
            .try_collect()
            .await
    }

    async fn send(
        &self,
        vapid: &Vapid,
        row: &Row,
        auth: &str,
        payload: &[u8],
        urgency: NotificationUrgency,
        topic: &str,
    ) -> Sent {
        // Rows were checked when saved; one imported or edited since may not
        // be a push service's.
        let Ok(url) = check_endpoint(&row.endpoint) else {
            return Sent::Gone;
        };
        let Ok(body) = webpush::encrypt(&row.p256dh, auth, payload) else {
            return Sent::Failed(None);
        };
        let audience = url.origin().ascii_serialization();
        let Ok(authorization) =
            vapid.authorization(&audience, &self.subject, Timestamp::now().as_second())
        else {
            return Sent::Failed(None);
        };
        let (urgency, ttl) = match urgency {
            NotificationUrgency::Low => ("low", 60 * 60),
            NotificationUrgency::Normal => ("normal", 4 * 60 * 60),
            NotificationUrgency::High => ("high", 24 * 60 * 60),
        };
        let response = self
            .client()
            .post(url)
            .header("TTL", ttl.to_string())
            .header("Urgency", urgency)
            .header("Topic", topic)
            .header("Content-Encoding", "aes128gcm")
            .header("Content-Type", "application/octet-stream")
            .header("Authorization", authorization)
            .body(body)
            .send()
            .await;
        match response {
            Ok(response) if response.status().is_success() => Sent::Delivered,
            Ok(response) if matches!(response.status().as_u16(), 404 | 410) => Sent::Gone,
            Ok(response) => Sent::Failed(Some(response.status().as_u16())),
            Err(_) => Sent::Failed(None),
        }
    }

    fn client(&self) -> &reqwest::Client {
        self.client.get_or_init(|| {
            reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(SEND_TIMEOUT)
                .build()
                .expect("an HTTPS client builds once a TLS provider is installed")
        })
    }

    /// Loads `push-vapid.json`, making it on first use. A file that exists
    /// but doesn't read is refused rather than replaced, since replacing it
    /// would silently cut off every subscribed device.
    fn vapid(&self) -> laravel::Result<Arc<Vapid>> {
        let mut loaded = self
            .vapid
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(vapid) = loaded.as_ref() {
            return Ok(Arc::clone(vapid));
        }
        let path = self.data_dir.join(KEYS_FILE);
        let unreadable = || {
            laravel::Error::msg(format!(
                "Push keys in {KEYS_FILE} are unreadable; remove the file to generate new keys"
            ))
        };
        let vapid = match std::fs::read(&path) {
            Ok(saved) => {
                let saved: VapidFile = serde_json::from_slice(&saved).map_err(|_| unreadable())?;
                Vapid::from_base64(&saved.public_key, &saved.private_key)
                    .map_err(|_| unreadable())?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let (public_key, private_key) =
                    Vapid::generate().map_err(|error| laravel::Error::msg(error.to_string()))?;
                let json = serde_json::to_vec(&VapidFile {
                    public_key: public_key.clone(),
                    private_key: private_key.clone(),
                })?;
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path)?;
                file.write_all(&json)?;
                file.sync_all()?;
                Vapid::from_base64(&public_key, &private_key)
                    .map_err(|error| laravel::Error::msg(error.to_string()))?
            }
            Err(_) => return Err(unreadable()),
        };
        let vapid = Arc::new(vapid);
        *loaded = Some(Arc::clone(&vapid));
        Ok(vapid)
    }
}

enum Sent {
    Delivered,
    /// The push service says the subscription no longer exists.
    Gone,
    /// Anything else, with the status when there was one.
    Failed(Option<u16>),
}

/// The sealed auth changes on every subscription save. An older response
/// must not remove or change a refreshed device.
async fn record(row: &Row, sent: Sent) -> laravel::Result<()> {
    match sent {
        Sent::Delivered => {
            db::connection(APP)?
                .query(
                    "update push_subscriptions set last_success_at = ?, failure_count = 0
                     where id = ? and auth = ?",
                )
                .bind(now_iso())
                .bind(&row.id)
                .bind(&row.auth)
                .statement()
                .await?;
        }
        Sent::Gone => {
            let removed = db::connection(APP)?
                .query("delete from push_subscriptions where id = ? and auth = ?")
                .bind(&row.id)
                .bind(&row.auth)
                .statement()
                .await?
                .rows_affected();
            if removed > 0 {
                tracing::info!(subscription = %row.id, "a push service no longer knows a device");
            }
        }
        Sent::Failed(status) => {
            tracing::warn!(subscription = %row.id, status, "a push failed");
            db::transaction(async |_| {
                let connection = db::connection(APP)?;
                connection
                    .query(
                        "update push_subscriptions set failure_count = failure_count + 1
                         where id = ? and auth = ?",
                    )
                    .bind(&row.id)
                    .bind(&row.auth)
                    .statement()
                    .await?;
                connection
                    .query(
                        "delete from push_subscriptions where id = ? and auth = ? and failure_count >= ?",
                    )
                    .bind(&row.id)
                    .bind(&row.auth)
                    .bind(FAILURE_LIMIT)
                    .statement()
                    .await?;
                Ok(())
            })
            .await?;
        }
    }
    Ok(())
}

/// The payload, its body shortened if it wouldn't fit in one push.
fn payload(notification: &NotificationRecord, tag: &str) -> laravel::Result<Vec<u8>> {
    let mut body = notification.body.clone();
    loop {
        let json = serde_json::to_vec(&Payload {
            id: &notification.id,
            title: &notification.title,
            body: body.clone(),
            url: &notification.url,
            tag,
            urgency: notification.urgency,
        })?;
        if json.len() <= MAX_PLAINTEXT || body.is_empty() {
            return Ok(json);
        }
        // Drop at least the excess, on a character boundary, and mark it.
        let excess = json.len() - MAX_PLAINTEXT + '…'.len_utf8();
        let mut keep = body.trim_end_matches('…').len().saturating_sub(excess);
        while !body.is_char_boundary(keep) {
            keep -= 1;
        }
        body.truncate(keep);
        body.push('…');
        if keep == 0 {
            body.clear();
        }
    }
}

/// An endpoint on a known push service, over HTTPS on its default port
/// and without credentials.
fn check_endpoint(endpoint: &str) -> laravel::Result<url::Url> {
    let unsupported = || refused("Unsupported push service");
    let url = url::Url::parse(endpoint).map_err(|_| unsupported())?;
    let host = url
        .host_str()
        .map(str::to_ascii_lowercase)
        .ok_or_else(unsupported)?;
    let known = PUSH_HOSTS
        .iter()
        .any(|allowed| host == *allowed || host.ends_with(&format!(".{allowed}")));
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some_and(|port| port != 443)
        || !known
    {
        return Err(unsupported());
    }
    Ok(url)
}
