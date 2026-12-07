//! Opt-in usage telemetry, for finding the features nobody uses. It stays
//! off, and sends nothing, until the owner turns it on with a PostHog project
//! key. Calls are counted in memory and sent in batches each minute. Only
//! identifiers from Patterm's code are sent: tool, route and component
//! names. Never arguments, results, paths, names, or terminal and
//! conversation text.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::settings::{AppearanceSettings, WorkspaceLayout};
use patterm_protocol::telemetry::{
    TelemetryAccepted, TelemetryFeedback, TelemetryHost, TelemetryRecord, TelemetrySettings,
    TelemetrySettingsUpdate, is_uuid, project_key,
};
use patterm_protocol::usage::UsagePlanSettings;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::watch;

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::history::semantic::SemanticSearchSettings;
use crate::settings::{self, Setting};
use crate::time::now_iso;

const MAX_QUEUE: usize = 500;
const MAX_TALLIES: usize = 5000;
const FLUSH_EVERY: Duration = Duration::from_secs(60);
const INVENTORY_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// The stored settings. `installId` is a random ID made when telemetry is
/// turned on and forgotten when it is turned off, so each opt-in starts a
/// new, unlinked identity.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredTelemetry {
    pub enabled: bool,
    pub api_key: String,
    pub host: TelemetryHost,
    pub install_id: Option<String>,
}

impl Setting for StoredTelemetry {
    const KEY: &'static str = "telemetry.v1";
    const CHANGES: &'static [ChangeTopic] = &[ChangeTopic::Settings];
}

impl StoredTelemetry {
    /// Whether events may be sent.
    fn sends(&self) -> bool {
        self.enabled && !self.api_key.is_empty() && self.install_id.is_some()
    }

    /// Stored settings that no longer validate read as the defaults.
    fn checked(self) -> Self {
        let key_ok = project_key(&self.api_key).is_ok_and(|key| key == self.api_key);
        let id_ok = self.install_id.as_deref().is_none_or(is_uuid);
        if key_ok && id_ok {
            self
        } else {
            Self::default()
        }
    }
}

#[derive(Debug)]
struct Event {
    event: &'static str,
    properties: Map<String, Value>,
    timestamp: String,
}

#[derive(Debug)]
struct Tally {
    event: &'static str,
    properties: Map<String, Value>,
    count: u64,
    errors: u64,
    ms: f64,
}

#[derive(Debug, Default)]
struct State {
    current: StoredTelemetry,
    loaded: bool,
    tallies: HashMap<String, Tally>,
    queue: VecDeque<Event>,
    /// The first inventory waits for the first send, once every route is
    /// registered.
    inventory_pending: bool,
}

/// The telemetry service, one per application.
#[derive(Debug)]
pub struct Telemetry {
    state: Mutex<State>,
    /// Mirrors whether events may be sent, for the call observers.
    enabled: AtomicBool,
    /// The API routes, as `METHOD /path`, for the inventory.
    channels: Mutex<Vec<String>>,
    /// One send at a time; shutdown waits for it.
    sending: tokio::sync::Mutex<()>,
    /// Held while consent changes, and while a send gathers and submits what
    /// it sends, so nothing goes out under another opt-in, to an old key or
    /// host, or after opting out. A send is bounded, so an opt-out waits at
    /// most that long.
    consent: tokio::sync::Mutex<()>,
    stop: watch::Sender<bool>,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            enabled: AtomicBool::new(false),
            channels: Mutex::default(),
            sending: tokio::sync::Mutex::new(()),
            consent: tokio::sync::Mutex::new(()),
            stop: watch::channel(false).0,
        }
    }
}

impl Telemetry {
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_channels(&self, channels: Vec<String>) {
        if let Ok(mut held) = self.channels.lock() {
            *held = channels;
        }
    }

    fn lock(&self) -> AppResult<std::sync::MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| AppError::msg("the telemetry state is poisoned"))
    }

    async fn load(&self, db: &Database) -> AppResult<()> {
        if self.lock()?.loaded {
            return Ok(());
        }
        let stored = settings::read::<StoredTelemetry>(db).await?.checked();
        let mut state = self.lock()?;
        if !state.loaded {
            self.enabled.store(stored.sends(), Ordering::Relaxed);
            state.current = stored;
            state.loaded = true;
        }
        Ok(())
    }

    /// `epoch` names this opt-in. Clients send it with their counts, so
    /// counts made under an earlier opt-in, or while it was off, are refused.
    pub async fn settings(&self, db: &Database) -> AppResult<TelemetrySettings> {
        self.load(db).await?;
        Ok(view(&self.lock()?.current))
    }

    pub async fn update(
        &self,
        app: &App,
        input: TelemetrySettingsUpdate,
    ) -> AppResult<TelemetrySettings> {
        let _consent = self.consent.lock().await;
        self.load(&app.db).await?;
        let previous = self.lock()?.current.clone();
        let turning_on = input.enabled && !previous.enabled;
        let enabled = input.enabled && !input.api_key.is_empty();
        let install_id = enabled.then(|| match previous.install_id {
            Some(id) if !turning_on => id,
            _ => uuid::Uuid::new_v4().to_string(),
        });
        let stored = StoredTelemetry {
            enabled,
            api_key: input.api_key,
            host: input.host,
            install_id,
        };
        settings::store(
            &app.db,
            StoredTelemetry::KEY,
            &serde_json::to_string(&stored)?,
        )
        .await?;
        let settings = {
            let mut state = self.lock()?;
            if !enabled || turning_on {
                state.tallies.clear();
                state.queue.clear();
                state.inventory_pending = false;
            }
            self.enabled.store(stored.sends(), Ordering::Relaxed);
            state.current = stored;
            if enabled && turning_on {
                capture(&mut state, "telemetry_enabled", Map::new());
                state.inventory_pending = true;
            }
            view(&state.current)
        };
        settings::announce(app, StoredTelemetry::CHANGES).await;
        Ok(settings)
    }

    /// Counts one use. Repeated uses are sent as one event with a count.
    pub fn count(&self, event: &'static str, properties: Map<String, Value>, ok: bool, ms: f64) {
        if !self.enabled() {
            return;
        }
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if let Some(tally) = tally(&mut state, event, properties) {
            tally.count += 1;
            if !ok {
                tally.errors += 1;
            }
            tally.ms += ms;
        }
    }

    /// What a client counted: clicks, page views, and time on each page.
    pub async fn record(&self, app: &App, input: TelemetryRecord) -> AppResult<TelemetryAccepted> {
        self.load(&app.db).await?;
        let mut state = self.lock()?;
        if !self.enabled() || state.current.install_id.as_deref() != Some(input.epoch.as_str()) {
            return Ok(TelemetryAccepted { accepted: false });
        }
        let with_client = |key: &str, value: &str| {
            let mut properties = Map::new();
            properties.insert(key.to_owned(), json!(value));
            if let Some(version) = &input.app_version {
                properties.insert("client_version".into(), json!(version));
            }
            properties
        };
        for (feature, count) in &input.clicks {
            add(
                &mut state,
                "ui_clicked",
                with_client("feature", feature),
                u64::from(*count),
                0.0,
            );
        }
        for (command, count) in &input.commands {
            add(
                &mut state,
                "command_run",
                with_client("command", command),
                u64::from(*count),
                0.0,
            );
        }
        for (page, count) in &input.views {
            add(
                &mut state,
                "page_viewed",
                with_client("page", page),
                u64::from(*count),
                0.0,
            );
        }
        for (page, seconds) in &input.seconds {
            add(
                &mut state,
                "page_time",
                with_client("page", page),
                0,
                seconds * 1000.0,
            );
        }
        if let Some(components) = &input.components {
            let mut properties = Map::new();
            let sorted: std::collections::BTreeSet<&String> = components.iter().collect();
            properties.insert("components".into(), json!(sorted));
            if let Some(version) = &input.app_version {
                properties.insert("client_version".into(), json!(version));
            }
            capture(&mut state, "ui_inventory", properties);
        }
        Ok(TelemetryAccepted { accepted: true })
    }

    pub async fn feedback(
        &self,
        app: &App,
        input: TelemetryFeedback,
    ) -> AppResult<TelemetryAccepted> {
        self.load(&app.db).await?;
        if !self.enabled() {
            return Ok(TelemetryAccepted { accepted: false });
        }
        let mut properties = Map::new();
        properties.insert("sentiment".into(), json!(input.sentiment));
        properties.insert("feature".into(), json!(input.feature));
        properties.insert(
            "note".into(),
            if input.note.is_empty() {
                Value::Null
            } else {
                json!(input.note)
            },
        );
        capture(&mut *self.lock()?, "feedback", properties);
        Ok(TelemetryAccepted { accepted: true })
    }

    /// Sends what was counted. A failed send is dropped rather than retried,
    /// so an unreachable host never builds a backlog.
    pub async fn flush(&self, app: &App) {
        let _sending = self.sending.lock().await;
        if let Err(error) = self.send(app).await {
            tracing::debug!(%error, "telemetry was not sent");
        }
    }

    /// Gathers and sends under the consent lock, to the opt-in in force.
    async fn send(&self, app: &App) -> AppResult<()> {
        self.load(&app.db).await?;
        let _consent = self.consent.lock().await;
        let (epoch, inventory) = {
            let mut state = self.lock()?;
            if !self.enabled() {
                state.tallies.clear();
                state.queue.clear();
                return Ok(());
            }
            (
                state.current.install_id.clone(),
                std::mem::take(&mut state.inventory_pending),
            )
        };
        if inventory {
            self.capture_inventory(app, epoch.as_deref()).await;
        }
        let (batch, current) = {
            let mut state = self.lock()?;
            if !self.admits(&state, epoch.as_deref()) {
                return Ok(());
            }
            let now = now_iso();
            let tallies: Vec<Tally> = state.tallies.drain().map(|(_, tally)| tally).collect();
            for tally in tallies {
                let mut properties = tally.properties;
                if tally.event == "page_time" {
                    properties.insert("seconds".into(), json!((tally.ms / 1000.0).round()));
                } else {
                    properties.insert("count".into(), json!(tally.count));
                    properties.insert("errors".into(), json!(tally.errors));
                    if tally.ms != 0.0 {
                        properties.insert("total_ms".into(), json!(tally.ms.round()));
                        #[allow(clippy::cast_precision_loss, reason = "counts stay far below 2^52")]
                        let mean = (tally.ms / tally.count as f64).round();
                        properties.insert("mean_ms".into(), json!(mean));
                    }
                }
                state.queue.push_back(Event {
                    event: tally.event,
                    properties,
                    timestamp: now.clone(),
                });
            }
            if state.queue.is_empty() {
                return Ok(());
            }
            (
                state.queue.drain(..).collect::<Vec<_>>(),
                state.current.clone(),
            )
        };
        let Some(distinct_id) = current.install_id.clone() else {
            return Ok(());
        };
        let context = context();
        let events = batch.len();
        let body = json!({
            "api_key": current.api_key,
            "batch": batch.into_iter().map(|event| {
                let mut properties = context.clone();
                properties.extend(event.properties);
                properties.insert("$process_person_profile".into(), json!(false));
                properties.insert("$geoip_disable".into(), json!(true));
                json!({
                    "event": event.event,
                    "timestamp": event.timestamp,
                    "distinct_id": distinct_id,
                    "properties": properties,
                })
            }).collect::<Vec<_>>(),
        });
        match app
            .http
            .post(format!("{}/batch/", current.host.url()))
            .json(body)
            .total_timeout(Duration::from_secs(10))
            .send()
            .await
        {
            Ok(response) if !response.successful() => {
                tracing::debug!(
                    status = response.status().as_u16(),
                    events,
                    "telemetry.send_failed"
                );
            }
            Ok(_) => {}
            Err(error) => tracing::debug!(%error, events, "telemetry.send_failed"),
        }
        Ok(())
    }

    /// Whether `epoch` is the opt-in in force, with a key and an ID.
    fn admits(&self, state: &State, epoch: Option<&str>) -> bool {
        self.enabled()
            && state.current.sends()
            && epoch.is_some()
            && state.current.install_id.as_deref() == epoch
    }

    /// Takes the inventory for `epoch`, and keeps it only while that opt-in
    /// is in force. Callers hold the consent lock.
    async fn capture_inventory(&self, app: &App, epoch: Option<&str>) {
        match self.inventory(app).await {
            Ok((inventory, records)) => {
                let Ok(mut state) = self.lock() else {
                    return;
                };
                if !self.admits(&state, epoch) {
                    return;
                }
                capture(&mut state, "feature_inventory", inventory);
                capture(&mut state, "record_counts", records);
            }
            Err(error) => tracing::debug!(%error, "telemetry.inventory_failed"),
        }
    }

    async fn inventory(&self, app: &App) -> AppResult<(Map<String, Value>, Map<String, Value>)> {
        let tools: Vec<&str> = app.mcp_tools.names().collect();
        let mut channels = self
            .channels
            .lock()
            .map_err(|_| AppError::msg("the telemetry channels are poisoned"))?
            .clone();
        channels.sort();
        let mut inventory = Map::new();
        inventory.insert("tools".into(), json!(tools));
        inventory.insert("channels".into(), json!(channels));
        inventory.insert(
            "settings_changed".into(),
            json!(changed_settings(&app.db).await?),
        );
        Ok((inventory, record_counts(&app.db).await?))
    }

    /// Ends the send loop after any send under way, then sends what is left.
    pub async fn stop(&self, app: &App) {
        self.stop.send_replace(true);
        self.flush(app).await;
    }

    /// Sends each minute and takes an inventory each day.
    pub async fn run(&self, app: &App) {
        let mut stop = self.stop.subscribe();
        if let Err(error) = self.load(&app.db).await {
            tracing::debug!(%error, "telemetry settings did not load");
        }
        if let Ok(mut state) = self.lock() {
            state.inventory_pending = true;
        }
        let mut flush = tokio::time::interval(FLUSH_EVERY);
        let mut inventory = tokio::time::interval(INVENTORY_EVERY);
        flush.tick().await;
        inventory.tick().await;
        loop {
            tokio::select! {
                () = async {
                    let _ = stop.wait_for(|stopped| *stopped).await;
                } => return,
                _ = flush.tick() => self.flush(app).await,
                _ = inventory.tick() => {
                    let _consent = self.consent.lock().await;
                    let epoch = self.lock().ok().and_then(|state| state.current.install_id.clone());
                    if self.enabled() {
                        self.capture_inventory(app, epoch.as_deref()).await;
                    }
                }
            }
        }
    }
}

/// Counts an agent's tool call by name, namespace, harness and role.
pub fn observe_tool(
    app: &App,
    tool: &crate::mcp::registry::Tool,
    caller: &crate::mcp::callers::Caller,
    ok: bool,
    started: std::time::Instant,
) {
    let telemetry = &app.telemetry;
    if !telemetry.enabled() || tool.namespace == "telemetry" {
        return;
    }
    let mut properties = Map::new();
    properties.insert("tool".into(), json!(tool.name));
    properties.insert("namespace".into(), json!(tool.namespace));
    properties.insert("caller".into(), json!("agent"));
    properties.insert("harness".into(), json!(caller.harness));
    properties.insert("role".into(), json!(caller.session_role));
    telemetry.count(
        "tool_called",
        properties,
        ok,
        started.elapsed().as_secs_f64() * 1000.0,
    );
}

fn view(stored: &StoredTelemetry) -> TelemetrySettings {
    TelemetrySettings {
        enabled: stored.enabled,
        api_key: stored.api_key.clone(),
        host: stored.host,
        epoch: if stored.sends() {
            stored.install_id.clone()
        } else {
            None
        },
    }
}

fn capture(state: &mut State, event: &'static str, properties: Map<String, Value>) {
    if state.queue.len() >= MAX_QUEUE {
        state.queue.pop_front();
    }
    state.queue.push_back(Event {
        event,
        properties,
        timestamp: now_iso(),
    });
}

fn tally<'a>(
    state: &'a mut State,
    event: &'static str,
    properties: Map<String, Value>,
) -> Option<&'a mut Tally> {
    let key = format!("{event}\u{0}{}", Value::Object(properties.clone()));
    if !state.tallies.contains_key(&key) && state.tallies.len() >= MAX_TALLIES {
        return None;
    }
    Some(state.tallies.entry(key).or_insert(Tally {
        event,
        properties,
        count: 0,
        errors: 0,
        ms: 0.0,
    }))
}

fn add(
    state: &mut State,
    event: &'static str,
    properties: Map<String, Value>,
    count: u64,
    ms: f64,
) {
    if let Some(tally) = tally(state, event, properties) {
        tally.count += count;
        tally.ms += ms;
    }
}

/// Properties sent with every event. The Rust server has no release install
/// yet, so its version reads `source`, as an unreleased TypeScript build did.
fn context() -> Map<String, Value> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let mut context = Map::new();
    context.insert("app_version".into(), json!("source"));
    context.insert("runtime".into(), json!("server"));
    context.insert("os".into(), json!(os));
    context
}

/// Dotted paths of settings that differ from their defaults, without
/// values, so telemetry can tell which options are ever chosen.
async fn changed_settings(db: &Database) -> AppResult<Vec<String>> {
    let sections = [
        ("appearance", section::<AppearanceSettings>(db).await?),
        ("workspace_layout", section::<WorkspaceLayout>(db).await?),
        ("usage_plans", section::<UsagePlanSettings>(db).await?),
        (
            "semantic_search",
            section::<SemanticSearchSettings>(db).await?,
        ),
    ];
    let mut changed = Vec::new();
    for (name, (value, fallback)) in sections {
        changed_paths(name, &value, &fallback, &mut changed);
    }
    changed.sort();
    Ok(changed)
}

async fn section<S: Setting>(db: &Database) -> AppResult<(Value, Value)> {
    Ok((
        serde_json::to_value(settings::read::<S>(db).await?)?,
        serde_json::to_value(S::default())?,
    ))
}

fn changed_paths(path: &str, value: &Value, fallback: &Value, changed: &mut Vec<String>) {
    if let (Value::Object(value), Value::Object(fallback)) = (value, fallback) {
        let keys: std::collections::BTreeSet<&String> =
            value.keys().chain(fallback.keys()).collect();
        for key in keys {
            changed_paths(
                &format!("{path}.{key}"),
                value.get(key).unwrap_or(&Value::Null),
                fallback.get(key).unwrap_or(&Value::Null),
                changed,
            );
        }
    } else if value != fallback {
        changed.push(path.to_owned());
    }
}

/// Row counts for each app table, which show the features that hold data.
async fn record_counts(db: &Database) -> AppResult<Map<String, Value>> {
    let tables: Vec<String> = sqlx::query_scalar(
        "select name from sqlite_master where type = 'table' and name not like 'sqlite_%'
         and name not in ('migrations', '_sqlx_migrations', 'settings') order by name",
    )
    .fetch_all(db.read())
    .await?;
    let mut counts = BTreeMap::new();
    for table in tables {
        if !table
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            continue;
        }
        let count: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "select count(*) from \"{table}\""
        )))
        .fetch_optional(db.read())
        .await?;
        counts.insert(format!("records_{table}"), json!(count.unwrap_or(0)));
    }
    Ok(counts.into_iter().collect())
}
