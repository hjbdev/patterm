//! Settings › Usage: subscription prices, billing currency, the hand-entered
//! dollar rate and runaway quota alerts (`UsagePlanSettings.vue`).
//!
//! The page reads and writes `/api/settings/usage-plans` on the host chosen in
//! Settings. Reads and writes are fenced to that host; a debounced write keeps
//! the pin taken when it was typed, refuses to fall back to this host when the
//! page moved or the peer is down, and is dropped rather than replayed across a
//! host switch, disconnect or sign-in change.

use patterm_protocol::usage::{PlanPrices, UsagePlanSettings};
use rune::{TextEdit, Tx};
use serde_json::Value;

use crate::net::NetCommand;
use crate::state::hosts::{HostList, HostPin, HostScope};
use crate::state::{AppState, ConnState};

/// Request id inside the `settings:` namespace for the read.
pub const USAGE_PLANS_ID: &str = "usage_plans";
/// Request id inside the `settings:` namespace for the whole-setting save.
pub const USAGE_SAVE_ID: &str = "usage_plans_save";
/// The endpoint both requests use.
pub const USAGE_PLANS_PATH: &str = "/api/settings/usage-plans";
/// `persistAfterTyping` in `UsagePlanSettings.vue`: 600 ms after the last key.
const SAVE_DEBOUNCE_SECONDS: f64 = 0.6;
/// `UsagePlanSettings` and the server's validator: prices 0..=100000, rate > 0..=100000.
const MAX_AMOUNT: f64 = 100_000.0;

/// A blank text field, or a finite amount within the protocol's range.
fn parse_price(text: &str) -> Option<Option<f64>> {
    let raw = text.trim();
    if raw.is_empty() {
        return Some(None);
    }
    let value: f64 = raw.parse().ok()?;
    (value.is_finite() && (0.0..=MAX_AMOUNT).contains(&value)).then_some(Some(value))
}

fn parse_rate(text: &str) -> Option<f64> {
    let value: f64 = text.trim().parse().ok()?;
    (value.is_finite() && value > 0.0 && value <= MAX_AMOUNT).then_some(value)
}

/// A number as the number-input model shows it: whole numbers without `.0`.
fn number_text(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn price_text(price: Option<f64>) -> String {
    price.map_or_else(String::new, number_text)
}

/// Settings › Usage page state.
#[derive(Clone, Debug)]
pub struct UsagePlanUiState {
    /// True once the host's values have arrived (or for the offline demo fixture).
    pub loaded: bool,
    pub currency: TextEdit,
    pub usd_rate: TextEdit,
    pub claude: TextEdit,
    pub codex: TextEdit,
    pub agy: TextEdit,
    /// The switch reads checked until its value loads (`draft?.runawayAlerts ?? true`).
    pub runaway_alerts: bool,
    /// Monotonic local-edit counter: a read reply that started before an edit is dropped.
    edit_seq: u64,
    read_pending: bool,
    read_edit_seq: u64,
    /// A whole-setting save is on the wire; further edits wait for its reply.
    saving: bool,
    /// The latest draft has changes not yet sent.
    dirty: bool,
    /// Logical-clock deadline for the typing debounce, and the host it was typed on.
    pending_at: Option<f64>,
    pending_pin: Option<HostPin>,
}

impl Default for UsagePlanUiState {
    fn default() -> Self {
        Self {
            loaded: false,
            currency: TextEdit::new(""),
            usd_rate: TextEdit::new(""),
            claude: TextEdit::new(""),
            codex: TextEdit::new(""),
            agy: TextEdit::new(""),
            runaway_alerts: true,
            edit_seq: 0,
            read_pending: false,
            read_edit_seq: 0,
            saving: false,
            dirty: false,
            pending_at: None,
            pending_pin: None,
        }
    }
}

impl UsagePlanUiState {
    /// Fixtures for the offline demo, with the Claude plan priced to match the demo summary.
    pub fn demo() -> Self {
        let mut state = Self::default();
        let mut settings = UsagePlanSettings::default();
        settings.plans.claude = Some(90.0);
        state.loaded_from(&settings);
        state
    }

    /// Install values loaded from the server (or the demo fixture).
    pub fn loaded_from(&mut self, settings: &UsagePlanSettings) {
        self.loaded = true;
        self.currency = TextEdit::new(settings.currency.as_str());
        self.usd_rate = TextEdit::new(number_text(settings.usd_rate));
        self.claude = TextEdit::new(price_text(settings.plans.claude));
        self.codex = TextEdit::new(price_text(settings.plans.codex));
        self.agy = TextEdit::new(price_text(settings.plans.agy));
        self.runaway_alerts = settings.runaway_alerts;
        self.pending_at = None;
        self.pending_pin = None;
        self.dirty = false;
        self.saving = false;
        self.read_pending = false;
    }

    /// Drop every host's values, drafts and owed saves. Used on host switches,
    /// disconnects, sign-in changes and leaving a paired host's settings.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The billing currency shown beside a price input (`draft?.currency ?? ''`).
    pub fn currency_label(&self) -> String {
        self.currency.text.trim().to_uppercase()
    }

    /// The whole setting as the server expects it, or `None` while the draft is
    /// incomplete/invalid (such as a partial currency or a half-typed number);
    /// like Vue's persist guard, nothing is sent while that is so.
    pub(super) fn draft(&self) -> Option<UsagePlanSettings> {
        if !self.loaded {
            return None;
        }
        let currency = self.currency.text.trim().to_uppercase();
        if currency.len() != 3 || !currency.bytes().all(|byte| byte.is_ascii_uppercase()) {
            return None;
        }
        let usd_rate = parse_rate(&self.usd_rate.text)?;
        Some(UsagePlanSettings {
            currency,
            usd_rate,
            plans: PlanPrices {
                claude: parse_price(&self.claude.text)?,
                codex: parse_price(&self.codex.text)?,
                agy: parse_price(&self.agy.text)?,
            },
            runaway_alerts: self.runaway_alerts,
        })
    }

    pub(super) fn any_focused(&self) -> bool {
        self.currency.focused
            || self.usd_rate.focused
            || self.claude.focused
            || self.codex.focused
            || self.agy.focused
    }

    /// Cancel a pending debounce without sending: used when Settings is left.
    pub(super) fn cancel_pending(&mut self) {
        self.pending_at = None;
        self.pending_pin = None;
        self.dirty = false;
    }

    pub(super) fn has_unsaved_edits(&self) -> bool {
        self.saving || self.dirty || self.pending_at.is_some()
    }
}

/// The read request for the host Settings shows, fenced so a reply from an older
/// host choice or connection never lands.
pub(super) fn usage_read_command(scope: &HostScope) -> NetCommand {
    NetCommand::HttpGet {
        id: scope.fence(&format!("settings:{USAGE_PLANS_ID}")),
        path: scope.path(USAGE_PLANS_PATH),
    }
}

/// The whole-setting `PUT` request, fenced to the host choice and aimed at `path`
/// (from `host_write_path`, so a pinned paired host never falls back to this one).
pub(super) fn usage_save_command(
    scope: &HostScope,
    path: String,
    body: &UsagePlanSettings,
) -> NetCommand {
    NetCommand::HttpPut {
        id: scope.fence(&format!("settings:{USAGE_SAVE_ID}")),
        path,
        body: serde_json::to_value(body).ok(),
    }
}

impl AppState {
    /// Read the chosen host's usage plan settings, once per request. A background
    /// refresh leaves an unsaved draft alone; switching hosts resets first so the
    /// replacement read is admitted.
    pub(super) fn settings_read_usage_plans(&mut self) {
        if self.conn != ConnState::Live || self.settings.usage.read_pending {
            return;
        }
        if self.settings.usage.loaded && self.settings.usage.has_unsaved_edits() {
            return;
        }
        self.settings.usage.read_pending = true;
        self.settings.usage.read_edit_seq = self.settings.usage.edit_seq;
        let cmd = usage_read_command(&self.settings.host);
        self.settings_send(cmd);
    }

    /// Where a usage write pinned to `pin` goes, or `None` after refusing it: the
    /// page moved to another host since, or the pinned paired host (or this
    /// connection) is down. A refused write never falls back to this host and
    /// leaves the page's values untouched.
    fn settings_usage_write_path(&mut self, pin: &HostPin, path: &str) -> Option<String> {
        let remote_down = pin.host.is_some() && !self.settings_live();
        let target = self
            .host_write_path(HostList::Connected, &self.settings.host, pin, path)
            .filter(|_| !remote_down);
        if target.is_none() {
            self.settings.error = Some(match pin.host.as_deref() {
                Some(host) if self.settings.host.holds(pin) => {
                    format!("{host} isn't connected, so nothing was changed.")
                }
                _ => "Settings moved to another host, so nothing was changed.".into(),
            });
        }
        target
    }

    /// Values changed in one of the text fields: normalize an ASCII currency's
    /// case in place, note the edit and debounce a save when the draft is valid.
    pub fn settings_usage_text_changed(&mut self, tx: &mut Tx) {
        let now = tx.clock();
        self.settings_usage_edited_at(now);
        if let Some(at) = self.settings.usage.pending_at {
            tx.wake_at(at);
        }
    }

    /// [`AppState::settings_usage_text_changed`] on the logical clock, without
    /// scheduling a wake (the poll hook schedules the remaining time).
    pub(super) fn settings_usage_edited_at(&mut self, now: f64) {
        let live = self.conn == ConnState::Live;
        let pin = self.settings.host.pin();
        let st = &mut self.settings.usage;
        if st.currency.text.is_ascii()
            && st
                .currency
                .text
                .bytes()
                .any(|byte| byte.is_ascii_lowercase())
        {
            st.currency.text.make_ascii_uppercase();
        }
        st.edit_seq = st.edit_seq.wrapping_add(1);
        st.pending_at = None;
        st.pending_pin = None;
        if !live {
            // Offline demo keeps the local draft; there is no server to tell.
            st.dirty = false;
            return;
        }
        if !st.loaded || st.draft().is_none() {
            // Vue skips persisting an invalid currency/rate; keep the local text.
            st.dirty = false;
            return;
        }
        st.dirty = true;
        st.pending_pin = Some(pin);
        st.pending_at = Some(now + SAVE_DEBOUNCE_SECONDS);
    }

    /// Flush the typing debounce now (`@blur` / Return), sending the latest whole
    /// draft if it is valid. No-op without a pending edit.
    pub fn settings_usage_flush_typing(&mut self) {
        if self.conn != ConnState::Live {
            self.settings.usage.cancel_pending();
            return;
        }
        if self.settings.usage.pending_at.is_none() && !self.settings.usage.dirty {
            return;
        }
        self.settings.usage.pending_at = None;
        self.settings_usage_save_now();
    }

    /// Send the latest whole draft when no save is in flight, serialized one at a
    /// time like Vue's `saving` promise chain. A new edit made while a save is in
    /// flight waits for its reply; a failure never retries or replays.
    pub(super) fn settings_usage_save_now(&mut self) {
        if self.conn != ConnState::Live {
            self.settings.usage.cancel_pending();
            return;
        }
        if self.settings.usage.saving {
            return;
        }
        let Some(body) = self.settings.usage.draft() else {
            self.settings.usage.cancel_pending();
            return;
        };
        let pin = self
            .settings
            .usage
            .pending_pin
            .clone()
            .unwrap_or_else(|| self.settings.host.pin());
        let Some(path) = self.settings_usage_write_path(&pin, USAGE_PLANS_PATH) else {
            self.settings.usage.cancel_pending();
            return;
        };
        self.settings.usage.pending_at = None;
        self.settings.usage.pending_pin = None;
        self.settings.usage.dirty = false;
        self.settings.usage.saving = true;
        let cmd = usage_save_command(&self.settings.host, path, &body);
        self.settings_send(cmd);
    }

    /// Settings › Usage: the runaway quota alert switch. A live write checks the
    /// pinned host is still connected before changing what the page shows, as
    /// MCP's toggle does.
    pub fn settings_usage_toggle_alerts(&mut self) {
        if self.conn == ConnState::Live && !self.settings.usage.loaded {
            self.settings.error =
                Some("Still loading usage plan settings — retrying from server".into());
            return;
        }
        if self.conn == ConnState::Live {
            let pin = self.settings.host.pin();
            if self
                .settings_usage_write_path(&pin, USAGE_PLANS_PATH)
                .is_none()
            {
                return;
            }
            self.settings.usage.runaway_alerts = !self.settings.usage.runaway_alerts;
            self.settings.usage.edit_seq = self.settings.usage.edit_seq.wrapping_add(1);
            self.settings.usage.pending_at = None;
            self.settings.usage.pending_pin = Some(pin);
            let valid = self.settings.usage.draft().is_some();
            self.settings.usage.dirty = valid;
            self.settings_usage_save_now();
        } else if self.conn == ConnState::Demo {
            // Offline demo: local state is the story.
            self.settings.usage.runaway_alerts = !self.settings.usage.runaway_alerts;
            self.settings.usage.edit_seq = self.settings.usage.edit_seq.wrapping_add(1);
        }
    }

    /// Logical-clock poll for the typing debounce. Wired from `AppState::poll`.
    pub(crate) fn settings_usage_poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        let Some(at) = self.settings.usage.pending_at else {
            return false;
        };
        if now >= at {
            self.settings.usage.pending_at = None;
            self.settings_usage_save_now();
            true
        } else {
            tx.wake_at(at);
            false
        }
    }

    /// Leaving Settings cancels an unsent debounce; a paired host's data is reset by
    /// `settings_drop_host_data` instead. Nothing typed before is replayed later.
    pub(super) fn settings_usage_on_leave(&mut self) {
        self.settings.usage.cancel_pending();
    }

    /// A disconnect/auth change forgets the host's draft and any owed load, so a
    /// reconnect loads fresh values and never replays an edit.
    pub(crate) fn settings_usage_on_disconnect(&mut self) {
        self.settings.usage.reset();
    }

    /// The new epoch's read after reconnect starts clean; old replies are fenced out.
    pub(super) fn settings_usage_on_connected(&mut self) {
        self.settings.usage.reset();
    }

    /// Reply to a fenced settings usage read/save, already admitted by the host scope.
    pub(super) fn settings_usage_on_reply(
        &mut self,
        kind: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        match kind {
            USAGE_PLANS_ID => self.settings_usage_on_read_reply(ok, result, error),
            USAGE_SAVE_ID => self.settings_usage_on_save_reply(ok, error),
            _ => {}
        }
    }

    fn settings_usage_on_read_reply(
        &mut self,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        if self.conn != ConnState::Live {
            return;
        }
        if !self.settings.usage.read_pending {
            return;
        }
        self.settings.usage.read_pending = false;
        // A reply that started before a local edit must not overwrite the draft.
        if self.settings.usage.edit_seq != self.settings.usage.read_edit_seq {
            return;
        }
        if !ok {
            self.settings.error = Some(error.unwrap_or_else(|| "Settings request failed".into()));
            // A failed initial read retries when Settings is entered again, as other pages do.
            self.settings.loaded = false;
            return;
        }
        match result.and_then(|value| serde_json::from_value::<UsagePlanSettings>(value).ok()) {
            Some(settings) => self.settings.usage.loaded_from(&settings),
            None => {
                self.settings.error = Some("Invalid usage plan settings".into());
                self.settings.loaded = false;
            }
        }
    }

    fn settings_usage_on_save_reply(&mut self, ok: bool, error: Option<String>) {
        if self.conn != ConnState::Live {
            return;
        }
        if !std::mem::replace(&mut self.settings.usage.saving, false) {
            return;
        }
        self.settings.usage.pending_pin = None;
        if !ok {
            // Leave the draft for a deliberate retry; never replay it automatically.
            self.settings.usage.cancel_pending();
            self.settings.error = Some(error.unwrap_or_else(|| "Settings request failed".into()));
            return;
        }
        if self.tab == crate::state::Tab::Settings {
            self.shell.feedback = Some((crate::state::shell::Feedback::Saved, None));
        }
        // Plan values on the Usage page come from these settings; make its
        // cached summary read again on the next visit.
        self.usage.loaded_days = None;
        // An edit made while this save was in flight is sent now (or by its own
        // debounce), unless the host moved meanwhile.
        if self.settings.usage.dirty && self.settings.usage.pending_at.is_none() {
            self.settings_usage_save_now();
        }
    }
}
