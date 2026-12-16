//! Opt-in client usage telemetry: page views and time, clicks, keyboard shortcuts and
//! command palette kinds. Counts stay local until the local server confirms an opt-in
//! epoch, are sent only to this host's `/api/telemetry/record`, and never include text,
//! paths, names, keys or dynamic IDs.

use std::collections::BTreeMap;
use std::time::Duration;

use patterm_protocol::telemetry::{TelemetryAccepted, TelemetryRecord, TelemetrySettings, is_uuid};
use rune::{Key, KeyEvent, Pick, PointerButton, PointerEvent, Tx};
use serde_json::Value;

use super::context::ProjectPageKind;
use super::routines::RoutinesPage;
use super::shell::MobileSection;
use super::{AppState, ConnState, MobileScreen, Tab};
use crate::net::NetCommand;

const REPORT_SECONDS: f64 = 30.0;
const MAX_COUNT: u32 = 100_000;
const MAX_SECONDS: f64 = 86_400.0;
const MAX_KEYS: usize = 400;
const MAX_ENTRIES: usize = 2_000;

/// Identifiers for the parts of this client, sent once per opt-in epoch as the inventory.
const COMPONENTS: &[&str] = &[
    "App",
    "BotPage",
    "BotsPanel",
    "CommandPalette",
    "Composer",
    "ContextSidebar",
    "Conversation",
    "DiffReview",
    "Dialogs",
    "FigureViewer",
    "Gallery",
    "LaunchDialog",
    "MobileShell",
    "ModeRail",
    "NewConversation",
    "Notifications",
    "ProjectPage",
    "ProjectPages",
    "ProjectsPage",
    "RoutinesPage",
    "SettingsPage",
    "Sidebar",
    "Terminal",
    "Transcript",
    "UsagePage",
];

#[derive(Clone, Debug, PartialEq)]
struct PageClock {
    name: String,
    /// When the page became visible, or `None` while the window is hidden.
    since: Option<f64>,
}

/// This window's usage counts under the local server's current opt-in epoch.
#[derive(Clone, Debug, Default)]
pub struct UsageTelemetryState {
    /// The local server's opt-in epoch, or `None` while telemetry is off.
    pub(super) epoch: Option<String>,
    /// Fences setting reads; bumped by every read and local apply.
    pub(super) read_generation: u64,
    /// Fences reports; bumped whenever consent changes or resets.
    pub(super) consent_generation: u64,
    pub(super) report_seq: u64,
    pub(super) clicks: BTreeMap<String, u32>,
    pub(super) commands: BTreeMap<String, u32>,
    pub(super) views: BTreeMap<String, u32>,
    pub(super) seconds: BTreeMap<String, f64>,
    page: Option<PageClock>,
    visible: bool,
    pub(super) report_at: Option<f64>,
    pub(super) inventory_sent: bool,
    pub(super) inventory_seq: Option<u64>,
}

impl UsageTelemetryState {
    pub fn live() -> Self {
        Self::default()
    }

    pub(super) fn active(&self) -> bool {
        self.epoch.is_some()
    }

    /// Forget the opt-in, counts and pending replies. Fences both reads and reports.
    pub(super) fn reset(&mut self) {
        let read_generation = self.read_generation.wrapping_add(1).max(1);
        let consent_generation = self.consent_generation.wrapping_add(1).max(1);
        let report_seq = self.report_seq;
        *self = Self {
            read_generation,
            consent_generation,
            report_seq,
            ..Self::default()
        };
    }

    /// Apply the server's local telemetry settings. A new epoch starts counting afresh.
    pub(super) fn apply(&mut self, settings: &TelemetrySettings) {
        let next = if settings.enabled {
            settings
                .epoch
                .as_deref()
                .filter(|epoch| is_uuid(epoch))
                .map(str::to_owned)
        } else {
            None
        };
        if next == self.epoch {
            return;
        }
        self.epoch = next;
        self.consent_generation = self.consent_generation.wrapping_add(1).max(1);
        self.clicks.clear();
        self.commands.clear();
        self.views.clear();
        self.seconds.clear();
        self.page = None;
        self.visible = false;
        self.report_at = None;
        self.inventory_sent = false;
        self.inventory_seq = None;
    }

    /// Apply a local settings save immediately and fence any read already in flight.
    pub(super) fn apply_local(&mut self, settings: &TelemetrySettings) {
        self.read_generation = self.read_generation.wrapping_add(1).max(1);
        self.apply(settings);
    }

    pub(super) fn observe_click(&mut self, path: &str, key: Option<&str>, page: &'static str) {
        if !self.active() || is_passive_surface(path, key) {
            return;
        }
        let feature = feature_for(path, key, page);
        add_count(&mut self.clicks, &feature, 1);
    }

    pub(super) fn observe_key(&mut self, ev: &KeyEvent) {
        if !self.active() {
            return;
        }
        if let Some(combo) = shortcut_combo(ev) {
            add_count(&mut self.clicks, &combo, 1);
        }
    }

    pub(super) fn record_command(&mut self, id: &str) {
        if !self.active() {
            return;
        }
        let kind = command_kind(id);
        add_count(&mut self.commands, &kind, 1);
    }

    /// Close the current page's time slice at `now` and continue from `now` if visible.
    fn close_page(&mut self, now: f64, visible: bool) {
        if let Some(page) = &self.page {
            if let Some(since) = page.since {
                let elapsed = (now - since).max(0.0);
                if elapsed > 0.0 {
                    add_seconds(&mut self.seconds, &page.name, elapsed);
                }
            }
        }
        if let Some(page) = &mut self.page {
            page.since = visible.then_some(now);
        }
    }

    fn observe_page(&mut self, page: &'static str, visible: bool, now: f64) {
        let was_visible = self.visible;
        if was_visible && !visible {
            self.close_page(now, false);
        } else if !was_visible
            && visible
            && let Some(current) = &mut self.page
            && current.since.is_none()
        {
            current.since = Some(now);
        }
        if !self
            .page
            .as_ref()
            .is_some_and(|current| current.name == page)
        {
            self.close_page(now, visible);
            self.page = Some(PageClock {
                name: page.to_owned(),
                since: visible.then_some(now),
            });
            add_count(&mut self.views, page, 1);
        }
        self.visible = visible;
    }

    /// Poll one frame. Returns an optional record request to send and when to wake next.
    pub(super) fn poll(
        &mut self,
        page: &'static str,
        visible: bool,
        now: f64,
    ) -> (Option<NetCommand>, Option<Duration>) {
        if !self.active() {
            self.visible = visible;
            return (None, None);
        }
        let report_at = *self.report_at.get_or_insert(now + REPORT_SECONDS);
        let hidden_now = self.visible && !visible;
        self.observe_page(page, visible, now);
        let due = now >= report_at;
        let command = if hidden_now || due {
            if due {
                self.report_at = Some(now + REPORT_SECONDS);
            }
            self.take_report(now, visible)
        } else {
            None
        };
        let wake = self
            .report_at
            .map(|at| Duration::from_secs_f64((at - now).max(0.05)));
        (command, wake)
    }

    /// Take what was counted since the last report as a bounded record request.
    pub(super) fn take_report(&mut self, now: f64, visible: bool) -> Option<NetCommand> {
        let epoch = self.epoch.clone()?;
        self.close_page(now, visible);
        let clicks = bounded_counts(&self.clicks);
        let commands = bounded_counts(&self.commands);
        let views = bounded_counts(&self.views);
        let seconds = bounded_seconds(&self.seconds);
        self.clicks.clear();
        self.commands.clear();
        self.views.clear();
        self.seconds.clear();
        if clicks.is_empty()
            && commands.is_empty()
            && views.is_empty()
            && seconds.is_empty()
            && self.inventory_sent
        {
            return None;
        }
        self.report_seq = self.report_seq.wrapping_add(1).max(1);
        let seq = self.report_seq;
        let components = (!self.inventory_sent).then(|| {
            COMPONENTS
                .iter()
                .filter(|name| is_identifier(name))
                .take(MAX_ENTRIES)
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        });
        self.inventory_seq = components.as_ref().map(|_| seq);
        let record = TelemetryRecord {
            epoch: epoch.clone(),
            app_version: app_version(),
            clicks,
            commands,
            views,
            seconds,
            components,
        };
        let token = format!("{}:{}", self.consent_generation, seq);
        Some(NetCommand::HttpPost {
            id: format!("usage_telemetry:record:{token}"),
            path: "/api/telemetry/record".into(),
            body: serde_json::to_value(record).ok(),
        })
    }
}

/// The page name a route-like view is on, matching Vue's router page names where they exist.
pub(super) fn page_name(s: &AppState) -> &'static str {
    if s.show_sign_in() {
        return "home";
    }
    if matches!(s.startup.phone.get(), Some(true)) && s.mobile_screen == MobileScreen::Home {
        return match s.shell.mobile_section {
            MobileSection::Threads => {
                if !s.nav.sidebar.all_agents && s.active_project().is_some() {
                    "project"
                } else {
                    "home"
                }
            }
            MobileSection::Bots => {
                if s.bots.selected_bot_id.is_some() {
                    "bot"
                } else {
                    "home"
                }
            }
            MobileSection::Projects => "projects",
            MobileSection::Terminals => "process",
            MobileSection::Diff => {
                if s.selected_session_id.is_some() {
                    "agent"
                } else {
                    "project"
                }
            }
            MobileSection::Context => "library",
        };
    }
    match s.tab {
        Tab::Settings => "settings",
        Tab::Usage => "usage",
        Tab::Routines => match s.routines.page {
            RoutinesPage::List => "routines",
            RoutinesPage::Log => "routineLog",
        },
        Tab::NewConversation => "newConversation",
        Tab::ProjectPages => match s.context.page {
            ProjectPageKind::Todos => "todos",
            ProjectPageKind::Scratchpads => "scratchpads",
            ProjectPageKind::Worktrees => "worktrees",
            ProjectPageKind::History => "history",
            ProjectPageKind::Media => "media",
        },
        Tab::Bots => {
            if s.bots.selected_bot_id.is_some() {
                "bot"
            } else {
                "home"
            }
        }
        Tab::Terminal => "process",
        Tab::Diff | Tab::Figure => {
            if s.selected_session_id.is_some() {
                "agent"
            } else {
                "project"
            }
        }
        Tab::Conversation => {
            if s.selected_session_id.is_some() {
                "agent"
            } else if s.selected_project_id.is_some() {
                "project"
            } else {
                "home"
            }
        }
    }
}

/// Only product-defined command kinds may leave the client. A project or
/// preset name can look exactly like a lowercase command identifier.
pub(crate) fn command_kind(id: &str) -> String {
    let mut parts = id.split(':');
    let scope = parts.next().unwrap_or_default();
    let action = parts.next().unwrap_or_default();
    let known = match scope {
        "spawn" if action == "agent" => {
            return match parts.next().and_then(patterm_protocol::harnesses::HarnessId::parse) {
                Some(harness) => format!("spawn:agent:{}", harness.as_str()),
                None => "spawn:agent".into(),
            };
        }
        "spawn" => action == "process",
        "navigate" => matches!(action, "agent" | "process" | "project" | "project-tab" | "todos"),
        "process" => matches!(action, "close" | "rename" | "restart" | "run" | "run-restart" | "stop"),
        "renderer" => matches!(action, "copy" | "new-conversation" | "project-create" | "quit"
            | "review" | "routines" | "scratchpad-create" | "session-context" | "settings"
            | "todo-create" | "usage" | "workspace-search"),
        "integrated" => matches!(action, "configure" | "interrupt" | "restart" | "selector"),
        "history" => action == "resume",
        "project" => action == "create",
        "timer" => matches!(action, "cancel" | "set"),
        "worktree" => matches!(action, "abandon" | "create" | "link"),
        _ => false,
    };
    if known { format!("{scope}:{action}") } else { "unknown".into() }
}

fn shortcut_combo(ev: &KeyEvent) -> Option<String> {
    let ctrl = ev.mods.ctrl;
    let alt = ev.mods.alt;
    let meta = ev.mods.logo;
    let shift = ev.mods.shift;
    if !(ctrl || alt || meta) {
        return None;
    }
    let key = match &ev.key {
        Key::Text(text) if text == " " => "Space",
        Key::Text(text) if single_ascii_alnum(text) => {
            return Some(combo(ctrl, alt, meta, shift, &text.to_ascii_lowercase()));
        }
        Key::Command(' ') => "Space",
        Key::Command(c) if c.is_ascii_alphanumeric() => {
            return Some(combo(
                ctrl,
                alt,
                meta,
                shift,
                &c.to_ascii_lowercase().to_string(),
            ));
        }
        Key::Enter => "Enter",
        Key::Escape => "Escape",
        Key::Tab => "Tab",
        Key::Backspace => "Backspace",
        Key::Delete => "Delete",
        Key::Up => "ArrowUp",
        Key::Down => "ArrowDown",
        Key::Left => "ArrowLeft",
        Key::Right => "ArrowRight",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        _ => return None,
    };
    Some(combo(ctrl, alt, meta, shift, key))
}

fn single_ascii_alnum(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric()) && chars.next().is_none()
}

fn combo(ctrl: bool, alt: bool, meta: bool, shift: bool, key: &str) -> String {
    let mut parts: Vec<&str> = Vec::with_capacity(5);
    if ctrl {
        parts.push("ctrl");
    }
    if alt {
        parts.push("alt");
    }
    if meta {
        parts.push("meta");
    }
    if shift {
        parts.push("shift");
    }
    parts.push(key);
    format!("key:{}", parts.join("+"))
}

/// Dismissal scrims and modal focus shields are not feature controls.
fn is_passive_surface(path: &str, key: Option<&str>) -> bool {
    if key.is_some_and(|key| {
        key == "surface-shield" || key == "backdrop" || key.ends_with("-backdrop")
    }) {
        return true;
    }
    path.split('/').any(|segment| {
        segment == "surface-shield"
            || segment == "backdrop"
            || segment.ends_with("-backdrop")
            || segment.ends_with("-scrim")
    })
}

/// The safe feature name for an observed click: a generic component and control kind.
fn feature_for(path: &str, key: Option<&str>, page: &'static str) -> String {
    let owner = owner_from_path(path).unwrap_or_else(|| page_owner(page));
    let kind = control_kind(key, path);
    format!("{owner}:{kind}")
}

fn owner_from_path(path: &str) -> Option<&'static str> {
    for segment in path.rsplit('/') {
        let segment = segment.trim_start_matches('#');
        if segment == "palette-panel"
            || segment.starts_with("palette-")
            || segment.starts_with("palette/")
        {
            return Some("CommandPalette");
        }
        if segment.starts_with("settings-") {
            return Some("SettingsPage");
        }
        if segment.starts_with("usage-") {
            return Some("UsagePage");
        }
        if segment.starts_with("routines-") || segment.starts_with("routine-") {
            return Some("RoutinesPage");
        }
        if segment.starts_with("todo-") || segment.starts_with("todos-") {
            return Some("TodosPage");
        }
        if segment.starts_with("scratch-") || segment.starts_with("scratchpad") {
            return Some("ScratchpadsPage");
        }
        if segment.starts_with("history-") {
            return Some("HistoryPage");
        }
        if segment.starts_with("worktree") {
            return Some("WorktreesPage");
        }
        if segment.starts_with("media-") {
            return Some("MediaPage");
        }
        if segment == "project-pages" || segment.starts_with("project-pages-") {
            return Some("ProjectPages");
        }
        if segment.starts_with("diff-") {
            return Some("DiffReview");
        }
        if segment.starts_with("bot-")
            || segment.starts_with("bots-")
            || segment.starts_with("mobile-bots")
        {
            return Some("BotPage");
        }
        if segment.starts_with("conv-") {
            return Some(
                if segment.contains("composer")
                    || segment.contains("send")
                    || segment.contains("attach")
                    || segment.contains("goal")
                    || segment.starts_with("conv-chip-")
                {
                    "Composer"
                } else {
                    "Conversation"
                },
            );
        }
        if segment.starts_with("hero-") {
            return Some("NewConversation");
        }
        if segment == "context-sidebar" || segment.starts_with("context-sidebar-") {
            return Some("ContextSidebar");
        }
        if segment == "sidebar-panel" || segment.starts_with("sb-") {
            return Some("Sidebar");
        }
        if segment == "mode-rail"
            || segment == "rail-modes"
            || segment == "rail-utilities"
            || segment.starts_with("rail-")
        {
            return Some("ModeRail");
        }
        if segment.starts_with("mobile-") {
            return Some("MobileShell");
        }
        if segment.starts_with("terminal") || segment.starts_with("term-") {
            return Some("Terminal");
        }
        if segment.starts_with("new-agent-dialog")
            || segment.starts_with("new-project-dialog")
            || segment.starts_with("launch-")
        {
            return Some("LaunchDialog");
        }
        if segment.starts_with("link-actions") {
            return Some("LinkSheet");
        }
        if segment.starts_with("notif-") || segment.starts_with("notification") {
            return Some("Notifications");
        }
        if segment.ends_with("-dialog") || segment == "dialog" {
            return Some("Dialogs");
        }
        if segment.ends_with("-sheet") || segment.ends_with("-overlay") {
            return Some("Dialogs");
        }
    }
    None
}

fn page_owner(page: &'static str) -> &'static str {
    match page {
        "home" => "ProjectsPage",
        "projects" => "ProjectsPage",
        "project" => "ProjectPage",
        "launch" => "LaunchDialog",
        "newConversation" => "NewConversation",
        "agent" => "Conversation",
        "process" => "Terminal",
        "worktrees" => "WorktreesPage",
        "history" => "HistoryPage",
        "todos" => "TodosPage",
        "scratchpads" => "ScratchpadsPage",
        "media" => "MediaPage",
        "library" => "MobileShell",
        "bot" => "BotPage",
        "settings" => "SettingsPage",
        "usage" => "UsagePage",
        "routines" => "RoutinesPage",
        "routineLog" => "RoutinesPage",
        _ => "App",
    }
}

fn control_kind(key: Option<&str>, path: &str) -> &'static str {
    if let Some(key) = key
        && let Some(kind) = classify_control(key)
    {
        return kind;
    }
    for segment in path.rsplit('/').take(6) {
        let segment = segment.trim_start_matches('#');
        if let Some(kind) = classify_control(segment) {
            return kind;
        }
    }
    "control"
}

fn classify_control(key: &str) -> Option<&'static str> {
    if key.ends_with("-btn")
        || key.ends_with("-button")
        || key.ends_with("-trigger")
        || key.starts_with("btn-")
        || key.starts_with("rail-")
        || key.starts_with("mobile-nav")
        || key.starts_with("conv-chip")
        || key.contains("toggle")
        || key == "button"
    {
        return Some("button");
    }
    if key.starts_with("palette-row-")
        || key.starts_with("palette-row")
        || key.starts_with("sb-session")
        || key.starts_with("sb-sess-")
        || key.starts_with("sb-bot-")
        || key.starts_with("task-")
        || key.starts_with("notif-row")
        || key.ends_with("-row")
        || key.contains("-row-")
        || key == "row"
    {
        return Some("row");
    }
    if key == "palette-input"
        || key == "settings-search"
        || key.starts_with("settings-search")
        || key.ends_with("-input")
        || key.ends_with("-search")
        || key.ends_with("-field")
        || key.ends_with("-combo")
        || key.ends_with("-prompt")
        || key == "input"
        || key == "text-input"
        || key == "text-area"
    {
        return Some("input");
    }
    if key.ends_with("-tab") || key.starts_with("tab-") || key.contains("-tab-") || key == "tab" {
        return Some("tab");
    }
    None
}

fn add_count(map: &mut BTreeMap<String, u32>, key: &str, amount: u32) {
    if !is_identifier(key) {
        return;
    }
    if !map.contains_key(key) && map.len() >= MAX_KEYS {
        return;
    }
    let count = map.entry(key.to_owned()).or_insert(0);
    *count = count.saturating_add(amount).min(MAX_COUNT);
}

fn add_seconds(map: &mut BTreeMap<String, f64>, key: &str, amount: f64) {
    if !is_identifier(key) || !amount.is_finite() || amount <= 0.0 {
        return;
    }
    if !map.contains_key(key) && map.len() >= MAX_KEYS {
        return;
    }
    let total = map.entry(key.to_owned()).or_insert(0.0);
    *total = (*total + amount).min(MAX_SECONDS);
}

fn bounded_counts(source: &BTreeMap<String, u32>) -> BTreeMap<String, u32> {
    source
        .iter()
        .filter(|(key, _)| is_identifier(key))
        .take(MAX_KEYS)
        .filter_map(|(key, count)| {
            let count = (*count).min(MAX_COUNT);
            (count > 0).then(|| (key.clone(), count))
        })
        .collect()
}

fn bounded_seconds(source: &BTreeMap<String, f64>) -> BTreeMap<String, f64> {
    source
        .iter()
        .filter(|(key, seconds)| is_identifier(key) && seconds.is_finite())
        .take(MAX_KEYS)
        .filter_map(|(key, seconds)| {
            let rounded = seconds.round().clamp(0.0, MAX_SECONDS);
            (rounded > 0.0).then(|| (key.clone(), rounded))
        })
        .collect()
}

/// A route, component or feature identifier the server accepts.
fn is_identifier(value: &str) -> bool {
    (1..=120).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.:/+-".contains(&byte))
}

fn app_version() -> Option<String> {
    let version = crate::state::settings::patterm_version();
    let valid = (1..=40).contains(&version.len())
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'-'));
    valid.then(|| version.to_owned())
}

/// A state whose pointer presses run through [`observe_press`] (only `AppState`).
pub trait UsageTelemetryHost: 'static {
    fn observe_usage_press(&mut self, button: PointerButton, press: PointerEvent, tx: &mut Tx);
}

impl UsageTelemetryHost for AppState {
    fn observe_usage_press(&mut self, button: PointerButton, press: PointerEvent, tx: &mut Tx) {
        observe_press(self, button, press, tx);
    }
}

/// Passive pointer observer shared by the root and every modal surface.
pub(crate) fn observe_press(
    s: &mut AppState,
    _button: PointerButton,
    press: PointerEvent,
    tx: &mut Tx,
) {
    if !s.usage_telemetry.active() {
        return;
    }
    let page = page_name(s);
    tx.element_at_with(
        press.window_x,
        press.window_y,
        Pick::new().interactive(true),
        move |s: &mut AppState, picked, _tx| {
            if let Some(picked) = picked {
                s.usage_telemetry
                    .observe_click(picked.path(), picked.key(), page);
            }
        },
    );
}

/// Window-wide shortcut observer wired to `App::on_key_capture`.
pub(crate) fn observe_key(s: &mut AppState, ev: &KeyEvent) {
    s.usage_telemetry.observe_key(ev);
}

fn read_command(generation: u64) -> NetCommand {
    NetCommand::HttpGet {
        id: format!("usage_telemetry:read:{generation}"),
        path: "/api/settings/telemetry".into(),
    }
}

impl AppState {
    /// Forget the current local opt-in and counts (disconnect, reconnect, auth reset).
    pub(super) fn usage_telemetry_reset(&mut self) {
        self.usage_telemetry.reset();
    }

    /// Read the local server's telemetry settings again, fencing older reads.
    pub(super) fn usage_telemetry_refresh(&mut self) {
        if self.conn != ConnState::Live || self.net.is_none() {
            return;
        }
        self.usage_telemetry.read_generation =
            self.usage_telemetry.read_generation.wrapping_add(1).max(1);
        let generation = self.usage_telemetry.read_generation;
        if let Some(net) = &self.net {
            net.send(read_command(generation));
        }
    }

    /// Apply a local settings save immediately, fencing older reads.
    pub(super) fn usage_telemetry_apply_local(&mut self, settings: &TelemetrySettings) {
        self.usage_telemetry.apply_local(settings);
    }

    pub(super) fn usage_telemetry_on_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        _error: Option<String>,
    ) {
        let Some(rest) = id.strip_prefix("usage_telemetry:") else {
            return;
        };
        if let Some(generation) = rest.strip_prefix("read:") {
            let Ok(generation) = generation.parse::<u64>() else {
                return;
            };
            if generation != self.usage_telemetry.read_generation
                || self.conn != ConnState::Live
                || self.net.is_none()
                || !ok
            {
                return;
            }
            let Some(settings) =
                result.and_then(|value| serde_json::from_value::<TelemetrySettings>(value).ok())
            else {
                return;
            };
            self.usage_telemetry.apply(&settings);
            return;
        }
        if let Some(token) = rest.strip_prefix("record:") {
            let Some((generation, seq)) = token.split_once(':') else {
                return;
            };
            let (Ok(generation), Ok(seq)) = (generation.parse::<u64>(), seq.parse::<u64>()) else {
                return;
            };
            if generation != self.usage_telemetry.consent_generation
                || self.usage_telemetry.epoch.is_none()
                || !ok
            {
                return;
            }
            let Some(accepted) =
                result.and_then(|value| serde_json::from_value::<TelemetryAccepted>(value).ok())
            else {
                return;
            };
            if !accepted.accepted {
                self.usage_telemetry_refresh();
                return;
            }
            if self.usage_telemetry.inventory_seq == Some(seq) {
                self.usage_telemetry.inventory_sent = true;
                self.usage_telemetry.inventory_seq = None;
            }
        }
    }

    /// Poll page time, visibility and the 30-second report cadence.
    pub(super) fn usage_telemetry_poll(&mut self, now: f64, tx: &mut Tx) {
        if !self.usage_telemetry.active() {
            return;
        }
        let visible = tx.window_visible();
        let page = page_name(self);
        let (command, wake) = self.usage_telemetry.poll(page, visible, now);
        if let (Some(command), Some(net)) = (command, self.net.as_ref()) {
            net.send(command);
        }
        if let Some(wake) = wake {
            tx.wake_after(wake);
        }
    }

    /// Counts a command palette command by its privacy-safe kind.
    pub(super) fn usage_telemetry_record_command(&mut self, id: &str) {
        self.usage_telemetry.record_command(id);
    }
}
