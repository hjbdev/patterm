//! Settings surface state: the section rail, each page's records, their editors, and the
//! live HTTP loaders and mutations behind them.
//!
//! Every mutation updates local state first. Connected to a live server it also sends the
//! matching request (`settings:*` reply IDs) and adopts the server's answer; in the offline
//! demo the local change is the whole story. Demo fixtures exist only in
//! [`SettingsUiState::demo`]; [`SettingsUiState::live`] starts empty.

pub mod history;
pub mod usage;
pub mod notifications;
pub mod figures;


use patterm_protocol::auto_summaries::{AutoSummarySettings, SummaryProvider};
use patterm_protocol::bots::{
    ASSISTANT_BOT_ID, Bot, BotAvatar, BotAvatarKind, BotPurview, default_assistant_look,
};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::{
    CatalogSource, HarnessId, HarnessInstallation, HarnessList, HarnessModel, HarnessModelCatalog,
    HarnessPreset, HarnessPresetSettings, HarnessProviderCatalog, HarnessStatus, ServiceTier,
};
use patterm_protocol::hosts::{
    HostIdentity, HostOverview, PeerDirection, PeerHost, PeerLinkState, PeerLinkStatus, ProjectLink,
};
use patterm_protocol::notifications::{DeliveryLevel, NotificationSettings, NotificationUrgency};
use patterm_protocol::remote::{
    RemoteAccess, RemoteAccessMode, RemoteAccessView, RunningAccess, TailscaleView,
};
use patterm_protocol::settings::{
    AppearanceSettings, ConversationBreakout, ConversationWidth, DiffViewer, FontFamily,
    IdleCompactionSettings, TerminalFontPreset, UiFontPreset,
};
use patterm_protocol::status_labels::{
    StatusLabel, StatusLabelColor, StatusLabelCreator, StatusLabelSettings,
};
use rune::TextEdit;
use rune_kit::{ComboboxOption, ComboboxState};
use serde::Deserialize;
use serde_json::{Value, json};

mod presets;
mod summaries;

use super::hosts::{HostList, HostPin, HostScope};
use super::{AppState, ConnState, Tab, url_encode_component, uuid};

pub mod bots;
pub use bots::{
    AddBotDialog, BotConfirm, BotEditor, BotProject, BotPurviewDraft, BotsUi, FacePart, ModelDraft,
    RestartNeed, RestartOffer,
};
use crate::net::NetCommand;

pub mod telemetry;
pub mod updates;
pub mod access;
pub mod mcp;
pub use mcp::{McpEditor, McpKind, McpTestState};

/// Most labels the server keeps (`STATUS_LABEL_LIMIT`).
pub const STATUS_LABEL_LIMIT: usize = 30;

/// Page the bundled notices so opening About never lays out the entire document.
pub fn notices_pages() -> &'static [String] {
    static PAGES: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        include_str!("../../../../../THIRD_PARTY_NOTICES.md")
            .lines()
            .collect::<Vec<_>>()
            .chunks(60)
            .map(|page| page.join("\n"))
            .collect()
    });
    &PAGES
}

pub const LICENCE_TEXT: &str = include_str!("../../../../../LICENSE");

const PACKAGE_JSON: &str = include_str!("../../../../../package.json");

/// The Patterm release this build belongs to, read from the root `package.json`.
pub fn patterm_version() -> &'static str {
    PACKAGE_JSON
        .lines()
        .find_map(|line| {
            let rest = line.trim().strip_prefix("\"version\":")?;
            Some(rest.trim().trim_end_matches(',').trim_matches('"'))
        })
        .unwrap_or("dev")
}

/// The settings pages, in rail order (`SettingsPage.vue` `GROUPS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsSection {
    LookAndFeel,
    Conversations,
    Terminal,
    Harnesses,
    Bots,
    AutoSummaries,
    IdleCompaction,
    StatusLabels,
    Figures,
    Notifications,
    History,
    Usage,
    McpServers,
    Hosts,
    RemoteAccess,
    About,
    Telemetry,
}

impl SettingsSection {
    pub const ALL: [Self; 17] = [
        Self::LookAndFeel,
        Self::Conversations,
        Self::Terminal,
        Self::Harnesses,
        Self::Bots,
        Self::AutoSummaries,
        Self::IdleCompaction,
        Self::StatusLabels,
        Self::Figures,
        Self::Notifications,
        Self::History,
        Self::Usage,
        Self::McpServers,
        Self::Hosts,
        Self::RemoteAccess,
        Self::About,
        Self::Telemetry,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::LookAndFeel => "Look & feel",
            Self::Conversations => "Conversations",
            Self::Terminal => "Terminal",
            Self::Harnesses => "Harnesses",
            Self::Bots => "Bots",
            Self::AutoSummaries => "Auto-summaries",
            Self::IdleCompaction => "Idle compaction",
            Self::StatusLabels => "Status labels",
            Self::Figures => "Figures",
            Self::Notifications => "Notifications",
            Self::History => "Conversation history",
            Self::Usage => "Usage",
            Self::McpServers => "MCP servers",
            Self::Hosts => "Hosts",
            Self::RemoteAccess => "Remote access",
            Self::About => "About",
            Self::Telemetry => "Usage telemetry",
        }
    }

    /// The rail group heading the page sits under (`SettingsPage.vue` `GROUPS`).
    pub fn group(self) -> &'static str {
        match self {
            Self::LookAndFeel | Self::Conversations | Self::Terminal => "Workspace",
            Self::Harnesses
            | Self::Bots
            | Self::AutoSummaries
            | Self::IdleCompaction
            | Self::StatusLabels | Self::Figures => "Agents",
            Self::Notifications | Self::History | Self::Usage => "Activity",
            Self::McpServers | Self::Hosts | Self::RemoteAccess => "Connections",
            Self::About | Self::Telemetry => "System",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::LookAndFeel => "look",
            Self::Conversations => "conversations",
            Self::Terminal => "terminal",
            Self::Harnesses => "harnesses",
            Self::Bots => "bots",
            Self::AutoSummaries => "summaries",
            Self::IdleCompaction => "compaction",
            Self::StatusLabels => "status-labels",
            Self::Figures => "figures",
            Self::Notifications => "notifications",
            Self::History => "history",
            Self::Usage => "usage",
            Self::McpServers => "mcp",
            Self::Hosts => "hosts",
            Self::RemoteAccess => "access",
            Self::About => "about",
            Self::Telemetry => "telemetry",
        }
    }

    /// Words that find the page: Vue's `keywords` plus the labels of the settings on it,
    /// since Rune searches the rail rather than the rendered panels.
    pub fn keywords(self) -> &'static str {
        match self {
            Self::LookAndFeel => {
                "appearance sidebar personal projects interface font typeface preview diff review layout file tree review deck changes"
            }
            Self::Conversations => {
                "appearance conversation transcript prefetch preview mobile data font size text zoom width column narrow default wide full breakout wide tables media figures images tool names groups mcp skills history import notices"
            }
            Self::Terminal => {
                "appearance shell terminal font typeface monospace nerd size zoom frame centre center container"
            }
            Self::Harnesses => {
                "profiles presets models reasoning add profile installed path cli claude codex opencode antigravity default"
            }
            Self::Bots => {
                "assistant voice add bot avatar model memory digests focus requests discord"
            }
            Self::AutoSummaries => {
                "titles summaries summary recap enable provider model reasoning interval summariser"
            }
            Self::IdleCompaction => {
                "cache context compact compaction idle minutes claude codex opencode"
            }
            Self::StatusLabels => "add label status colour color waiting",
            Self::Figures => "html charts templates native figures scripts rune",
            Self::Notifications => {
                "alerts push toasts urgency subagent quiet routine turns sources permission bells"
            }
            Self::History => {
                "import resume semantic search embedding model index imports reset re-import"
            }
            Self::Usage => {
                "quota plans subscription price pricing currency exchange rate usd dollar runaway alerts threads"
            }
            Self::McpServers => "tools integrations add server import stdio http code mode",
            Self::Hosts => "pair pairing machines peers unpair host name",
            Self::RemoteAccess => {
                "remote access tailscale password browser phone network address url origin"
            }
            Self::About => {
                "updates version licence license notices mit check automatically prerelease pre-release restart apply"
            }
            Self::Telemetry => "posthog usage analytics opt in opt out feedback project api key region",
        }
    }

    /// Whether the page shows the host chosen in Settings' host picker. While a paired host is
    /// chosen, only these pages are offered (Vue hides `remote: false` pages; a page Rune has not
    /// wired to the host yet would show, and write, this host's records under its name).
    pub fn follows_host(self) -> bool {
        matches!(self, Self::McpServers | Self::Harnesses | Self::Bots | Self::StatusLabels
            | Self::Notifications | Self::AutoSummaries | Self::IdleCompaction | Self::History | Self::About | Self::Telemetry | Self::Usage | Self::Figures)
    }

    /// Whether every search term appears in the page's title, group or keywords.
    pub fn matches(self, query: &str) -> bool {
        let hay = format!("{} {} {}", self.label(), self.group(), self.keywords()).to_lowercase();
        search_terms(query)
            .iter()
            .all(|term| hay.contains(term.as_str()))
    }
}

/// The lowercase words of a settings search; empty when nothing is typed.
pub fn search_terms(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// The rail sections a search leaves showing, in rail order; all of them when it is empty.
pub fn visible_sections(query: &str) -> Vec<SettingsSection> {
    SettingsSection::ALL
        .into_iter()
        .filter(|s| s.matches(query))
        .collect()
}

/// [`visible_sections`] for the host Settings shows: on a paired host, only pages that follow it.
pub fn sections_for_host(query: &str, remote: bool) -> Vec<SettingsSection> {
    visible_sections(query)
        .into_iter()
        .filter(|s| !remote || s.follows_host())
        .collect()
}

/// The Add/Edit status label dialog.
#[derive(Clone, Debug)]
pub struct LabelEditor {
    pub id: Option<String>,
    pub name: TextEdit,
    pub color: StatusLabelColor,
    pub description: TextEdit,
    pub error: Option<String>,
}

/// The "Custom model ID…" choice in a preset's model picker (`CUSTOM_MODEL`).
pub const CUSTOM_MODEL: &str = "__custom__";

/// The model a launch would use: its preset's ID and the fields it overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchSelection {
    pub preset_id: Option<String>,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub service_tier: Option<String>,
}

/// One choice the launch menu offers for a harness: a saved preset, or the CLI's
/// own default when none are known yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchProfile {
    pub harness: HarnessId,
    /// The paired host whose presets supplied this profile; `None` is this host.
    pub host: Option<String>,
    pub id: Option<String>,
    pub name: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub service_tier: Option<String>,
}

/// The launch profiles one host's real presets offer, default first, or one CLI-default
/// entry with no preset id. A paired host with no loaded presets never falls back to local
/// ones: its profile list is just the CLI default.
pub fn launch_profiles_from(
    presets: Option<&HarnessPresetSettings>,
    harness: HarnessId,
    host: Option<&str>,
) -> Vec<LaunchProfile> {
    let mut profiles: Vec<LaunchProfile> = presets
        .map(|presets| {
            let default_id = presets.default_preset_id_by_harness.get(harness);
            let mut profiles: Vec<LaunchProfile> = presets
                .presets
                .iter()
                .filter(|preset| preset.harness == harness)
                .map(|preset| LaunchProfile {
                    harness,
                    host: host.map(str::to_owned),
                    id: Some(preset.id.clone()),
                    name: preset.name.clone(),
                    model: preset.model.clone(),
                    reasoning: preset.reasoning.clone(),
                    service_tier: preset.service_tier.clone(),
                })
                .collect();
            profiles.sort_by_key(|profile| profile.id.as_deref() != default_id);
            profiles
        })
        .unwrap_or_default();
    if profiles.is_empty() {
        profiles.push(LaunchProfile {
            harness,
            host: host.map(str::to_owned),
            id: None,
            name: "Default model".into(),
            model: None,
            reasoning: None,
            service_tier: None,
        });
    }
    profiles
}

fn model_display_from(models: &[HarnessModel], model: Option<&str>) -> String {
    let Some(model) = model else {
        return "Harness default".into();
    };
    match models.iter().find(|entry| entry.id == model) {
        Some(entry) => match &entry.provider {
            Some(provider) => format!("{} ({provider})", entry.label),
            None => entry.label.clone(),
        },
        None => model.to_owned(),
    }
}

fn reasoning_levels_from(models: &[HarnessModel], model: Option<&str>) -> Vec<String> {
    if let Some(entry) = model.and_then(|id| models.iter().find(|entry| entry.id == id)) {
        return entry.reasoning.clone();
    }
    // A custom or default model has no confirmed support for Persistent.
    let mut levels: Vec<String> = Vec::new();
    for entry in models {
        for level in &entry.reasoning {
            if level != "persistent" && !levels.contains(level) {
                levels.push(level.clone());
            }
        }
    }
    levels
}

/// The Add/Edit model preset dialog. Choices are bounded by the cached model
/// catalogue (`harness.models.v1`), so a preset can only name a listed model,
/// the harness default, or a deliberately entered custom ID.
#[derive(Clone, Debug)]
pub struct PresetEditor {
    pub id: Option<String>,
    pub harness: HarnessId,
    pub name: TextEdit,
    /// `""` for the harness default, a catalogue model ID, or [`CUSTOM_MODEL`].
    pub model_choice: String,
    pub model_combo: ComboboxState,
    pub custom_model: TextEdit,
    /// `""` for the model default, else one of the model's levels.
    pub reasoning: String,
    pub reasoning_combo: ComboboxState,
    /// `""` for the harness default, `"default"` for Standard, or a tier ID.
    pub service_tier: String,
    pub service_tier_combo: ComboboxState,
    pub make_default: bool,
    pub error: Option<String>,
    /// The host the dialog was opened for; its save goes there or nowhere.
    pub pin: HostPin,
}

/// A destructive action waiting on the owner's confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsConfirm {
    DeletePreset { id: String, name: String },
    Unpair { host_id: String, name: String },
    RemoveMcp { id: String, name: String, pin: HostPin },
    ResetHistoryImports { pin: HostPin },
    RemoveHistoryModel { pin: HostPin },
    RebuildHistoryIndex { pin: HostPin },
}

/// One summary provider's availability (`GET /api/settings/auto-summaries` `providers`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SummaryProviderState {
    pub provider: SummaryProvider,
    pub available: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

/// `GET /api/settings/auto-summaries`: the setting with each provider's availability.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutoSummariesRead {
    settings: AutoSummarySettings,
    #[serde(default)]
    providers: Vec<SummaryProviderState>,
    #[serde(default)]
    last_error: Option<String>,
}

/// How many minutes each harness's agents idle before they compact.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct IdleMinutes {
    #[serde(default)]
    pub claude: u32,
    #[serde(default)]
    pub codex: u32,
    #[serde(default)]
    pub opencode: u32,
}

/// `GET /api/settings/idle-compaction`: the settings and each harness's idle time.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdleCompactionRead {
    settings: IdleCompactionSettings,
    #[serde(default)]
    after_minutes: Option<IdleMinutes>,
}

/// The harnesses idle compaction covers, with their labels.
pub const IDLE_COMPACTION_HARNESSES: [(&str, &str); 3] = [
    ("claude", "Claude"),
    ("codex", "Codex"),
    ("opencode", "OpenCode"),
];

pub fn idle_compaction_on(settings: &IdleCompactionSettings, harness: &str) -> bool {
    match harness {
        "claude" => settings.claude,
        "codex" => settings.codex,
        _ => settings.opencode,
    }
}

pub fn idle_minutes_for(minutes: &IdleMinutes, harness: &str) -> u32 {
    match harness {
        "claude" => minutes.claude,
        "codex" => minutes.codex,
        _ => minutes.opencode,
    }
}

/// Conversation reading widths, with `CONVERSATION_WIDTH_OPTIONS` labels and descriptions.
pub const CONVERSATION_WIDTHS: [(ConversationWidth, &str, &str); 4] = [
    (
        ConversationWidth::Narrow,
        "Narrow",
        "680 px — focused reading column.",
    ),
    (
        ConversationWidth::Default,
        "Default",
        "800 px — balanced conversation column.",
    ),
    (
        ConversationWidth::Wide,
        "Wide",
        "1040 px — spacious column for dense output.",
    ),
    (
        ConversationWidth::Full,
        "Full",
        "Full width — uses the whole conversation pane.",
    ),
];

/// Wide tables and media, with `CONVERSATION_BREAKOUT_OPTIONS` labels and descriptions.
pub const CONVERSATION_BREAKOUTS: [(ConversationBreakout, &str, &str); 3] = [
    (
        ConversationBreakout::Off,
        "Off",
        "Tables and images stay inside the reading column.",
    ),
    (
        ConversationBreakout::Wider,
        "Wider",
        "Tables and images extend past both sides of the reading column.",
    ),
    (
        ConversationBreakout::Full,
        "Full",
        "Tables and images span the whole conversation pane.",
    ),
];

/// The value inside a protocol `Bounded` number, read through its serde form.
pub fn bounded_value<T: serde::Serialize>(value: &T) -> u8 {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_u64())
        .and_then(|v| u8::try_from(v).ok())
        .unwrap_or(0)
}

/// A protocol `Bounded` number from `value`, or `None` outside its range.
fn bounded_from<T: serde::de::DeserializeOwned>(value: u8) -> Option<T> {
    serde_json::from_value(json!(value)).ok()
}

/// The browser address remote access gives, when Tailscale serves it.
pub fn tailscale_url(view: &RemoteAccessView) -> Option<String> {
    match (&view.running.mode, &view.tailscale) {
        (RemoteAccessMode::Tailscale, TailscaleView::Connected { hostname, .. }) => {
            Some(format!("https://{hostname}"))
        }
        _ => None,
    }
}

pub fn remote_mode_label(mode: RemoteAccessMode) -> &'static str {
    match mode {
        RemoteAccessMode::Local => "This machine",
        RemoteAccessMode::Tailscale => "Tailscale",
        RemoteAccessMode::Network => "Network",
    }
}

/// The composer and sidebar must continue using this machine's configuration
/// even while Settings is inspecting a peer.
struct LocalRuntime {
    presets: HarnessPresetSettings,
    catalog: HarnessModelCatalog,
    notifications: NotificationSettings,
}

fn scoped_setting(kind: &str) -> bool {
    matches!(kind, "labels" | "label_save" | "label_delete" | "bots" | "bots_save"
        | "harnesses" | "presets" | "presets_save" | "models" | "models_refresh"
        | "notifications" | "notifications_save" | "auto_summaries"
        | "idle_compaction" | "idle_compaction_save")
}

/// Route reads and writes together. Even local replies carry a fence so a
/// request that spans a round trip through another host cannot overwrite it.
fn scope_setting(cmd: &mut NetCommand, scope: &HostScope) {
    let (id, path) = match cmd {
        NetCommand::HttpGet { id, path } | NetCommand::HttpDelete { id, path }
        | NetCommand::HttpPost { id, path, .. } | NetCommand::HttpPut { id, path, .. } => (id, path),
        _ => return,
    };
    if id.strip_prefix("settings:").is_some_and(scoped_setting) {
        *id = scope.fence(id);
        *path = scope.path(path);
    }
}

/// Settings state held on `AppState`.
pub struct SettingsUiState {
    pub section: SettingsSection,
    /// Phone layout: the section list shows instead of a page.
    pub mobile_list_open: bool,
    pub error: Option<String>,
    loaded: bool,
    pub(super) appearance_loaded: bool,
    appearance_generation: u64,
    appearance_saving: bool,
    appearance_dirty: bool,
    appearance_reload: bool,
    bots_loaded: bool,
    presets_loaded: bool,
    notifications_loaded: bool,
    auto_summaries_loaded: bool,
    idle_compaction_loaded: bool,

    /// The rail's "Search settings" field.
    pub search: TextEdit,

    // Look & feel, Conversations and Terminal
    pub appearance: AppearanceSettings,
    pub ui_font_combo: ComboboxState,
    pub terminal_font_combo: ComboboxState,
    pub ui_font_custom: TextEdit,
    pub terminal_font_custom: TextEdit,

    // Status labels
    pub labels: Vec<StatusLabel>,
    pub label_editor: Option<LabelEditor>,

    // Figures switch and native templates
    pub figures: figures::FiguresSettingsState,

    // Bots
    pub bots: Vec<Bot>,
    pub remote_bots: Vec<Bot>,
    pub bot_user_name: Option<String>,
    bots_revision: Option<String>,
    pub bot_editor: Option<BotEditor>,
    pub bots_ui: BotsUi,

    // Harnesses & presets
    pub harnesses: Vec<HarnessInstallation>,
    pub presets: HarnessPresetSettings,
    pub preset_editor: Option<PresetEditor>,
    /// Each harness's cached models (`GET /api/harnesses/models`).
    pub catalog: HarnessModelCatalog,
    /// A "Discover models" request is in flight.
    pub models_refreshing: bool,
    models_loaded: bool,

    /// The host whose settings are shown (`SettingsPage.vue`'s Host select); see `state::hosts`.
    pub host: HostScope,
    local_runtime: Option<Box<LocalRuntime>>,

    // Usage plans & alerts (`UsagePlanSettings.vue`)
    pub usage: usage::UsagePlanUiState,

    // MCP servers
    pub mcp: mcp::McpSettings,

    // Hosts & access
    pub hosts: Option<HostOverview>,
    /// Paired-host editing controls layered on `hosts` (`state::host_edit`).
    pub(crate) peer_edit: super::host_edit::PeerEditState,

    // Notifications
    pub notifications: NotificationSettings,
    pub notifications_ui: notifications::NotificationsUiState,

    // Conversation history
    pub history: history::HistorySettingsState,

    // Auto-summaries
    pub auto_summaries: AutoSummarySettings,
    pub summary_providers: Vec<SummaryProviderState>,
    pub summary_last_error: Option<String>,
    pub summary_model: TextEdit,
    pub summary_ui: summaries::SummaryUiState,
    pub preset_ui: presets::PresetUiState,

    // Idle compaction
    pub idle_compaction: IdleCompactionSettings,
    pub idle_minutes: Option<IdleMinutes>,

    // Remote access view and Hosts/Remote access editors
    pub remote: Option<RemoteAccessView>,
    pub access: access::AccessState,

    // About
    pub licence_open: bool,
    pub notices_page: Option<usize>,
    pub updates: updates::UpdatesUiState,

    // Usage telemetry
    pub telemetry: telemetry::TelemetryUiState,

    pub confirm: Option<SettingsConfirm>,
}

impl SettingsUiState {
    /// Clean empty settings for a live server: nothing shows until the server answers.
    pub fn live() -> Self {
        Self {
            section: SettingsSection::LookAndFeel,
            mobile_list_open: true,
            error: None,
            loaded: false,
            appearance_loaded: false,
            appearance_generation: 0,
            appearance_saving: false,
            appearance_dirty: false,
            appearance_reload: false,
            bots_loaded: false,
            presets_loaded: false,
            notifications_loaded: false,
            auto_summaries_loaded: false,
            idle_compaction_loaded: false,
            search: TextEdit::new(""),
            appearance: AppearanceSettings::default(),
            ui_font_combo: ComboboxState::default(),
            terminal_font_combo: ComboboxState::default(),
            ui_font_custom: TextEdit::new(""),
            terminal_font_custom: TextEdit::new(""),
            labels: Vec::new(),
            label_editor: None,
            figures: figures::FiguresSettingsState::default(),
            bots: Vec::new(),
            remote_bots: Vec::new(),
            bot_user_name: None,
            bots_revision: None,
            bot_editor: None,
            bots_ui: BotsUi::live(),
            harnesses: Vec::new(),
            presets: HarnessPresetSettings {
                presets: Vec::new(),
                default_preset_id_by_harness: Default::default(),
            },
            preset_editor: None,
            catalog: HarnessModelCatalog::default(),
            models_refreshing: false,
            models_loaded: false,
            host: HostScope::default(),
            local_runtime: None,
            usage: usage::UsagePlanUiState::default(),
            mcp: mcp::McpSettings::default(),
            hosts: None,
            peer_edit: super::host_edit::PeerEditState::default(),
            notifications: NotificationSettings::default(),
            history: history::HistorySettingsState::live(),
            notifications_ui: notifications::NotificationsUiState::default(),
            auto_summaries: AutoSummarySettings::default(),
            summary_providers: Vec::new(),
            summary_last_error: None,
            summary_model: TextEdit::new(""),
            summary_ui: summaries::SummaryUiState::default(),
            preset_ui: presets::PresetUiState::default(),
            idle_compaction: IdleCompactionSettings::default(),
            idle_minutes: None,
            remote: None,
            access: access::AccessState::default(),
            licence_open: false,
            notices_page: None,
            updates: updates::UpdatesUiState::live(),
            telemetry: telemetry::TelemetryUiState::live(),
            confirm: None,
        }
    }

    pub(crate) fn local_presets(&self) -> &HarnessPresetSettings {
        self.local_runtime.as_ref().map_or(&self.presets, |v| &v.presets)
    }

    pub(crate) fn local_catalog(&self) -> &HarnessModelCatalog {
        self.local_runtime.as_ref().map_or(&self.catalog, |v| &v.catalog)
    }

    pub(crate) fn local_notifications(&self) -> &NotificationSettings {
        self.local_runtime.as_ref().map_or(&self.notifications, |v| &v.notifications)
    }

    fn reset_owner(&mut self) {
        if self.host.selected().is_some() {
            let previous = LocalRuntime {
                presets: std::mem::replace(&mut self.presets, HarnessPresetSettings {
                    presets: Vec::new(), default_preset_id_by_harness: Default::default(),
                }),
                catalog: std::mem::take(&mut self.catalog),
                notifications: std::mem::take(&mut self.notifications),
            };
            self.local_runtime.get_or_insert_with(|| Box::new(previous));
        } else if let Some(local) = self.local_runtime.take() {
            self.presets = local.presets;
            self.catalog = local.catalog;
            self.notifications = local.notifications;
        }
        self.labels.clear();
        self.label_editor = None;
        self.bots.clear();
        self.remote_bots.clear();
        self.bots_revision = None;
        self.bot_user_name = None;
        self.bot_editor = None;
        self.bots_loaded = false;
        self.harnesses.clear();
        self.preset_editor = None;
        self.presets_loaded = false;
        self.models_loaded = false;
        self.models_refreshing = false;
        self.notifications_loaded = false;
        self.auto_summaries = AutoSummarySettings::default();
        self.auto_summaries_loaded = false;
        self.summary_providers.clear();
        self.summary_model = TextEdit::new("");
        self.summary_last_error = None;
        self.idle_compaction_loaded = false;
        self.idle_compaction = IdleCompactionSettings::default();
        self.idle_minutes = None;
        self.confirm = None;
    }

    /// True when any settings editor dialog or confirmation modal is open.
    pub fn has_modal_open(&self) -> bool {
        self.label_editor.is_some()
            || self.preset_editor.is_some()
            || self.mcp.has_modal_open()
            || self.confirm.is_some()
            || self.updates.confirm.is_some()
            || self.bots_ui.has_modal_open()
            || self.peer_edit.confirm_unlink.is_some()
    }

    /// The cached models for one harness; empty until the catalogue loads.
    pub fn models_for(&self, harness: HarnessId) -> &[HarnessModel] {
        self.catalog
            .providers
            .get(harness)
            .map(|provider| provider.models.as_slice())
            .unwrap_or(&[])
    }

    /// A model's name, with the provider that serves it when the catalogue says.
    pub fn model_display(&self, harness: HarnessId, model: Option<&str>) -> String {
        model_display_from(self.models_for(harness), model)
    }

    /// A Codex speed's label, as a preset's summary shows it.
    pub fn speed_label(&self, harness: HarnessId, tier: &str) -> String {
        if tier == "default" {
            return "Standard".into();
        }
        self.models_for(harness)
            .iter()
            .flat_map(|model| model.service_tiers.iter().flatten())
            .find(|entry| entry.id == tier)
            .map(|entry| entry.label.clone())
            .unwrap_or_else(|| tier.to_owned())
    }

    /// The levels a chosen model offers; with no chosen model, every listed
    /// level (the same fallback `profileFields.ts` uses).
    pub fn reasoning_levels(&self, harness: HarnessId, model: Option<&str>) -> Vec<String> {
        reasoning_levels_from(self.models_for(harness), model)
    }

    /// Speed choices for a model, or every listed tier when no model is chosen.
    pub fn service_tiers_for(&self, harness: HarnessId, model: Option<&str>) -> Vec<ServiceTier> {
        let mut tiers: Vec<ServiceTier> = Vec::new();
        for entry in self.models_for(harness) {
            if model.is_some_and(|id| entry.id != id) {
                continue;
            }
            for tier in entry.service_tiers.iter().flatten() {
                if !tiers.iter().any(|known| known.id == tier.id) {
                    tiers.push(tier.clone());
                }
            }
        }
        tiers
    }

    /// A preset's model picker: the CLI default, the catalogued models, and a custom ID.
    pub fn model_choices(&self, harness: HarnessId) -> Vec<ComboboxOption> {
        let mut choices = vec![ComboboxOption::new("", "Harness default (no override)")];
        choices.extend(self.models_for(harness).iter().map(|model| {
            let option = ComboboxOption::new(model.id.clone(), model.label.clone());
            match &model.provider {
                Some(provider) => option.detail(provider.clone()),
                None => option,
            }
        }));
        choices.push(ComboboxOption::new(CUSTOM_MODEL, "Custom model ID…"));
        choices
    }

    /// The one-line model · reasoning · speed summary a preset row shows.
    pub fn preset_summary(&self, preset: &HarnessPreset) -> String {
        let mut summary = self.model_display(preset.harness, preset.model.as_deref());
        if let Some(reasoning) = &preset.reasoning {
            summary.push_str(" · ");
            summary.push_str(reasoning);
        }
        if let Some(tier) = &preset.service_tier {
            summary.push_str(" · ");
            summary.push_str(&self.speed_label(preset.harness, tier));
        }
        summary
    }

    /// The same line for a launch profile.
    pub fn launch_summary(&self, profile: &LaunchProfile) -> String {
        let mut summary = self.model_display(profile.harness, profile.model.as_deref());
        if let Some(reasoning) = &profile.reasoning {
            summary.push_str(" · ");
            summary.push_str(reasoning);
        }
        if let Some(tier) = &profile.service_tier {
            summary.push_str(" · ");
            summary.push_str(&self.speed_label(profile.harness, tier));
        }
        summary
    }

    /// How one harness's cache reads under its heading: count, refresh date, or the error.
    pub fn catalog_line(&self, harness: HarnessId) -> String {
        let Some(entry) = self.catalog.providers.get(harness) else {
            return "Models never refreshed".into();
        };
        let count = entry.models.len();
        let mut line = if count == 1 {
            "1 model".to_owned()
        } else {
            format!("{count} models")
        };
        match entry.refreshed_at.as_deref().and_then(|at| at.get(..10)) {
            Some(day) => {
                line.push_str(" · Models updated ");
                line.push_str(day);
            }
            None => line.push_str(" · Models never refreshed"),
        }
        if let Some(error) = &entry.error {
            line.push_str(" · ");
            line.push_str(error);
        }
        line
    }

    /// The local presets the launch menu offers, default first, or one CLI-default entry.
    pub fn launch_profiles(&self, harness: HarnessId) -> Vec<LaunchProfile> {
        launch_profiles_from(Some(&self.presets), harness, None)
    }

    /// The preset or model the launch would use, by its index in `launch_profiles`.
    fn launch_profile_at(&self, harness: HarnessId, index: usize) -> LaunchProfile {
        let profiles = self.launch_profiles(harness);
        let index = index.min(profiles.len().saturating_sub(1));
        profiles[index].clone()
    }

    /// The launch menu's current choice for the shell's selected harness.
    pub fn selected_launch_profile(&self, harness: HarnessId, index: usize) -> LaunchProfile {
        self.launch_profile_at(harness, index)
    }

    /// Wipe every demo record so live hydration starts clean, keeping the open page.
    pub fn reset_for_live(&mut self) {
        let section = self.section;
        let list = self.mobile_list_open;
        *self = Self::live();
        self.section = section;
        self.mobile_list_open = list;
    }

    /// Offline demo fixtures for every page.
    pub fn demo() -> Self {
        let mut st = Self::live();
        st.loaded = true;
        st.appearance_loaded = true;
        st.bots_loaded = true;
        st.presets_loaded = true;
        st.notifications_loaded = true;
        st.auto_summaries_loaded = true;
        st.idle_compaction_loaded = true;
        st.history = history::HistorySettingsState::demo();
        st.mobile_list_open = false;
        st.appearance.ui_font.preset = UiFontPreset::Custom;
        st.appearance.ui_font.custom_family = font_family("Aptos, ui-sans-serif, system-ui");
        st.ui_font_custom = TextEdit::new("Aptos, ui-sans-serif, system-ui");
        st.appearance.personal_project = true;
        st.appearance.conversation_tool_names = true;

        st.labels = vec![
            demo_label(
                "label_review",
                "Waiting for review",
                StatusLabelColor::Amber,
                "A review of your work is running and you are waiting for its findings.",
                StatusLabelCreator::User,
            ),
            demo_label(
                "label_ci",
                "Waiting for CI",
                StatusLabelColor::Green,
                "A pull request is open and CI is still running.",
                StatusLabelCreator::User,
            ),
            demo_label(
                "label_input",
                "Needs your input",
                StatusLabelColor::Red,
                "You need a decision or a credential from the user.",
                StatusLabelCreator::Agent,
            ),
        ];

        let mut assistant = new_bot(ASSISTANT_BOT_ID, "Assistant", HarnessId::Codex);
        assistant.model = Some("gpt-5.4".into());
        assistant.purview = BotPurview::All;
        let mut scout = new_bot("bot_scout", "Scout", HarnessId::Claude);
        scout.model = Some("claude-opus-4-6".into());
        scout.purview = BotPurview::Projects {
            project_ids: vec!["proj_patterm".into(), "proj_rune".into()],
        };
        let mut night = new_bot("bot_night", "Night shift", HarnessId::OpenCode);
        night.enabled = false;
        st.bots = vec![assistant, scout, night];
        st.bots_revision = Some("demo".into());
        st.bots_ui = BotsUi::demo();

        st.harnesses = vec![
            demo_harness(
                HarnessId::Claude,
                "/usr/bin/claude",
                Some("2.4.1"),
                HarnessStatus::Available,
            ),
            demo_harness(
                HarnessId::Codex,
                "/usr/bin/codex",
                Some("0.98.0"),
                HarnessStatus::Available,
            ),
            demo_harness(
                HarnessId::OpenCode,
                "/home/me/.local/bin/opencode",
                Some("1.3.7"),
                HarnessStatus::Available,
            ),
            demo_harness(HarnessId::Agy, "", None, HarnessStatus::Missing),
        ];
        let mut presets = HarnessPresetSettings::seeded();
        presets.presets.push(HarnessPreset {
            id: "preset_opus_high".into(),
            harness: HarnessId::Claude,
            name: "Opus deep".into(),
            model: Some("claude-opus-4-6".into()),
            reasoning: Some("high".into()),
            service_tier: None,
            look: None,
        });
        presets.presets.push(HarnessPreset {
            id: "preset_codex_fast".into(),
            harness: HarnessId::Codex,
            name: "Fast".into(),
            model: Some("gpt-5.4".into()),
            reasoning: Some("low".into()),
            service_tier: Some("priority".into()),
            look: None,
        });
        presets
            .default_preset_id_by_harness
            .set(HarnessId::Claude, Some("preset_opus_high".into()));
        presets
            .default_preset_id_by_harness
            .set(HarnessId::Codex, Some("preset_codex_fast".into()));
        st.presets = presets;
        st.catalog = demo_catalog();
        st.models_loaded = true;

        st.mcp = mcp::McpSettings::demo();

        st.hosts = Some(HostOverview {
            identity: HostIdentity {
                host_id: "host_local".into(),
                name: "workstation".into(),
            },
            accepts_pairing: true,
            pairing_blocked: None,
            password_set: true,
            peers: vec![
                demo_peer("host_mac", "mac-studio", PeerLinkState::Connected, 2),
                demo_peer("host_laptop", "travel-laptop", PeerLinkState::Offline, 0),
            ],
        });

        st.notifications.quiet_routine_turns = true;
        st.usage = usage::UsagePlanUiState::demo();

        st.auto_summaries.enabled = true;
        st.summary_model = TextEdit::new(st.auto_summaries.models.of(st.auto_summaries.provider));
        st.summary_providers = SummaryProvider::ALL
            .into_iter()
            .map(|provider| SummaryProviderState {
                provider,
                available: provider != SummaryProvider::Opencode,
                reason: (provider == SummaryProvider::Opencode)
                    .then(|| "OpenCode isn't signed in to a provider.".into()),
            })
            .collect();
        st.summary_ui.saved = Some(st.auto_summaries.clone());
        st.idle_compaction.codex = false;
        st.idle_minutes = Some(IdleMinutes {
            claude: 55,
            codex: 25,
            opencode: 25,
        });
        st.remote = Some(RemoteAccessView {
            saved: Some(RemoteAccess {
                mode: RemoteAccessMode::Tailscale,
                bind: None,
                owner_login: Some("me@example.com".into()),
            }),
            running: RunningAccess {
                mode: RemoteAccessMode::Tailscale,
                origin: "https://workstation.tailnet.example".into(),
                warnings: Vec::new(),
            },
            password_set: true,
            addresses: vec!["100.64.0.7".into()],
            tailscale: TailscaleView::Connected {
                hostname: "workstation.tailnet.example".into(),
                owner_login: Some("me@example.com".into()),
            },
            can_restart: true,
        });
        st.updates = updates::UpdatesUiState::demo();
        st.telemetry = telemetry::TelemetryUiState::demo();
        st.access = access::AccessState::demo(st.hosts.as_ref(), st.remote.as_ref());
        st
    }

    /// True while the rail's search has words in it.
    pub fn searching(&self) -> bool {
        !search_terms(&self.search.text).is_empty()
    }
}

fn demo_label(
    id: &str,
    name: &str,
    color: StatusLabelColor,
    description: &str,
    created_by: StatusLabelCreator,
) -> StatusLabel {
    StatusLabel {
        id: id.into(),
        name: name.into(),
        color,
        description: description.into(),
        created_by,
    }
}

fn demo_model(
    id: &str,
    label: &str,
    reasoning: &[&str],
    default_reasoning: Option<&str>,
    provider: Option<&str>,
    service_tiers: Option<Vec<ServiceTier>>,
) -> HarnessModel {
    HarnessModel {
        id: id.into(),
        label: label.into(),
        reasoning: reasoning.iter().map(|level| (*level).to_owned()).collect(),
        default_reasoning: default_reasoning.map(str::to_owned),
        provider: provider.map(str::to_owned),
        service_tiers,
    }
}

fn demo_provider(
    harness: HarnessId,
    source: CatalogSource,
    models: Vec<HarnessModel>,
) -> HarnessProviderCatalog {
    HarnessProviderCatalog {
        harness,
        source,
        refreshed_at: Some("2026-12-10T09:41:00Z".into()),
        error: None,
        models,
    }
}

/// Offline demo catalogue: the models the launch menu and preset editor offer.
fn demo_catalog() -> HarnessModelCatalog {
    let mut catalog = HarnessModelCatalog::default();
    catalog.providers.claude = Some(demo_provider(
        HarnessId::Claude,
        CatalogSource::Cli,
        vec![
            demo_model(
                "claude-opus-4-6",
                "Opus 4.6",
                &["low", "medium", "high"],
                Some("high"),
                None,
                None,
            ),
            demo_model(
                "claude-sonnet-4-5",
                "Sonnet 4.5",
                &["low", "medium", "high"],
                Some("medium"),
                None,
                None,
            ),
        ],
    ));
    catalog.providers.codex = Some(demo_provider(
        HarnessId::Codex,
        CatalogSource::Cli,
        vec![
            demo_model(
                "gpt-5.4",
                "GPT-5.4",
                &["low", "medium", "high"],
                Some("medium"),
                None,
                Some(vec![ServiceTier {
                    id: "priority".into(),
                    label: "Fast".into(),
                }]),
            ),
            demo_model(
                "gpt-5.4-mini",
                "GPT-5.4 mini",
                &["low", "medium"],
                Some("low"),
                None,
                None,
            ),
        ],
    ));
    catalog.providers.opencode = Some(demo_provider(
        HarnessId::OpenCode,
        CatalogSource::Api,
        vec![
            demo_model(
                "sonnet",
                "Sonnet",
                &["low", "medium", "high"],
                Some("medium"),
                Some("Zen"),
                None,
            ),
            demo_model("glm-5", "GLM-5", &[], None, Some("Zen"), None),
        ],
    ));
    catalog
}

fn demo_harness(
    harness: HarnessId,
    path: &str,
    version: Option<&str>,
    status: HarnessStatus,
) -> HarnessInstallation {
    HarnessInstallation {
        id: format!("harness_{}", harness.as_str()),
        harness,
        executable_path: path.into(),
        version: version.map(str::to_owned),
        status,
        discovered_at: "2026-12-08T09:00:00Z".into(),
        last_checked_at: "2026-12-10T09:00:00Z".into(),
        capabilities: None,
    }
}

fn demo_peer(id: &str, name: &str, state: PeerLinkState, links: usize) -> PeerHost {
    PeerHost {
        host_id: id.into(),
        name: name.into(),
        direction: PeerDirection::Outbound,
        url: Some(format!("https://{name}.tailnet.example")),
        grant_id: None,
        show_agents: true,
        created_at: "2026-11-20T10:00:00Z".into(),
        last_connected_at: Some("2026-12-10T09:00:00Z".into()),
        last_error: None,
        link: PeerLinkStatus {
            state,
            error: None,
            since: "2026-12-10T09:00:00Z".into(),
        },
        projects: (0..links)
            .map(|i| ProjectLink {
                host_id: id.into(),
                project_id: format!("proj_{i}"),
                project_name: format!("project-{i}"),
                remote_project_id: format!("remote_{i}"),
                remote_project_name: format!("project-{i}"),
                created_at: "2026-11-20T10:00:00Z".into(),
            })
            .collect(),
    }
}

/// A new bot with the settings `BotSettings.vue` gives one.
fn new_bot(id: &str, name: &str, harness: HarnessId) -> Bot {
    Bot {
        id: id.into(),
        name: name.into(),
        host: None,
        harness,
        model: None,
        reasoning: None,
        service_tier: None,
        avatar: BotAvatar {
            kind: BotAvatarKind::Face,
            look: default_assistant_look(),
            emoji: None,
            picture: None,
        },
        purview: BotPurview::None,
        instructions: String::new(),
        enabled: true,
        memory: true,
        memory_budget_tokens: 4000,
        voice: Default::default(),
        digests: false,
        focus: false,
        requests: false,
        discord: Default::default(),
        pinned: false,
    }
}

/// A trimmed CSS font family, via the protocol's checked deserialiser.
pub fn font_family(value: &str) -> FontFamily {
    serde_json::from_value(Value::String(value.to_owned())).unwrap_or_default()
}

/// The kebab-case wire name of a serde unit enum, such as `jetbrains-nerd`.
pub fn wire_name<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub const UI_FONTS: [(UiFontPreset, &str); 6] = [
    (UiFontPreset::Inter, "Inter"),
    (UiFontPreset::Geist, "Geist"),
    (UiFontPreset::FiraSans, "Fira Sans"),
    (UiFontPreset::IbmPlexSans, "IBM Plex Sans"),
    (UiFontPreset::System, "System"),
    (UiFontPreset::Custom, "Custom"),
];

pub const TERMINAL_FONTS: [(TerminalFontPreset, &str); 10] = [
    (
        TerminalFontPreset::JetbrainsNerd,
        "JetBrains Mono Nerd Font (installed)",
    ),
    (TerminalFontPreset::JetbrainsMono, "JetBrains Mono"),
    (TerminalFontPreset::GeistMono, "Geist Mono"),
    (TerminalFontPreset::FiraCode, "Fira Code"),
    (TerminalFontPreset::Iosevka, "Iosevka"),
    (TerminalFontPreset::IbmPlexMono, "IBM Plex Mono"),
    (TerminalFontPreset::SourceCodePro, "Source Code Pro"),
    (TerminalFontPreset::ComicMono, "Comic Mono"),
    (TerminalFontPreset::SystemMono, "System monospace"),
    (TerminalFontPreset::Custom, "Custom"),
];

pub fn harness_label(harness: HarnessId) -> &'static str {
    match harness {
        HarnessId::Claude => "Claude Code",
        HarnessId::Codex => "Codex",
        HarnessId::OpenCode => "OpenCode",
        HarnessId::Agy => "Antigravity",
    }
}

pub fn purview_label(purview: &BotPurview) -> String {
    match purview {
        BotPurview::None => "No projects".into(),
        BotPurview::All => "All projects".into(),
        BotPurview::Projects { project_ids } => match project_ids.len() {
            1 => "1 project".into(),
            n => format!("{n} projects"),
        },
    }
}

/// The notification sources Settings lists, with their labels.
pub const NOTIFICATION_SOURCES: [(&str, &str); 7] = [
    ("agent_requests", "Agent requests"),
    ("integrated_permission", "Permission prompts"),
    ("integrated_turn_finished", "Finished turns"),
    ("agent_failures", "Agent failures"),
    ("process_terminal", "Process exits"),
    ("process_failures", "Process failures"),
    ("process_bells", "Terminal bells"),
];

pub fn source_level(n: &NotificationSettings, key: &str) -> DeliveryLevel {
    let s = &n.sources;
    match key {
        "agent_requests" => s.agent_requests,
        "integrated_permission" => s.integrated_permission,
        "integrated_turn_finished" => s.integrated_turn_finished,
        "agent_failures" => s.agent_failures,
        "process_terminal" => s.process_terminal,
        "process_failures" => s.process_failures,
        _ => s.process_bells,
    }
}

fn set_source_level(n: &mut NotificationSettings, key: &str, level: DeliveryLevel) {
    let s = &mut n.sources;
    let slot = match key {
        "agent_requests" => &mut s.agent_requests,
        "integrated_permission" => &mut s.integrated_permission,
        "integrated_turn_finished" => &mut s.integrated_turn_finished,
        "agent_failures" => &mut s.agent_failures,
        "process_terminal" => &mut s.process_terminal,
        "process_failures" => &mut s.process_failures,
        _ => &mut s.process_bells,
    };
    *slot = level;
}

impl AppState {
    fn settings_live(&self) -> bool {
        self.conn == ConnState::Live && self.net.is_some()
    }

    fn settings_send(&self, mut cmd: NetCommand) {
        if self.conn != ConnState::Live {
            return;
        }
        if let Some(net) = &self.net {
            scope_setting(&mut cmd, &self.settings.host);
            if let Some(host) = self.settings.host.selected()
                && matches!(&cmd, NetCommand::HttpGet { id, .. } | NetCommand::HttpPost { id, .. }
                    | NetCommand::HttpPut { id, .. } | NetCommand::HttpDelete { id, .. }
                    if id.contains("#h"))
                && !self.host_connected(HostList::Connected, host)
            {
                return;
            }
            net.send(cmd);
        }
    }

    fn read_appearance(&mut self) {
        if self.settings.appearance_saving {
            self.settings.appearance_reload = true;
            return;
        }
        self.settings.appearance_generation = self.settings.appearance_generation.wrapping_add(1);
        self.settings_get(
            &format!("appearance:{}", self.settings.appearance_generation),
            "/api/settings/appearance",
        );
    }

    fn settings_get(&self, id: &str, path: &str) {
        self.settings_send(NetCommand::HttpGet {
            id: format!("settings:{id}"),
            path: path.into(),
        });
    }

    pub(super) fn mcp_on_disconnect(&mut self) {
        self.settings_bots_on_disconnect();
        self.settings.host.refence();
        self.access_on_disconnect();
        self.host_edit_on_disconnect();
        self.settings_drop_host_data();
        self.settings.notifications_ui.desktop_clear();
        self.settings.loaded = false;
        self.usage_telemetry_reset();
    }

    /// Where a write opened for `pin` goes, or why it is refused: the page moved to another
    /// host since, or the pinned paired host (or this connection) is down. A refused write
    /// never falls back to this host and leaves what the page shows untouched.
    pub(super) fn settings_host_write_path(
        &self,
        pin: &HostPin,
        path: &str,
    ) -> Result<String, String> {
        let remote_down = pin.host.is_some() && !self.settings_live();
        self.host_write_path(HostList::Connected, &self.settings.host, pin, path)
            .filter(|_| !remote_down)
            .ok_or_else(|| match pin.host.as_deref() {
                Some(h) if self.settings.host.holds(pin) => {
                    format!("{h} isn't connected, so nothing was changed.")
                }
                _ => "Settings moved to another host, so nothing was changed.".into(),
            })
    }

    /// Choose the host Settings shows (`SettingsPage.vue` `selectHost`). A change drops the
    /// previous host's MCP servers and test results, closes MCP dialogs pinned to it, clears the
    /// search and leaves a page that doesn't follow the host, then reads the new host's servers.
    pub fn settings_choose_host(&mut self, host: Option<String>) {
        let next = host.as_deref().filter(|host| !host.is_empty()).map(str::to_owned);
        let changed = next.as_deref() != self.settings.host.selected();
        if changed {
            self.settings_bots_leave_restart();
            self.access_on_leave();
        }
        if !self.settings.host.select(host) {
            return;
        }
        if changed {
            self.access_on_host_change();
        }
        self.settings_drop_host_data();
        if let Some(hosts) = &self.settings.hosts {
            self.settings.host.observe(&hosts.peers);
        }
        let remote = self.settings.host.selected().is_some();
        if remote {
            self.settings.mobile_list_open = false;
            self.settings.search = TextEdit::new("");
            if !self.settings.section.follows_host() {
                self.settings.section = SettingsSection::McpServers;
            }
            self.ensure_hosts_loaded();
        } else if self.tab == Tab::Settings && self.settings.section == SettingsSection::History {
            self.settings_history_enter();
        }
        self.settings_read_owner();
        self.mcp_reload_list();
        self.settings_ensure_scoped_data();
    }

    fn settings_observe_peer(&mut self, peers: &[PeerHost]) -> bool {
        let Some(name) = self.settings.host.selected() else { return false };
        let connected = peers.iter().any(|p| p.name == name && p.link.state == PeerLinkState::Connected);
        let changed = self.host_connected(HostList::Connected, name) != connected;
        if self.settings.host.observe(peers) || changed {
            self.settings.host.refence();
            self.settings_drop_host_data();
            return connected;
        }
        false
    }

    /// Read the host-scoped settings page currently shown, if any.
    fn settings_ensure_scoped_data(&mut self) {
        if !self.settings_live() {
            return;
        }
        let query = self.settings.search.text.clone();
        let searching = self.settings.searching();
        if self.settings.section == SettingsSection::About
            || (searching
                && SettingsSection::About.matches(&query)
                && !self.settings.updates.loaded)
        {
            self.settings_refresh_updates();
        }
        if self.settings.section == SettingsSection::Telemetry
            || (searching && SettingsSection::Telemetry.matches(&query))
        {
            self.settings_ensure_telemetry();
        }
    }

    /// Load host-scoped pages a search result brings on screen, without reloading on every
    /// keystroke once they are loaded.
    pub fn settings_search_changed(&mut self) {
        if !self.settings_live() || !self.settings.searching() {
            return;
        }
        let query = self.settings.search.text.clone();
        if SettingsSection::About.matches(&query) && !self.settings.updates.loaded {
            self.settings_refresh_updates();
        }
        if SettingsSection::Telemetry.matches(&query) {
            self.settings_ensure_telemetry();
        }
    }

    /// Forget what the chosen host's pages hold, secrets included, and close their dialogs.
    fn settings_drop_host_data(&mut self) {
        self.settings_summary_drop_host();
        self.settings_presets_reset_pending();
        self.settings.updates.reset();
        self.settings.telemetry.reset();
        let pending_callback = !self.settings.mcp.pending_callback_pastes.is_empty();
        self.settings_bots_drop_host_data();
        let st = &mut self.settings;
        st.reset_owner();
        st.usage.reset();
        st.mcp.reset_host();
        st.figures.reset();
        if matches!(st.confirm, Some(SettingsConfirm::RemoveMcp { .. })) {
            st.confirm = None;
        }
        st.notifications_reset_state(st.host.selected().is_some());
        st.error = None;
        self.history_settings_reset();
        if pending_callback {
            self.mcp_callback_paste_unconfirmed();
        }
    }

    /// Leaving Settings returns it to this host, as Vue's page does when unmounted, forgets
    /// host-scoped state, and drops a paired host's MCP servers; the next visit reads this host's
    /// settings again.
    pub(crate) fn settings_on_leave(&mut self) {
        self.settings_bots_on_leave();
        self.host_edit_cancel_unlink();
        self.mcp_on_leave();
        self.settings.updates.reset();
        self.settings.telemetry.reset();
        self.settings_usage_on_leave();
        self.access_on_leave();
        self.settings.figures.close_example();
        self.settings_summary_reset_pending();
        self.settings_presets_reset_pending();
        if self.settings.host.selected().is_some() {
            self.settings.host.select(None);
            self.settings_drop_host_data();
            self.settings.loaded = false;
            if self.settings_live() {
                self.ensure_launch_profiles();
                self.settings_read_notifications();
            }
        }
        self.history_settings_reset();
    }

    /// Some navigation sets `tab` without `open_tab`; each poll drops a paired host's MCP
    /// servers and dialogs once Settings isn't showing, whatever moved away from it. On this
    /// host, host-scoped About/telemetry state and secrets are forgotten too.
    pub(crate) fn settings_left_behind(&mut self) -> bool {
        if self.tab == Tab::Settings {
            return false;
        }
        if self.settings.host.selected().is_none() {
            let scoped = self.settings.access.has_page_state()
                || self.settings.figures.example.is_some()
                || self.settings.bot_editor.is_some()
                || self.settings.bots_ui.has_modal_open()
                || self.settings.mcp.has_modal_open()
                || !self.settings.mcp.pasted.is_empty()
                || self.settings.mcp.import_result.is_some()
                || self.settings.updates.state.is_some()
                || self.settings.updates.confirm.is_some()
                || self.settings.updates.loaded
                || self.settings.updates.loading
                || self.settings.telemetry.loaded
                || self.settings.telemetry.loading
                || self.settings.telemetry.saving
                || !self.settings.telemetry.api_key.text.is_empty()
                || !self.settings.telemetry.saved.api_key.is_empty()
                || !self.settings.telemetry.note.text.is_empty();
            if scoped {
                self.settings.figures.close_example();
                if self.settings.bot_editor.is_some() || self.settings.bots_ui.has_modal_open() {
                    self.settings_bots_on_leave();
                }
                self.mcp_on_leave();
                self.access_on_leave();
                self.settings.updates.reset();
                self.settings.telemetry.reset();
            }
            return scoped;
        }
        self.settings_on_leave();
        true
    }

    /// Open Settings on a page.
    pub fn open_settings(&mut self, section: SettingsSection) {
        let previous = self.settings.section;
        if self.tab == Tab::Settings && previous != section {
            self.settings_bots_on_select_section(section);
            self.access_on_section_leave(previous);
        }
        if !section.follows_host() {
            self.settings_choose_host(None);
        }
        let previous = self.settings.section;
        if previous == SettingsSection::History && section != SettingsSection::History {
            self.history_settings_reset();
        }
        self.settings.section = section;
        self.settings.mobile_list_open = false;
        self.open_tab(Tab::Settings);
        if section == SettingsSection::Hosts {
            self.host_edit_sync_overview();
        }
        if section == SettingsSection::Notifications {
            self.ensure_notifications_page_loaded();
        }
        self.access_load_all();
        self.access_on_open_section(section);
    }

    /// Phone: open Settings on its section list.
    pub fn open_mobile_settings(&mut self) {
        self.settings.mobile_list_open = true;
        self.open_mobile_tab(Tab::Settings);
    }

    pub fn settings_select(&mut self, section: SettingsSection) {
        let previous = self.settings.section;
        if previous == SettingsSection::History && section != SettingsSection::History {
            self.history_settings_reset();
        }
        if section != SettingsSection::About {
            self.settings.updates.confirm = None;
            self.settings.updates.poll_at = None;
        }
        if self.settings.section == SettingsSection::Telemetry
            && section != SettingsSection::Telemetry
        {
            self.settings.telemetry.reset();
        }
        if previous != section {
            self.access_on_section_leave(previous);
        }
        self.settings_bots_on_select_section(section);
        self.settings.section = section;
        self.settings.mobile_list_open = false;
        self.settings.confirm = None;
        self.host_edit_cancel_unlink();
        // As in Vue, opening a page from the results closes the search.
        self.settings.search = TextEdit::new("");
        if section == SettingsSection::Hosts {
            self.host_edit_sync_overview();
        }
        if section == SettingsSection::History && previous != SettingsSection::History {
            self.settings_history_enter();
        }
        if section == SettingsSection::About {
            self.settings_refresh_updates();
        } else if section == SettingsSection::Telemetry {
            self.settings_ensure_telemetry();
        }
        if section == SettingsSection::Notifications {
            self.ensure_notifications_page_loaded();
        }
        if previous != section {
            self.access_on_open_section(section);
        }
    }

    /// Clear the rail's search, keeping focus in the field.
    pub fn settings_clear_search(&mut self) {
        let focused = self.settings.search.focused;
        self.settings.search = TextEdit::new("");
        self.settings.search.focused = focused;
    }

    /// `/` focuses the rail's search, as in `SettingsPage.vue`.
    pub fn settings_focus_search(&mut self) {
        self.settings.search.focused = true;
    }

    /// True when a settings text field has the keyboard.
    pub fn settings_text_focused(&self) -> bool {
        let st = &self.settings;
        st.search.focused
            || st.ui_font_custom.focused
            || st.terminal_font_custom.focused
            || st.summary_model.focused
            || st.telemetry.api_key.focused
            || st.telemetry.note.focused
            || st.usage.any_focused()
            || st.access.text_focused()
            || st.bot_editor.as_ref().is_some_and(BotEditor::text_focused)
            || st.bots_ui.text_focused()
            || st.peer_edit.peers.values().any(|ui| {
                ui.link_form.as_ref().is_some_and(|form| {
                    form.local_combo.is_open() || form.remote_combo.is_open()
                })
            })
    }

    /// Load every page's records once per connection.
    pub fn ensure_settings_loaded(&mut self) {
        if self.settings.section == SettingsSection::Hosts {
            self.host_edit_sync_overview();
        }
        if !self.settings_live() {
            return;
        }
        self.settings_ensure_scoped_data();
        if self.settings.section == SettingsSection::History {
            self.settings_history_enter();
        }
        if self.settings.loaded {
            return;
        }
        self.settings.loaded = true;
        self.settings.error = None;
        self.read_appearance();
        self.settings_read_owner();
        self.mcp_reload_list();
        self.settings_get("hosts", "/api/hosts");
        self.access_load_all();
    }

    fn settings_read_owner(&mut self) {
        self.settings_get("labels", "/api/settings/status-labels");
        self.settings_get("bots", "/api/settings/bots");
        self.settings_get("harnesses", "/api/harnesses");
        self.settings_get("presets", "/api/settings/harness-presets");
        self.settings_get("models", "/api/harnesses/models");
        self.settings_read_usage_plans();
        self.settings_read_notifications();
        self.settings_get("auto_summaries", "/api/settings/auto-summaries");
        self.settings_get("idle_compaction", "/api/settings/idle-compaction");
        self.settings_figures_read();
    }

    /// A new connection reads settings again.
    pub(crate) fn settings_on_connected(&mut self) {
        // Nothing sent before the drop may land. A paired host's page also forgets its servers
        // (and their secrets) and closes its MCP dialogs, so nothing typed before replays.
        self.settings_bots_on_connected();
        self.settings.host.refence();
        self.settings_usage_on_connected();
        self.settings_summary_reset_pending();
        self.settings_presets_reset_pending();
        self.host_edit_on_connected();
        self.settings.updates.reset();
        self.settings.telemetry.reset();
        self.access_on_connected();
        self.usage_telemetry_reset();
        if self.settings.host.selected().is_some() {
            self.settings_drop_host_data();
        }
        self.history_settings_reset();
        self.mcp_on_connected();
        self.settings.loaded = false;
        self.settings.appearance_loaded = false;
        self.settings.appearance_saving = false;
        self.settings.appearance_dirty = false;
        self.settings.appearance_reload = false;
        self.settings.bots_loaded = false;
        self.settings.presets_loaded = false;
        self.settings.notifications_loaded = false;
        self.settings.auto_summaries_loaded = false;
        self.settings.idle_compaction_loaded = false;
        self.settings.models_loaded = false;
        self.settings.models_refreshing = false;
        self.settings_notifications_reset_for_connection();
        self.settings.figures.reset();
        if self.tab == Tab::Settings {
            self.ensure_settings_loaded();
        } else if self.settings_live() {
            self.read_appearance();
            // The launch menu needs the harnesses, presets and model catalogue
            // without Settings ever being opened.
            self.ensure_launch_profiles();
            self.settings_read_notifications();
        }
        self.usage_telemetry_refresh();
    }

    /// Read what the launch menu needs unless it is already here. Cheap to call
    /// before opening New conversation.
    pub fn ensure_launch_profiles(&mut self) {
        if !self.settings_live() {
            return;
        }
        self.settings_get("harnesses", "/api/harnesses");
        self.settings_get("presets", "/api/settings/harness-presets");
        if !self.settings.models_loaded {
            self.settings_get("models", "/api/harnesses/models");
        }
    }

    /// Live refresh when another client or agent changes settings or MCP servers.
    pub(crate) fn settings_on_data_changed(&mut self, payload: &Value) {
        let Some(topics) = payload.get("topics") else {
            return;
        };
        let topics: Vec<ChangeTopic> = serde_json::from_value(topics.clone()).unwrap_or_default();
        let settings_changed = topics.contains(&ChangeTopic::Settings);
        let mcp_changed = topics.contains(&ChangeTopic::McpServers);
        let semantic_changed = topics.contains(&ChangeTopic::SemanticSearch);
        let updates_changed = topics.contains(&ChangeTopic::Updates);
        if !updates_changed && !settings_changed && !mcp_changed && !semantic_changed {
            return;
        }
        if settings_changed {
            // Subscription prices and the currency rate feed the Usage page's plan values.
            self.usage.loaded_days = None;
            if self.tab == Tab::Usage {
                self.ensure_usage_loaded();
            }
            self.usage_telemetry_refresh();
        }
        if self.tab != Tab::Settings {
            if settings_changed && self.settings_live() {
                self.read_appearance();
                self.ensure_launch_profiles();
                self.settings_read_notifications();
            }
            if settings_changed || mcp_changed {
                self.settings.loaded = false;
            }
            return;
        }
        if !self.settings_live() {
            return;
        }
        if settings_changed {
            self.read_appearance();
            self.settings_read_owner();
            self.settings_get("hosts", "/api/hosts");
            self.access_reload_remote();
        }
        if mcp_changed && self.settings.host.selected().is_none() {
            self.mcp_reload_list();
        }
        if semantic_changed
            && self.settings.section == SettingsSection::History
            && self.settings.host.selected().is_none()
        {
            self.settings_history_on_semantic_changed();
        }
        if updates_changed
            && self.settings.host.selected().is_none()
            && (self.settings.section == SettingsSection::About
                || (self.settings.searching()
                    && SettingsSection::About.matches(&self.settings.search.text)))
        {
            self.settings_refresh_updates();
        }
    }

    pub(crate) fn settings_on_net_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let kind = id.strip_prefix("settings:").unwrap_or(id);
        if kind.starts_with("host_edit:") {
            self.host_edit_on_reply(kind, ok, result, error);
            return;
        }
        // MCP and notification requests are fenced to the host choice; drop a reply from
        // before a host change or reconnect, and any unfenced reply.
        let fenced = kind.contains("#h");
        let kind = if fenced {
            match self.settings.host.admit(kind) {
                Some(base) => base,
                None => return,
            }
        } else if kind.starts_with("bot_restart:") || kind.starts_with("mcp") || kind.starts_with("figure") || kind.starts_with("history_") || kind.starts_with("usage_plans")
            || kind.starts_with("telemetry:") || kind.starts_with("updates:") || (self.settings.host.selected().is_some() && scoped_setting(kind)) {
            return;
        } else {
            kind
        };
        if kind.starts_with("notifications_") {
            self.settings_notifications_on_reply(kind, fenced, ok, result, error);
            return;
        }
        if self.settings_history_on_reply(kind, ok, result.as_ref(), error.as_deref()) {
            return;
        }
        if kind.starts_with("updates:") {
            self.settings_updates_on_reply(kind, ok, result, error);
            return;
        }
        if kind.starts_with("telemetry:") {
            self.settings_telemetry_on_reply(kind, ok, result, error);
            return;
        }
        if kind == usage::USAGE_PLANS_ID || kind == usage::USAGE_SAVE_ID {
            self.settings_usage_on_reply(kind, ok, result, error);
            return;
        }
        if kind.starts_with("figures") || kind.starts_with("figure_templates") {
            self.figures_settings_on_net_reply(kind, ok, result, error);
            return;
        }
        if kind.starts_with("access:") {
            self.access_on_reply(kind, ok, result, error);
            return;
        }
        if self.settings_bots_on_net_reply(kind, ok, result.as_ref(), error.as_deref()) {
            return;
        }
        if self.settings_summary_on_reply(kind, fenced, ok, result.as_ref(), error.as_deref()) {
            return;
        }
        if self.settings_presets_on_reply(kind, fenced, ok, result.as_ref(), error.as_deref()) {
            return;
        }
        let mut reload = false;
        let kind = if let Some((op @ ("appearance" | "appearance_save"), generation)) =
            kind.split_once(':')
        {
            if generation.parse().ok() != Some(self.settings.appearance_generation) {
                return;
            }
            if op == "appearance_save" {
                self.settings.appearance_saving = false;
                reload = std::mem::take(&mut self.settings.appearance_reload);
                if std::mem::take(&mut self.settings.appearance_dirty) && ok {
                    // Preserve the newer draft instead of installing an older full settings record.
                    self.settings.appearance_reload = reload;
                    self.settings_save_appearance();
                    return;
                }
            }
            op
        } else {
            if matches!(kind, "appearance" | "appearance_save")
                && self.settings.appearance_generation != 0
            {
                return;
            }
            kind
        };
        if kind.starts_with("mcp") {
            self.mcp_on_reply(kind, ok, result, error);
            return;
        }
        if !ok {
            // Remote access shows its own empty state; its failure needn't mark every page.
            if kind != "remote" {
                self.settings.error =
                    Some(error.unwrap_or_else(|| "Settings request failed".into()));
            }
            // A failed write reloads the page's records so local state matches the server.
            // A failed initial GET clears `loaded` so revisiting Settings retries it.
            match kind {
                "appearance" | "labels" | "bots" | "harnesses" | "presets" | "models"
                | "hosts" | "notifications" | "auto_summaries" | "idle_compaction" | "remote" => {
                    self.settings.loaded = false;
                }
                "models_refresh" => {
                    self.settings.models_refreshing = false;
                    self.settings_get("models", "/api/harnesses/models");
                }
                "label_save" | "label_delete" => {
                    self.settings_get("labels", "/api/settings/status-labels")
                }
                "presets_save" => self.settings_get("presets", "/api/settings/harness-presets"),
                "unpair" => self.settings_get("hosts", "/api/hosts"),
                "appearance_save" => self.read_appearance(),
                "notifications_save" => {
                    self.settings_get("notifications", "/api/settings/notifications")
                }
                "idle_compaction_save" => {
                    self.settings_get("idle_compaction", "/api/settings/idle-compaction")
                }
                _ => {}
            }
            return;
        }
        if ok && kind.ends_with("_save") && self.tab == super::Tab::Settings {
            self.shell.feedback = Some((super::shell::Feedback::Saved, None));
        }
        let val = result.unwrap_or(Value::Null);
        let mut models_updated = false;
        let mut hosts_changed = false;
        if self.settings.host.selected().is_some() && matches!(kind, "presets_save" | "models_refresh") {
            self.reset_mention_presets();
        }
        let local_launch = self.settings.host.selected().is_none() && self.launch_target_host().is_none();
        let mut host_observation: Option<(Option<HostOverview>, HostOverview)> = None;
        let mut remote_observation: Option<RemoteAccessView> = None;
        let st = &mut self.settings;
        match kind {
            "appearance" | "appearance_save" => {
                if let Ok(a) = serde_json::from_value::<AppearanceSettings>(val) {
                    st.ui_font_custom = TextEdit::new(a.ui_font.custom_family.as_str());
                    st.terminal_font_custom = TextEdit::new(a.terminal_font.custom_family.as_str());
                    st.appearance = a;
                    st.appearance_loaded = true;
                } else {
                    st.error = Some("Invalid appearance settings".into());
                    st.appearance_loaded = false;
                }
                if reload {
                    self.read_appearance();
                }
            }
            "labels" | "label_save" | "label_delete" => {
                if let Ok(l) = serde_json::from_value::<StatusLabelSettings>(val) {
                    st.labels = l.labels;
                }
            }
            "harnesses" => {
                if let Ok(list) = serde_json::from_value::<HarnessList>(val) {
                    st.harnesses = list.harnesses;
                }
            }
            "presets" | "presets_save" => {
                if let Ok(p) = serde_json::from_value::<HarnessPresetSettings>(val) {
                    let harness = self.shell.launch_harness;
                    let selected = local_launch
                        .then(|| {
                            st.selected_launch_profile(harness, self.shell.launch_preset)
                                .id
                        })
                        .flatten();
                    st.presets = p;
                    if let Some(id) = selected {
                        self.shell.launch_preset = st
                            .launch_profiles(harness)
                            .iter()
                            .position(|profile| profile.id.as_ref() == Some(&id))
                            .unwrap_or(0);
                    }
                    st.presets_loaded = true;
                }
            }
            "models" | "models_refresh" => {
                if kind == "models_refresh" {
                    st.models_refreshing = false;
                }
                match serde_json::from_value::<HarnessModelCatalog>(val) {
                    Ok(catalog) => {
                        st.catalog = catalog;
                        st.models_loaded = true;
                        models_updated = true;
                    }
                    Err(_) => st.error = Some("Invalid model catalogue".into()),
                }
            }
            "hosts" | "unpair" => {
                if let Ok(h) = serde_json::from_value::<HostOverview>(val) {
                    let peers_changed = self.settings_observe_peer(&h.peers);
                    let previous = self.settings.hosts.replace(h.clone());
                    host_observation = Some((previous, h));
                    if peers_changed && self.tab == Tab::Settings {
                        self.settings_ensure_scoped_data();
                        self.settings_read_owner();
                        self.mcp_reload_list();
                    }
                    hosts_changed = true;
                }
            }
            "notifications" | "notifications_save" => {
                if let Ok(n) = serde_json::from_value::<NotificationSettings>(val) {
                    st.notifications = n;
                    st.notifications_loaded = true;
                }
            }
            "idle_compaction" => {
                if let Ok(read) = serde_json::from_value::<IdleCompactionRead>(val) {
                    st.idle_compaction = read.settings;
                    st.idle_minutes = read.after_minutes;
                    st.idle_compaction_loaded = true;
                }
            }
            "idle_compaction_save" => {
                if let Ok(i) = serde_json::from_value::<IdleCompactionSettings>(val) {
                    st.idle_compaction = i;
                    st.idle_compaction_loaded = true;
                }
            }
            "remote" => {
                if let Ok(r) = serde_json::from_value::<RemoteAccessView>(val) {
                    st.remote = Some(r.clone());
                    remote_observation = Some(r);
                }
            }
            _ => {}
        }
        if models_updated {
            self.settings_bots_on_catalog_loaded();
        }
        if hosts_changed {
            self.host_edit_sync_overview();
        }
        if let Some((previous, next)) = host_observation {
            self.access_observe_hosts(previous.as_ref(), &next);
        }
        if let Some(view) = remote_observation {
            self.settings.access.apply_remote_view(&view, false);
        }
    }

    // ── Look & feel ────────────────────────────────────────────────────────

    pub fn conversation_width(&self) -> f32 {
        match self.settings.appearance.conversation_width {
            ConversationWidth::Narrow => 680.0,
            ConversationWidth::Default => crate::ds::sz::CONVERSATION_MAX_W,
            ConversationWidth::Wide => 1040.0,
            ConversationWidth::Full => f32::MAX,
        }
    }

    /// The column wide tables and media may span (`resolveConversationBreakoutMaxWidth`), or
    /// `None` when they keep to the reading column: breakout is off or the column is full.
    pub fn conversation_breakout_width(&self) -> Option<f32> {
        let a = &self.settings.appearance;
        match (a.conversation_breakout, a.conversation_width) {
            (ConversationBreakout::Off, _) | (_, ConversationWidth::Full) => None,
            (ConversationBreakout::Full, _) => Some(f32::MAX),
            (ConversationBreakout::Wider, ConversationWidth::Narrow) => Some(1000.0),
            (ConversationBreakout::Wider, ConversationWidth::Wide) => Some(1360.0),
            (ConversationBreakout::Wider, ConversationWidth::Default) => Some(1120.0),
        }
    }

    pub fn conversation_size(&self, mobile: bool) -> f32 {
        let a = &self.settings.appearance;
        bounded_value(if mobile {
            &a.mobile_conversation_font_size_px
        } else {
            &a.conversation_font_size_px
        }) as f32
    }

    pub fn terminal_size(&self, mobile: bool) -> f32 {
        let a = &self.settings.appearance;
        bounded_value(if mobile {
            &a.mobile_terminal_font_size_px
        } else {
            &a.terminal_font_size_px
        }) as f32
    }

    fn settings_save_appearance(&mut self) {
        if self.settings_live() && !self.settings.appearance_loaded {
            self.settings.error =
                Some("Still loading appearance settings — retrying from server".into());
            self.read_appearance();
            return;
        }
        if !self.settings_live() {
            return;
        }
        if self.settings.appearance_saving {
            self.settings.appearance_dirty = true;
            return;
        }
        self.settings.appearance_saving = true;
        self.settings.appearance_generation = self.settings.appearance_generation.wrapping_add(1);
        let body = serde_json::to_value(&self.settings.appearance).ok();
        self.settings_send(NetCommand::HttpPut {
            id: format!(
                "settings:appearance_save:{}",
                self.settings.appearance_generation
            ),
            path: "/api/settings/appearance".into(),
            body,
        });
    }

    pub fn settings_set_personal_project(&mut self, on: bool) {
        self.settings.appearance.personal_project = on;
        self.settings_save_appearance();
    }

    pub fn settings_set_tool_names(&mut self, on: bool) {
        self.settings.appearance.conversation_tool_names = on;
        self.settings_save_appearance();
    }

    pub fn settings_set_import_toasts(&mut self, on: bool) {
        self.settings.appearance.history_import_toasts = on;
        self.settings_save_appearance();
    }

    pub fn settings_set_terminal_container(&mut self, on: bool) {
        self.settings.appearance.terminal_container = on;
        self.settings_save_appearance();
    }

    pub fn settings_set_ui_font(&mut self, wire: &str) {
        if let Some((preset, _)) = UI_FONTS.iter().find(|(p, _)| wire_name(p) == wire) {
            self.settings.appearance.ui_font.preset = *preset;
            self.settings_save_appearance();
        }
    }

    pub fn settings_set_terminal_font(&mut self, wire: &str) {
        if let Some((preset, _)) = TERMINAL_FONTS.iter().find(|(p, _)| wire_name(p) == wire) {
            self.settings.appearance.terminal_font.preset = *preset;
            self.settings_save_appearance();
        }
    }

    /// Applies the custom font fields as typed; saves on Enter or blur.
    pub fn settings_sync_custom_fonts(&mut self, save: bool) {
        let ui = font_family(&self.settings.ui_font_custom.text);
        let term = font_family(&self.settings.terminal_font_custom.text);
        if self.settings.appearance.ui_font.custom_family == ui
            && self.settings.appearance.terminal_font.custom_family == term
        {
            return;
        }
        self.settings.appearance.ui_font.custom_family = ui;
        self.settings.appearance.terminal_font.custom_family = term;
        if save {
            self.settings_save_appearance();
        }
    }

    pub fn settings_set_diff_viewer(&mut self, viewer: DiffViewer) {
        self.settings.appearance.diff_viewer = viewer;
        self.settings_save_appearance();
    }

    /// Conversation text size in px (12 to 22), for phones when `mobile`.
    pub fn settings_set_conversation_font_size(&mut self, mobile: bool, px: u8) {
        let Some(size) = bounded_from(px) else {
            return;
        };
        let a = &mut self.settings.appearance;
        if mobile {
            a.mobile_conversation_font_size_px = size;
        } else {
            a.conversation_font_size_px = size;
        }
        self.settings_save_appearance();
    }

    /// Terminal text size in px (10 to 24), for phones when `mobile`.
    pub fn settings_set_terminal_font_size(&mut self, mobile: bool, px: u8) {
        let Some(size) = bounded_from(px) else {
            return;
        };
        let a = &mut self.settings.appearance;
        if mobile {
            a.mobile_terminal_font_size_px = size;
        } else {
            a.terminal_font_size_px = size;
        }
        self.settings_save_appearance();
    }

    pub fn settings_set_conversation_width(&mut self, width: ConversationWidth) {
        self.settings.appearance.conversation_width = width;
        self.settings_save_appearance();
    }

    pub fn settings_set_conversation_breakout(&mut self, breakout: ConversationBreakout) {
        self.settings.appearance.conversation_breakout = breakout;
        self.settings_save_appearance();
    }

    // ── Idle compaction ────────────────────────────────────────────────────

    pub fn settings_toggle_idle_compaction(&mut self, harness: &str) {
        if self.settings_live() && !self.settings.idle_compaction_loaded {
            self.settings.error =
                Some("Still loading idle compaction settings — retrying from server".into());
            self.settings_get("idle_compaction", "/api/settings/idle-compaction");
            return;
        }
        let i = &mut self.settings.idle_compaction;
        match harness {
            "claude" => i.claude = !i.claude,
            "codex" => i.codex = !i.codex,
            "opencode" => i.opencode = !i.opencode,
            _ => return,
        }
        let body = serde_json::to_value(self.settings.idle_compaction).ok();
        self.settings_send(NetCommand::HttpPut {
            id: "settings:idle_compaction_save".into(),
            path: "/api/settings/idle-compaction".into(),
            body,
        });
    }

    // ── Status labels ──────────────────────────────────────────────────────

    pub fn settings_add_label(&mut self) {
        let used: Vec<StatusLabelColor> = self.settings.labels.iter().map(|l| l.color).collect();
        let color = StatusLabelColor::ALL
            .into_iter()
            .find(|c| !used.contains(c))
            .unwrap_or(StatusLabelColor::Blue);
        self.settings.label_editor = Some(LabelEditor {
            id: None,
            name: TextEdit::new(""),
            color,
            description: TextEdit::new(""),
            error: None,
        });
    }

    pub fn settings_edit_label(&mut self, id: &str) {
        let Some(label) = self.settings.labels.iter().find(|l| l.id == id) else {
            return;
        };
        self.settings.label_editor = Some(LabelEditor {
            id: Some(label.id.clone()),
            name: TextEdit::new(label.name.as_str()),
            color: label.color,
            description: TextEdit::new(label.description.as_str()),
            error: None,
        });
    }

    pub fn settings_close_label_editor(&mut self) {
        self.settings.label_editor = None;
    }

    pub fn settings_pick_label_color(&mut self, color: StatusLabelColor) {
        if let Some(ed) = self.settings.label_editor.as_mut() {
            ed.color = color;
        }
    }

    pub fn settings_apply_label_editor(&mut self) {
        let Some(ed) = self.settings.label_editor.as_mut() else {
            return;
        };
        let name = ed.name.text.trim().to_owned();
        if name.is_empty() {
            ed.error = Some("Give the label a name.".into());
            return;
        }
        if name.chars().count() > 40 {
            ed.error = Some("A label name has at most 40 characters.".into());
            return;
        }
        let id = ed.id.clone();
        if self
            .settings
            .labels
            .iter()
            .any(|l| Some(&l.id) != id.as_ref() && l.name.to_lowercase() == name.to_lowercase())
        {
            ed.error = Some(format!("There is already a label called {name}."));
            return;
        }
        let color = ed.color;
        let description = ed.description.text.trim().to_owned();
        self.settings.label_editor = None;

        let live = self.settings_live();
        match &id {
            Some(id) => {
                if let Some(label) = self.settings.labels.iter_mut().find(|l| &l.id == id) {
                    label.name = name.clone();
                    label.color = color;
                    label.description = description.clone();
                }
            }
            // Live, a new label appears once the server gives it an ID.
            None if !live => self.settings.labels.push(StatusLabel {
                id: format!("label_{}", uuid::new_v4()),
                name: name.clone(),
                color,
                description: description.clone(),
                created_by: StatusLabelCreator::User,
            }),
            None => {}
        }
        self.settings_send(NetCommand::HttpPost {
            id: "settings:label_save".into(),
            path: "/api/settings/status-labels".into(),
            body: Some(json!({
                "id": id,
                "name": name,
                "color": color.as_str(),
                "description": description,
            })),
        });
    }

    pub fn settings_delete_label(&mut self, id: &str) {
        self.settings.labels.retain(|l| l.id != id);
        self.settings_send(NetCommand::HttpDelete {
            id: "settings:label_delete".into(),
            path: format!("/api/settings/status-labels/{}", url_encode_component(id)),
        });
    }


    /// The presets the launch menu offers for one harness on the active project's host,
    /// default first. A paired host never borrows this host's presets.
    pub fn launch_profiles(&self, harness: HarnessId) -> Vec<LaunchProfile> {
        let host = self.launch_target_host();
        let presets = self.launch_host_presets(host.as_deref());
        launch_profiles_from(presets, harness, host.as_deref())
    }

    /// The preset or model the launch would use, by its index in `launch_profiles`.
    pub fn selected_launch_profile(&self, harness: HarnessId, index: usize) -> LaunchProfile {
        let profiles = self.launch_profiles(harness);
        let index = index.min(profiles.len().saturating_sub(1));
        profiles[index].clone()
    }

    fn launch_host_preset_is_real(&self, harness: HarnessId, id: &str) -> bool {
        let host = self.launch_target_host();
        self.launch_host_presets(host.as_deref())
            .is_some_and(|presets| {
                presets
                    .presets
                    .iter()
                    .any(|preset| preset.harness == harness && preset.id == id)
            })
    }

    /// The target host's model catalogue; empty until a paired host's read lands.
    pub fn launch_models_for(&self, harness: HarnessId) -> &[HarnessModel] {
        match self.launch_target_host() {
            None => self.settings.models_for(harness),
            Some(host) => self
                .launch_host_catalog(Some(&host))
                .and_then(|catalog| catalog.providers.get(harness))
                .map(|provider| provider.models.as_slice())
                .unwrap_or(&[]),
        }
    }

    pub fn launch_model_display(&self, harness: HarnessId, model: Option<&str>) -> String {
        model_display_from(self.launch_models_for(harness), model)
    }

    pub fn launch_reasoning_levels(&self, harness: HarnessId, model: Option<&str>) -> Vec<String> {
        reasoning_levels_from(self.launch_models_for(harness), model)
    }

    /// The same model · reasoning · speed line as a local preset row, from the target host's
    /// catalogue.
    pub fn launch_summary(&self, profile: &LaunchProfile) -> String {
        let models = self.launch_models_for(profile.harness);
        let mut summary = model_display_from(models, profile.model.as_deref());
        if let Some(reasoning) = &profile.reasoning {
            summary.push_str(" · ");
            summary.push_str(reasoning);
        }
        if let Some(tier) = &profile.service_tier {
            summary.push_str(" · ");
            let label = if tier == "default" {
                "Standard".to_owned()
            } else {
                models
                    .iter()
                    .flat_map(|model| model.service_tiers.iter().flatten())
                    .find(|entry| entry.id == *tier)
                    .map(|entry| entry.label.clone())
                    .unwrap_or_else(|| tier.clone())
            };
            summary.push_str(&label);
        }
        summary
    }

    /// The preset and overrides the selected launch index resolves to. Only a preset on the
    /// target host's real list is ever sent; a direct model/reasoning override keeps no
    /// preset unless its real preset carries a service tier (Codex speed).
    pub fn launch_selection(&self) -> LaunchSelection {
        let harness = self.shell.launch_harness;
        let host = self.launch_target_host();
        let mut profile = self.selected_launch_profile(harness, self.shell.launch_preset);
        if self.tab == super::Tab::NewConversation
            && !self.shell.new_agent_open
            && let Some(chosen) = self.nav.launcher.overrides.as_ref()
            && chosen.harness == profile.harness
            && chosen.host.as_deref() == host.as_deref()
        {
            profile.model.clone_from(&chosen.model);
            profile.reasoning.clone_from(&chosen.reasoning);
            profile.service_tier.clone_from(&chosen.service_tier);
            profile.id.clone_from(&chosen.id);
            profile.name.clone_from(&chosen.name);
        }
        let real_preset = profile
            .id
            .as_deref()
            .is_some_and(|id| self.launch_host_preset_is_real(harness, id));
        LaunchSelection {
            preset_id: if real_preset {
                profile.id
            } else {
                None
            },
            model: profile.model,
            reasoning: profile.reasoning,
            service_tier: if real_preset {
                profile.service_tier
            } else {
                None
            },
        }
    }

    /// One conversation only. The saved profile still supplies its identity and speed.
    pub fn choose_launch_model(&mut self, id: &str) {
        let harness = self.shell.launch_harness;
        let base = self.selected_launch_profile(harness, self.shell.launch_preset);
        let mut chosen = base.clone();
        if id.is_empty() || base.model.as_deref() == Some(id) {
            self.nav.launcher.overrides = None;
            return;
        }
        let model = self
            .launch_models_for(harness)
            .iter()
            .find(|model| model.id == id)
            .cloned();
        let Some(model) = model else {
            return;
        };
        chosen.model = Some(model.id.clone());
        chosen.reasoning = self.launch_selection().reasoning;
        if chosen
            .reasoning
            .as_ref()
            .is_some_and(|reasoning| !model.reasoning.contains(reasoning))
        {
            chosen.reasoning.clone_from(&model.default_reasoning);
        }
        let real = chosen
            .id
            .as_deref()
            .is_some_and(|id| self.launch_host_preset_is_real(harness, id));
        if !real || chosen.service_tier.is_none() {
            chosen.id = None;
            chosen.service_tier = None;
        }
        self.nav.launcher.overrides = Some(chosen);
    }

    pub fn choose_launch_reasoning(&mut self, level: &str) {
        let harness = self.shell.launch_harness;
        let base = self.selected_launch_profile(harness, self.shell.launch_preset);
        let mut chosen = base.clone();
        chosen.model = self.launch_selection().model;
        chosen.reasoning = (!level.is_empty()).then(|| level.to_owned());
        if chosen.model == base.model && chosen.reasoning == base.reasoning {
            self.nav.launcher.overrides = None;
            return;
        }
        let real = chosen
            .id
            .as_deref()
            .is_some_and(|id| self.launch_host_preset_is_real(harness, id));
        if !real || chosen.service_tier.is_none() {
            chosen.id = None;
            chosen.service_tier = None;
        }
        self.nav.launcher.overrides = Some(chosen);
    }

    // ── Hosts & confirmations ──────────────────────────────────────────────

    pub fn settings_ask(&mut self, confirm: SettingsConfirm) {
        self.settings.confirm = Some(confirm);
    }

    pub fn settings_cancel_confirm(&mut self) {
        self.settings.confirm = None;
    }

    pub fn settings_run_confirm(&mut self) {
        match self.settings.confirm.take() {
            Some(SettingsConfirm::DeletePreset { id, .. }) => self.settings_delete_preset(&id),
            Some(SettingsConfirm::Unpair { host_id, .. }) => {
                if let Some(h) = self.settings.hosts.as_mut() {
                    h.peers.retain(|p| p.host_id != host_id);
                }
                self.host_edit_forget_peer(&host_id);
                self.settings_send(NetCommand::HttpDelete {
                    id: "settings:unpair".into(),
                    path: format!("/api/hosts/peers/{}", url_encode_component(&host_id)),
                });
            }
            Some(SettingsConfirm::RemoveMcp { id, pin, .. }) => self.mcp_delete(id, pin),
            Some(SettingsConfirm::ResetHistoryImports { pin }) => {
                self.settings_history_reset_imports(&pin)
            }
            Some(SettingsConfirm::RemoveHistoryModel { pin }) => {
                self.settings_history_remove_model(&pin)
            }
            Some(SettingsConfirm::RebuildHistoryIndex { pin }) => {
                self.settings_history_rebuild_index(&pin)
            }
            None => {}
        }
    }

    // ── Notifications ──────────────────────────────────────────────────────

    pub fn settings_set_source(&mut self, key: &str, level: DeliveryLevel) {
        self.settings_notifications_set_source(key, level);
    }

    pub fn settings_set_urgency(&mut self, urgency: NotificationUrgency) {
        self.settings_notifications_set_urgency(urgency);
    }

    pub fn settings_toggle_notification(&mut self, key: &str) {
        self.settings_notifications_toggle(key);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use patterm_protocol::mcp_servers::{
        McpAuth, McpDelivery, McpImportAdded, McpImportResult, McpImportSkipped, McpRedirect,
        McpServerList, McpServerView, McpSignInPending, McpSignInStart, McpSignInState,
        McpSignInVia, McpSignedIn, McpTestResult, McpToolAnnotations, McpToolPermission,
        McpToolPermissions, McpToolPolicy, McpTransport, SaveMcpTransport,
    };
    use super::mcp::{
        McpAction, PendingEdit, ServerActionKind, demo_mcp, editor_payload, is_mcp_callback_paste,
        mcp_callback_paste_command, mcp_list_command, mcp_test_command, mcp_test_path, redact_mcp,
    };
    use super::*;

    #[test]
    fn mcp_test_posts_to_the_server_and_shows_tools_or_the_error() {
        let here = HostScope::default();
        match mcp_test_command(&here, "mcp linear", mcp_test_path("mcp linear")) {
            NetCommand::HttpPost { id, path, body } => {
                assert_eq!(id, "settings:mcp_test:mcp linear#h0");
                assert_eq!(path, "/api/mcp-servers/mcp%20linear/test");
                assert_eq!(body, Some(json!({})));
            }
            other => panic!("expected a POST, got {other:?}"),
        }

        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.settings
            .mcp
            .tests
            .insert("mcp_linear".into(), McpTestState::Running);
        // While running, a second press sends nothing new and keeps the state.
        s.settings_test_mcp("mcp_linear");
        assert_eq!(
            s.settings.mcp.tests.get("mcp_linear"),
            Some(&McpTestState::Running)
        );

        s.settings_on_net_reply(
            "settings:mcp_test:mcp_linear#h0",
            true,
            Some(json!({ "ok": true, "tools": ["list_issues", "get_issue"], "error": null })),
            None,
        );
        let done = s.settings.mcp.tests.get("mcp_linear").unwrap();
        assert_eq!(done.summary(), Some((true, "OK · 2 tools".into())));
        assert_eq!(done.title().as_deref(), Some("list_issues, get_issue"));

        s.settings_on_net_reply(
            "settings:mcp_test:mcp_fs#h0",
            true,
            Some(json!({ "ok": false, "tools": [], "error": "spawn npx ENOENT" })),
            None,
        );
        assert_eq!(
            s.settings.mcp.tests["mcp_fs"].summary(),
            Some((false, "spawn npx ENOENT".into()))
        );

        // A failed request marks only its row, never the page.
        s.settings_on_net_reply(
            "settings:mcp_test:mcp_sentry#h0",
            false,
            None,
            Some("HTTP 502".into()),
        );
        assert_eq!(
            s.settings.mcp.tests["mcp_sentry"].summary(),
            Some((false, "HTTP 502".into()))
        );
        assert!(s.settings.error.is_none());
        assert_eq!(
            McpTestState::Done(McpTestResult {
                ok: true,
                tools: vec!["one".into()],
                error: None
            })
            .summary(),
            Some((true, "OK · 1 tool".into()))
        );
    }

    #[test]
    fn peer_settings_dont_replace_local_launch_data_or_accept_old_replies() {
        let mut s = AppState::demo();
        s.tab = Tab::Settings;
        s.settings.section = SettingsSection::Harnesses;
        let local = s.settings.presets.presets[0].id.clone();
        let data = serde_json::to_value(&s.settings.presets).unwrap();
        s.settings_choose_host(Some("mac-studio".into()));
        assert_eq!(s.settings.section, SettingsSection::Harnesses);
        assert!(s.settings.presets.presets.is_empty());
        assert_eq!(s.launch_host_presets(None).unwrap().presets[0].id, local);
        s.settings_on_net_reply("settings:presets#h0", true, Some(data.clone()), None);
        assert!(s.settings.presets.presets.is_empty());
        let mut save = NetCommand::HttpPut {
            id: "settings:presets_save".into(),
            path: "/api/settings/harness-presets".into(),
            body: Some(data.clone()),
        };
        scope_setting(&mut save, &s.settings.host);
        let NetCommand::HttpPut { id, path, .. } = save else { unreachable!() };
        assert_eq!(path, "/api/settings/harness-presets?host=mac-studio");
        let mut peer = data;
        peer["presets"][0]["id"] = json!("peer");
        s.settings_on_net_reply(&id, true, Some(peer.clone()), None);
        assert_eq!(s.settings.presets.presets[0].id, "peer");
        assert_eq!(s.launch_host_presets(None).unwrap().presets[0].id, local);
        s.settings_choose_host(None);
        s.settings_on_net_reply(&id, true, Some(peer), None);
        assert_eq!(s.settings.presets.presets[0].id, local);
    }

    #[test]
    fn mcp_servers_follow_the_chosen_host_and_drop_stale_replies() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.tab = Tab::Settings;
        let list = test_server_list;

        // This host: no ?host=, and the read is fenced to the first connection epoch.
        match mcp_list_command(&s.settings.host, 1) {
            NetCommand::HttpGet { id, path } => {
                assert_eq!(id, "settings:mcp:list:1#h0");
                assert_eq!(path, "/api/mcp-servers");
            }
            other => panic!("expected a GET, got {other:?}"),
        }
        s.mcp_reload_list();
        assert_eq!(s.settings.mcp.list_seq, 1);
        assert_eq!(s.settings.mcp.list_in_flight, Some(1));
        s.settings_on_net_reply(
            "settings:mcp:list:1#h0",
            true,
            Some(list("local_srv")),
            None,
        );
        assert_eq!(s.settings.mcp.servers.len(), 1);
        assert_eq!(s.settings.mcp.list_in_flight, None);

        // Choosing a paired host drops this host's servers, tests and MCP dialogs, clears the
        // search and leaves a page that doesn't follow the host.
        s.settings
            .mcp
            .tests
            .insert("local_srv".into(), McpTestState::Running);
        s.settings_add_mcp();
        s.settings.section = SettingsSection::LookAndFeel;
        s.settings.search = TextEdit::new("font");
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(s.settings.mcp.servers.is_empty() && s.settings.mcp.tests.is_empty());
        assert!(s.settings.mcp.editor.is_none());
        assert_eq!(s.settings.section, SettingsSection::McpServers);
        assert!(s.settings.search.text.is_empty());
        let seq = s.settings.mcp.list_seq;
        assert!(seq > 1 && s.settings.mcp.list_in_flight == Some(seq));
        match mcp_list_command(&s.settings.host, seq) {
            NetCommand::HttpGet { id, path } => {
                assert_eq!(id, format!("settings:mcp:list:{seq}#h1"));
                assert_eq!(path, "/api/mcp-servers?host=mac-studio");
            }
            other => panic!("expected a GET, got {other:?}"),
        }
        let pages = sections_for_host("", true);
        assert!(pages.contains(&SettingsSection::History));
        assert!(pages.contains(&SettingsSection::Figures));
        assert!(pages.contains(&SettingsSection::McpServers));
        assert!(pages.contains(&SettingsSection::Harnesses));
        assert!(!pages.contains(&SettingsSection::RemoteAccess));
        assert_eq!(sections_for_host("", false), SettingsSection::ALL.to_vec());

        // A late reply for this host, fenced or not, never lands on the paired host's page.
        s.settings_on_net_reply(
            "settings:mcp:list:1#h0",
            true,
            Some(list("local_srv")),
            None,
        );
        s.settings_on_net_reply(
            "settings:mcp",
            true,
            Some(list("local_srv")),
            None,
        );
        s.settings_on_net_reply("settings:mcp_test:local_srv#h0", true, None, None);
        assert!(s.settings.mcp.servers.is_empty() && s.settings.mcp.tests.is_empty());
        s.settings_on_net_reply(
            &format!("settings:mcp:list:{seq}#h1"),
            true,
            Some(list("mac_srv")),
            None,
        );
        assert_eq!(s.settings.mcp.servers[0].id, "mac_srv");

        // Leaving Settings returns it to this host and forgets the paired host's servers.
        s.open_tab(Tab::Conversation);
        assert_eq!(s.settings.host.selected(), None);
        assert!(s.settings.mcp.servers.is_empty() && !s.settings.mcp.loaded);
        assert!(!s.settings.loaded);

        // So does navigation that sets the tab directly, at the next poll; the editor goes too.
        s.tab = Tab::Settings;
        s.settings_choose_host(Some("mac-studio".into()));
        let seq = s.settings.mcp.list_seq;
        let list_id = s.settings.host.fence(&format!("settings:mcp:list:{seq}"));
        s.settings_on_net_reply(&list_id, true, Some(list("mac_srv")), None);
        s.settings_add_mcp();
        assert!(!s.settings.mcp.servers.is_empty());
        assert!(
            !s.settings_left_behind(),
            "nothing to drop while Settings shows"
        );
        s.tab = Tab::Conversation;
        assert!(s.settings_left_behind());
        assert_eq!(s.settings.host.selected(), None);
        assert!(s.settings.mcp.servers.is_empty() && s.settings.mcp.editor.is_none());
        assert!(!s.settings_left_behind());
    }

    #[test]
    fn mcp_writes_go_only_to_the_pinned_connected_host() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        let server = test_server;

        // A dialog pinned before a host change refuses its write; nothing changes locally.
        s.settings.mcp.servers = vec![server("local_srv")];
        s.settings_ask(SettingsConfirm::RemoveMcp {
            id: "local_srv".into(),
            name: "local".into(),
            pin: s.settings.host.pin(),
        });
        let stale = s.settings.confirm.clone();
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(
            s.settings.confirm.is_none(),
            "a host change closes the dialog"
        );
        s.settings.mcp.servers = vec![server("mac_srv")];
        s.settings.confirm = stale;
        s.settings_run_confirm();
        assert_eq!(s.settings.mcp.servers.len(), 1);
        let error = s.settings.error.as_deref().unwrap_or_default();
        assert!(error.contains("another host"), "{error}");

        // An editor opened for mac-studio and saved after the host changed adds nothing.
        s.settings.error = None;
        s.settings_add_mcp();
        let editor = s.settings.mcp.editor.take();
        s.settings_choose_host(None);
        s.settings.mcp.editor = editor;
        if let Some(ed) = s.settings.mcp.editor.as_mut() {
            ed.name = TextEdit::new("late");
            ed.url = TextEdit::new("https://example.invalid/mcp");
        }
        s.settings_apply_mcp_editor();
        assert!(s.settings.mcp.servers.is_empty() && s.settings.mcp.editor.is_none());
        assert!(s.settings.error.is_some());

        // An offline paired host refuses toggle and Test rather than falling back to this host.
        s.settings_choose_host(Some("travel-laptop".into()));
        s.settings.mcp.servers = vec![server("laptop_srv")];
        s.settings_toggle_mcp("laptop_srv");
        assert!(
            s.settings.mcp.servers[0].enabled,
            "the toggle is not applied"
        );
        assert!(s.settings.mcp.busy.is_empty());
        s.settings_test_mcp("laptop_srv");
        assert!(s.settings.mcp.tests.is_empty());
        let error = s.settings.error.as_deref().unwrap_or_default();
        assert!(error.contains("travel-laptop isn't connected"), "{error}");

        // A reconnect keeps the host but voids replies from before it, forgets the host's
        // servers and closes its MCP dialogs.
        let before = s.settings.host.fence("settings:mcp:list:1");
        s.settings_add_mcp();
        s.settings_on_connected();
        assert_eq!(s.settings.host.selected(), Some("travel-laptop"));
        assert!(s.settings.mcp.servers.is_empty() && s.settings.mcp.editor.is_none());
        s.settings.error = None;
        s.settings_on_net_reply(&before, true, Some(test_server_list("old")), None);
        assert!(s.settings.mcp.servers.is_empty());

        // This host still writes as before.
        s.settings_choose_host(None);
        s.settings.mcp.servers = vec![server("local_srv")];
        s.settings_toggle_mcp("local_srv");
        assert!(!s.settings.mcp.servers[0].enabled);
        assert!(s.settings.mcp.busy.contains("local_srv"));
        assert_eq!(s.settings.mcp.pending_toggles.len(), 1);
    }

    #[test]
    fn editing_a_paired_server_keeps_credentials_at_their_original_destination() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.tab = Tab::Settings;
        s.settings_choose_host(Some("mac-studio".into()));
        let server = McpServerView {
            id: "remote".into(),
            name: "remote".into(),
            enabled: false,
            delivery: McpDelivery::Codemode,
            transport: McpTransport::Stdio {
                command: "example".into(),
                args: vec!["two words".into()],
                env: BTreeMap::from([("KEY".into(), "synthetic".into())]),
            },
            override_count: 0,
            created_at: "t0".into(),
            updated_at: "t0".into(),
            sign_in: None,
        };
        s.settings.mcp.servers = vec![redact_mcp(server.clone())];
        s.settings_edit_mcp("remote");
        let token = match &s.settings.mcp.editor.as_ref().unwrap().pending {
            Some(PendingEdit::Loading { token }) => token.clone(),
            _ => panic!("edit opens by loading fresh credentials"),
        };
        let load_id = s
            .settings
            .host
            .fence(&format!("settings:mcp:edit_load:{token}"));
        assert!(load_id.ends_with("#h1"), "oped on the chosen paired host");
        assert!(s.settings.mcp.editor.as_ref().unwrap().loading);
        let list = serde_json::to_value(McpServerList {
            servers: vec![server.clone()],
            patterm_override_count: 0,
            redirect: McpRedirect::Origin,
        })
        .unwrap();
        s.settings_on_net_reply(&load_id, true, Some(list.clone()), None);
        let ed = s.settings.mcp.editor.as_ref().unwrap();
        assert_eq!(ed.pin.host.as_deref(), Some("mac-studio"));
        assert!(ed.loaded && !ed.loading && !ed.busy);
        assert_eq!(ed.args.text, "two words");
        assert_eq!(ed.env.len(), 1);
        assert_eq!(ed.env[0].key.text, "KEY");
        assert_eq!(ed.env[0].value.text, "synthetic");
        let payload = editor_payload(ed);
        assert_eq!(payload.id.as_deref(), Some("remote"));
        assert!(!payload.enabled);
        match &payload.transport {
            SaveMcpTransport::Stdio { command, args, env } => {
                assert_eq!(command, "example");
                assert_eq!(args, &vec!["two words".to_owned()]);
                assert_eq!(env.get("KEY").map(String::as_str), Some("synthetic"));
            }
            other => panic!("expected stdio, got {other:?}"),
        }
        let kept = serde_json::to_string(&s.settings.mcp.servers).unwrap();
        assert!(!kept.contains("synthetic"), "{kept}");

        // Renaming does not change the destination; save verifies fresh, then sends the record.
        {
            let ed = s.settings.mcp.editor.as_mut().unwrap();
            ed.name = TextEdit::new("renamed");
            ed.delivery = McpDelivery::Direct;
        }
        s.settings_apply_mcp_editor();
        let verify_token = match &s.settings.mcp.editor.as_ref().unwrap().pending {
            Some(PendingEdit::VerifySave { token, .. }) => token.clone(),
            _ => panic!("existing edits verify before saving"),
        };
        assert!(s.settings.mcp.editor.as_ref().unwrap().busy);
        assert!(s.settings.mcp.pending_edit_save.is_none());
        let verify_id = s
            .settings
            .host
            .fence(&format!("settings:mcp:edit_verify:{verify_token}"));
        s.settings_on_net_reply(&verify_id, true, Some(list), None);
        let post_token = s
            .settings
            .mcp
            .pending_edit_save
            .as_ref()
            .expect("a verified edit posts")
            .token
            .clone();
        assert!(matches!(
            s.settings.mcp.editor.as_ref().unwrap().pending,
            Some(PendingEdit::Submitting { .. })
        ));
        let mut saved = server;
        saved.name = "renamed".into();
        saved.delivery = McpDelivery::Direct;
        saved.updated_at = "t1".into();
        let save_id = s
            .settings
            .host
            .fence(&format!("settings:mcp:edit_save:{post_token}"));
        s.settings_on_net_reply(&save_id, true, Some(serde_json::to_value(saved).unwrap()), None);
        assert!(s.settings.mcp.editor.is_none());
        assert_eq!(s.settings.mcp.servers[0].name, "renamed");
        assert_eq!(s.settings.mcp.servers[0].delivery, McpDelivery::Direct);
        assert!(!s.settings.mcp.servers[0].enabled);
        let kept = serde_json::to_string(&s.settings.mcp.servers).unwrap();
        assert!(!kept.contains("synthetic"), "{kept}");
    }

    #[test]
    fn mcp_destination_change_review_keeps_or_removes_credentials() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.tab = Tab::Settings;
        let server = McpServerView {
            id: "http_srv".into(),
            name: "http_srv".into(),
            enabled: true,
            delivery: McpDelivery::Codemode,
            transport: McpTransport::Http {
                url: "https://old.example/mcp".into(),
                headers: BTreeMap::from([("Authorization".into(), "Bearer sk-secret".into())]),
                auth: McpAuth::Oauth,
                oauth_client_id: Some("client".into()),
                oauth_client_secret: Some("shh-client-secret".into()),
                oauth_scopes: Some("read write".into()),
            },
            override_count: 0,
            created_at: "t0".into(),
            updated_at: "t0".into(),
            sign_in: Some(McpSignInState {
                signed_in: true,
                expires_at: None,
                pending: None,
            }),
        };
        let list = serde_json::to_value(McpServerList {
            servers: vec![server.clone()],
            patterm_override_count: 0,
            redirect: McpRedirect::Origin,
        })
        .unwrap();

        // Load the HTTP server's credentials into the editor.
        s.settings.mcp.servers = vec![redact_mcp(server.clone())];
        s.settings_edit_mcp("http_srv");
        let token = match &s.settings.mcp.editor.as_ref().unwrap().pending {
            Some(PendingEdit::Loading { token }) => token.clone(),
            _ => panic!("loading"),
        };
        let load_id = s.settings.host.fence(&format!("settings:mcp:edit_load:{token}"));
        s.settings_on_net_reply(&load_id, true, Some(list.clone()), None);
        let ed = s.settings.mcp.editor.as_ref().unwrap();
        assert_eq!(ed.headers[0].value.text, "Bearer sk-secret");
        assert_eq!(ed.oauth_client_secret.text, "shh-client-secret");
        assert_eq!(ed.oauth_scopes.text, "read write");
        let kept = serde_json::to_string(&s.settings.mcp.servers).unwrap();
        assert!(!kept.contains("sk-secret") && !kept.contains("shh-client"), "{kept}");

        // A new URL with saved credentials asks before sending them, and sends nothing yet.
        s.settings.mcp.editor.as_mut().unwrap().url = TextEdit::new("https://new.example/mcp");
        s.settings_apply_mcp_editor();
        let ed = s.settings.mcp.editor.as_ref().unwrap();
        let review = ed.destination_review.as_ref().expect("explicit review");
        assert!(review.old.contains("Authorization"), "{review:?}");
        assert!(review.old.contains("OAuth client ID"), "{review:?}");
        assert!(review.old.contains("saved sign-in"), "{review:?}");
        assert!(review.current.contains("Authorization"), "{review:?}");
        assert!(ed.pending.is_none() && !ed.busy, "no request before the choice");
        s.settings_mcp_editor_cancel_destination_review();
        assert!(s.settings.mcp.editor.as_ref().unwrap().destination_review.is_none());

        // Keeping credentials explicitly confirms the new destination and preserves the values.
        s.settings_apply_mcp_editor();
        assert!(s.settings.mcp.editor.as_ref().unwrap().destination_review.is_some());
        s.settings_mcp_editor_resolve_destination(false);
        let ed = s.settings.mcp.editor.as_ref().unwrap();
        assert!(ed.destination_review.is_none() && ed.busy);
        match editor_payload(ed).transport {
            SaveMcpTransport::Http {
                url,
                headers,
                oauth_client_id,
                oauth_client_secret,
                oauth_scopes,
                ..
            } => {
                assert_eq!(url, "https://new.example/mcp");
                assert_eq!(headers.get("Authorization").map(String::as_str), Some("Bearer sk-secret"));
                assert_eq!(oauth_client_id.as_deref(), Some("client"));
                assert_eq!(oauth_client_secret.as_deref(), Some("shh-client-secret"));
                assert_eq!(oauth_scopes.as_deref(), Some("read write"));
            }
            other => panic!("expected http, got {other:?}"),
        }
        let verify_token = match &ed.pending {
            Some(PendingEdit::VerifySave { token, .. }) => token.clone(),
            _ => panic!("verify pending"),
        };
        let verify_id = s.settings.host.fence(&format!("settings:mcp:edit_verify:{verify_token}"));
        s.settings_on_net_reply(&verify_id, true, Some(list.clone()), None);
        let post_token = s.settings.mcp.pending_edit_save.as_ref().unwrap().token.clone();
        let save_id = s.settings.host.fence(&format!("settings:mcp:edit_save:{post_token}"));
        let mut saved = server.clone();
        saved.transport = McpTransport::Http {
            url: "https://new.example/mcp".into(),
            headers: BTreeMap::from([("Authorization".into(), "Bearer sk-secret".into())]),
            auth: McpAuth::Oauth,
            oauth_client_id: Some("client".into()),
            oauth_client_secret: Some("shh-client-secret".into()),
            oauth_scopes: Some("read write".into()),
        };
        saved.updated_at = "t1".into();
        s.settings_on_net_reply(&save_id, true, Some(serde_json::to_value(saved).unwrap()), None);
        assert!(s.settings.mcp.editor.is_none());

        // Removing credentials clears headers and OAuth settings before the verified save.
        let mut server2 = server;
        server2.updated_at = "t2".into();
        let list2 = serde_json::to_value(McpServerList {
            servers: vec![server2.clone()],
            patterm_override_count: 0,
            redirect: McpRedirect::Origin,
        })
        .unwrap();
        s.settings.mcp.servers = vec![redact_mcp(server2.clone())];
        s.settings_edit_mcp("http_srv");
        let token = match &s.settings.mcp.editor.as_ref().unwrap().pending {
            Some(PendingEdit::Loading { token }) => token.clone(),
            _ => panic!("loading"),
        };
        let load_id = s.settings.host.fence(&format!("settings:mcp:edit_load:{token}"));
        s.settings_on_net_reply(&load_id, true, Some(list2.clone()), None);
        s.settings.mcp.editor.as_mut().unwrap().url = TextEdit::new("https://third.example/mcp");
        s.settings_apply_mcp_editor();
        assert!(s.settings.mcp.editor.as_ref().unwrap().destination_review.is_some());
        s.settings_mcp_editor_resolve_destination(true);
        let ed = s.settings.mcp.editor.as_ref().unwrap();
        assert!(ed.headers.is_empty() && ed.oauth_client_id.text.is_empty());
        assert!(ed.oauth_client_secret.text.is_empty() && ed.oauth_scopes.text.is_empty());
        match editor_payload(ed).transport {
            SaveMcpTransport::Http {
                url,
                headers,
                oauth_client_id,
                oauth_client_secret,
                oauth_scopes,
                ..
            } => {
                assert_eq!(url, "https://third.example/mcp");
                assert!(headers.is_empty());
                assert_eq!(oauth_client_id, None);
                assert_eq!(oauth_client_secret, None);
                assert_eq!(oauth_scopes, None);
            }
            other => panic!("expected http, got {other:?}"),
        }
        let verify_token = match &ed.pending {
            Some(PendingEdit::VerifySave { token, .. }) => token.clone(),
            _ => panic!("verify pending"),
        };
        let verify_id = s.settings.host.fence(&format!("settings:mcp:edit_verify:{verify_token}"));
        s.settings_on_net_reply(&verify_id, true, Some(list2), None);
        assert!(s.settings.mcp.pending_edit_save.is_some());
    }

    #[test]
    fn mcp_stale_edit_and_disconnect_do_not_replay_writes() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.tab = Tab::Settings;
        let server = test_server("local_srv");
        s.settings.mcp.servers = vec![redact_mcp(server.clone())];
        s.settings_edit_mcp("local_srv");
        let token = match &s.settings.mcp.editor.as_ref().unwrap().pending {
            Some(PendingEdit::Loading { token }) => token.clone(),
            _ => panic!("loading"),
        };
        let load_id = s.settings.host.fence(&format!("settings:mcp:edit_load:{token}"));
        let list = serde_json::to_value(McpServerList {
            servers: vec![server.clone()],
            patterm_override_count: 0,
            redirect: McpRedirect::Origin,
        })
        .unwrap();
        s.settings_on_net_reply(&load_id, true, Some(list), None);
        s.settings.mcp.editor.as_mut().unwrap().name = TextEdit::new("renamed");
        s.settings_apply_mcp_editor();
        let verify_token = match &s.settings.mcp.editor.as_ref().unwrap().pending {
            Some(PendingEdit::VerifySave { token, .. }) => token.clone(),
            _ => panic!("verify pending"),
        };
        let old_verify = s.settings.host.fence(&format!("settings:mcp:edit_verify:{verify_token}"));

        // A stale verify read refuses and sends no write.
        let mut changed = server.clone();
        changed.updated_at = "later".into();
        s.settings_on_net_reply(
            &old_verify,
            true,
            Some(serde_json::to_value(McpServerList {
                servers: vec![changed.clone()],
                patterm_override_count: 0,
                redirect: McpRedirect::Origin,
            }).unwrap()),
            None,
        );
        let ed = s.settings.mcp.editor.as_ref().unwrap();
        assert!(!ed.busy && ed.pending.is_none());
        assert!(ed.error.as_deref().unwrap_or_default().contains("changed elsewhere"));
        assert!(s.settings.mcp.pending_edit_save.is_none());

        // A reconnect closes the editor, drops callback codes and permissions, and invalidates
        // replies owed by the old connection. An old verify reply cannot trigger a save.
        s.settings.mcp.pasted.insert("local_srv".into(), TextEdit::new("http://127.0.0.1/cb?code=old"));
        s.settings.mcp.tests.insert("local_srv".into(), McpTestState::Running);
        s.mcp_open_permissions("local_srv", "local");
        let before = s.settings.host.fence(&format!("settings:mcp:edit_verify:{verify_token}"));
        s.settings_on_connected();
        assert!(s.settings.mcp.editor.is_none() && s.settings.mcp.permissions.is_none());
        assert!(s.settings.mcp.pasted.is_empty() && s.settings.mcp.busy.is_empty());
        assert!(s.settings.mcp.pending_edit_save.is_none());
        s.settings_on_net_reply(&before, true, Some(test_server_list("local_srv")), None);
        assert!(s.settings.mcp.pending_edit_save.is_none());
        assert_eq!(s.settings.mcp.servers[0].name, "local_srv");

        // Losing the connection or auth forgets everything held for the host, including
        // secrets, pending tests, callback codes and import state.
        s.settings_add_mcp();
        s.settings.mcp.pasted.insert("local_srv".into(), TextEdit::new("code=secret"));
        s.settings.mcp.import_busy = true;
        s.settings.mcp.import_result = Some(McpImportResult::default());
        s.mcp_open_permissions("local_srv", "local");
        s.settings.mcp.busy.insert("local_srv".into());
        s.mcp_on_disconnect();
        assert!(s.settings.mcp.servers.is_empty() && s.settings.mcp.tests.is_empty());
        assert!(s.settings.mcp.editor.is_none() && s.settings.mcp.permissions.is_none());
        assert!(s.settings.mcp.pasted.is_empty() && s.settings.mcp.import_result.is_none());
        assert!(!s.settings.mcp.import_busy && s.settings.mcp.busy.is_empty());
        assert!(s.settings.mcp.pending_actions.is_empty() && s.settings.mcp.pending_toggles.is_empty());
        assert!(s.settings.mcp.pending_perm_sets.is_empty() && s.settings.mcp.actions.is_empty());
        assert!(!s.settings.loaded);
    }

    #[test]
    fn mcp_secrets_are_not_kept_and_a_toggle_saves_the_fresh_record() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        let secret = |id: &str| {
            demo_mcp(
                id,
                id,
                true,
                McpDelivery::Codemode,
                McpTransport::Http {
                    url: "https://example.invalid/mcp".into(),
                    headers: BTreeMap::from([(
                        "Authorization".into(),
                        "Bearer sk-secret-value".into(),
                    )]),
                    auth: McpAuth::Oauth,
                    oauth_client_id: Some("client".into()),
                    oauth_client_secret: Some("shh-client-secret".into()),
                    oauth_scopes: None,
                },
            )
        };
        let list = serde_json::to_value(McpServerList {
            servers: vec![secret("http_srv"), {
                let mut stdio = test_server("stdio_srv");
                if let McpTransport::Stdio { env, .. } = &mut stdio.transport {
                    env.insert("TOKEN".into(), "sk-secret-value".into());
                }
                stdio
            }],
            patterm_override_count: 0,
            redirect: McpRedirect::Origin,
        })
        .unwrap();
        s.mcp_reload_list();
        let seq = s.settings.mcp.list_seq;
        s.settings_on_net_reply(
            &format!("settings:mcp:list:{seq}#h0"),
            true,
            Some(list.clone()),
            None,
        );
        let kept = serde_json::to_string(&s.settings.mcp.servers).unwrap();
        assert!(
            !kept.contains("sk-secret") && !kept.contains("shh-client"),
            "{kept}"
        );
        assert_eq!(s.settings.mcp.servers.len(), 2);

        // A toggle shows at once; its fresh read carries secrets to the save intact.
        s.settings_toggle_mcp("http_srv");
        assert!(!s.settings.mcp.servers[0].enabled);
        assert!(s.settings.mcp.busy.contains("http_srv"));
        let toggle_token = s.settings.mcp.pending_toggles.keys().next().unwrap().clone();
        assert!(s.settings.mcp.pending_edit_save.is_none());
        let save = AppState::toggled_save(secret("http_srv"), false);
        assert!(!save.enabled && save.id.as_deref() == Some("http_srv"));
        match save.transport {
            SaveMcpTransport::Http {
                headers,
                oauth_client_secret,
                ..
            } => {
                assert_eq!(headers["Authorization"], "Bearer sk-secret-value");
                assert_eq!(oauth_client_secret.as_deref(), Some("shh-client-secret"));
            }
            other => panic!("expected HTTP, got {other:?}"),
        }
        let read_id = format!("settings:mcp:toggle_read:{toggle_token}#h0");
        s.settings_on_net_reply(&read_id, true, Some(list), None);
        assert!(s.settings.mcp.pending_toggles.contains_key(&toggle_token));
        let mut saved = secret("http_srv");
        saved.enabled = false;
        let save_id = format!("settings:mcp:toggle_save:{toggle_token}#h0");
        let mut saved_json = serde_json::to_value(&saved).unwrap();
        saved_json["updated_at"] = json!("t2");
        s.settings_on_net_reply(&save_id, true, Some(saved_json), None);
        assert!(!s.settings.mcp.servers[0].enabled);
        assert!(s.settings.mcp.pending_toggles.is_empty());
        assert!(s.settings.mcp.busy.is_empty());
        let kept = serde_json::to_string(&s.settings.mcp.servers).unwrap();
        assert!(!kept.contains("sk-secret") && !kept.contains("shh-client"), "{kept}");

        // A vanished server in the fresh read saves nothing and restores from the list read.
        s.settings_toggle_mcp("http_srv");
        let token = s.settings.mcp.pending_toggles.keys().next().unwrap().clone();
        let read_id = format!("settings:mcp:toggle_read:{token}#h0");
        let surviving = serde_json::to_value(McpServerList {
            servers: vec![test_server("other")],
            patterm_override_count: 0,
            redirect: McpRedirect::Origin,
        })
        .unwrap();
        s.settings_on_net_reply(&read_id, true, Some(surviving), None);
        let error = s.settings.error.as_deref().unwrap_or_default();
        assert!(error.contains("gone"), "{error}");
        assert!(s.settings.mcp.pending_toggles.is_empty());
        assert!(s.settings.mcp.busy.is_empty());
    }

    #[test]
    fn mcp_oauth_sign_in_lifecycle_opens_and_completes() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.tab = Tab::Settings;
        let mut server = test_server("http_srv");
        server.transport = McpTransport::Http {
            url: "https://example.invalid/mcp".into(),
            headers: BTreeMap::new(),
            auth: McpAuth::Oauth,
            oauth_client_id: None,
            oauth_client_secret: None,
            oauth_scopes: None,
        };
        server.sign_in = Some(McpSignInState {
            signed_in: false,
            expires_at: None,
            pending: None,
        });
        s.settings.mcp.servers = vec![redact_mcp(server.clone())];
        let auth_url = "https://auth.example/authorize?state=synthetic&code_challenge=abc";
        s.mcp_start_sign_in("http_srv", McpSignInVia::Auto);
        assert!(s.settings.mcp.busy.contains("http_srv"));
        let action_token = s.settings.mcp.pending_actions.keys().next().unwrap().clone();
        assert_eq!(s.settings.mcp.pending_actions[&action_token].kind, ServerActionKind::SignIn);
        s.settings.error = None;
        let start = serde_json::to_value(McpSignInStart {
            server_id: "http_srv".into(),
            authorization_url: Some(auth_url.into()),
            redirect_uri: "https://patterm.example/oauth/mcp/callback".into(),
            loopback: false,
            signed_in: false,
        })
        .unwrap();
        let reply_id = format!("settings:mcp:sign_in:{action_token}#h0");
        s.settings_on_net_reply(&reply_id, true, Some(start), None);
        assert!(s.settings.mcp.busy.is_empty());
        assert!(matches!(
            s.settings.mcp.actions.first(),
            Some(McpAction::OpenUrl(url)) if url.as_str() == auth_url
        ));
        let seq = s.settings.mcp.list_seq;
        assert!(s.settings.mcp.list_in_flight == Some(seq));
        let mut rt = rune::Runtime::new(
            s,
            crate::views::view,
            (1280.0, 800.0),
            rune::Env::new(true, 1.0),
        );
        rt.update(|st, tx| st.mcp_flush_actions(tx));
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.take_url_requests(), vec![auth_url.to_owned()]);
        let mut s = rt.state;

        // The pending panel shows the server's sign-in address and a pasted callback completes.
        let mut pending = server.clone();
        pending.sign_in = Some(McpSignInState {
            signed_in: false,
            expires_at: None,
            pending: Some(McpSignInPending {
                authorization_url: auth_url.into(),
                redirect_uri: "https://patterm.example/oauth/mcp/callback".into(),
                loopback: false,
            }),
        });
        let seq = s.settings.mcp.list_seq;
        s.settings_on_net_reply(
            &s.settings.host.fence(&format!("settings:mcp:list:{seq}")),
            true,
            Some(serde_json::to_value(McpServerList {
                servers: vec![pending.clone()],
                patterm_override_count: 0,
                redirect: McpRedirect::Origin,
            }).unwrap()),
            None,
        );
        assert!(s.settings.mcp.servers[0].sign_in.as_ref().unwrap().pending.is_some());
        s.settings.mcp.pasted.insert(
            "http_srv".into(),
            TextEdit::new(" http://127.0.0.1:1234/callback?code=abc&state=xyz "),
        );
        s.mcp_complete_sign_in("http_srv");
        let token = s.settings.mcp.pending_actions.keys().next().unwrap().clone();
        assert_eq!(
            s.settings.mcp.pending_actions[&token].kind,
            ServerActionKind::CompleteSignIn
        );
        let done = serde_json::to_value(McpSignedIn {
            server_id: "http_srv".into(),
            name: "Example".into(),
        })
        .unwrap();
        let reply_id = format!("settings:mcp:complete_sign_in:{token}#h0");
        s.settings_on_net_reply(&reply_id, true, Some(done), None);
        assert!(s.settings.mcp.pasted.is_empty() && s.settings.mcp.busy.is_empty());
        let seq = s.settings.mcp.list_seq;
        let mut signed = server.clone();
        signed.sign_in = Some(McpSignInState {
            signed_in: true,
            expires_at: Some("2027-01-01T00:00:00Z".into()),
            pending: None,
        });
        s.settings_on_net_reply(
            &s.settings.host.fence(&format!("settings:mcp:list:{seq}")),
            true,
            Some(serde_json::to_value(McpServerList {
                servers: vec![signed],
                patterm_override_count: 0,
                redirect: McpRedirect::Origin,
            }).unwrap()),
            None,
        );
        assert!(s.settings.mcp.servers[0].sign_in.as_ref().unwrap().signed_in);

        // Sign out and cancel clear their pending operation through fresh list reads.
        s.mcp_sign_out("http_srv");
        let token = s.settings.mcp.pending_actions.keys().next().unwrap().clone();
        assert_eq!(s.settings.mcp.pending_actions[&token].kind, ServerActionKind::SignOut);
        s.settings_on_net_reply(&format!("settings:mcp:sign_out:{token}#h0"), true, Some(json!({})), None);
        assert!(s.settings.mcp.busy.is_empty());

        s.settings.mcp.pasted.insert("http_srv".into(), TextEdit::new("code=xyz"));
        s.mcp_cancel_sign_in("http_srv");
        let token = s.settings.mcp.pending_actions.keys().next().unwrap().clone();
        assert_eq!(s.settings.mcp.pending_actions[&token].kind, ServerActionKind::CancelSignIn);
        s.settings_on_net_reply(&format!("settings:mcp:cancel_sign_in:{token}#h0"), true, Some(json!({})), None);
        assert!(s.settings.mcp.pasted.is_empty());
        assert!(s.settings.mcp.busy.is_empty());
    }

    #[test]
    fn mcp_import_and_tool_permissions_round_trip() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.tab = Tab::Settings;
        s.mcp_import();
        assert!(s.settings.mcp.import_busy);
        let token = s.settings.mcp.import_token.clone().unwrap();
        let result = McpImportResult {
            added: vec![McpImportAdded {
                name: "linear".into(),
                from: vec!["claude".into(), "codex".into()],
            }],
            skipped: vec![McpImportSkipped {
                harness: Some("codex".into()),
                name: "other".into(),
                reason: "Already in Patterm".into(),
            }],
        };
        let reply_id = format!("settings:mcp:import:{token}#h0");
        s.settings_on_net_reply(&reply_id, true, Some(serde_json::to_value(&result).unwrap()), None);
        assert!(!s.settings.mcp.import_busy);
        let imported = s.settings.mcp.import_result.as_ref().unwrap();
        assert_eq!(imported.added[0].name, "linear");
        assert_eq!(imported.skipped[0].reason, "Already in Patterm");
        assert!(s.settings.mcp.list_in_flight == Some(s.settings.mcp.list_seq));
        s.mcp_dismiss_import_result();
        assert!(s.settings.mcp.import_result.is_none());

        // A failed import reports the error and leaves the button usable again.
        s.mcp_import();
        let token = s.settings.mcp.import_token.clone().unwrap();
        s.settings_on_net_reply(
            &format!("settings:mcp:import:{token}#h0"),
            false,
            None,
            Some("No home directory to import from".into()),
        );
        assert!(!s.settings.mcp.import_busy);
        assert_eq!(
            s.settings.error.as_deref(),
            Some("No home directory to import from")
        );

        // Tool permissions load, refresh, filter client-side, and save one tool policy.
        s.settings.error = None;
        s.mcp_open_permissions("http_srv", "Example");
        let token = s.settings.mcp.permissions.as_ref().unwrap().load_token.clone().unwrap();
        let tools = McpToolPermissions {
            server_key: "http_srv".into(),
            server_name: "Example".into(),
            tools: vec![
                McpToolPermission {
                    name: "search".into(),
                    description: "Read issues".into(),
                    annotations: Some(McpToolAnnotations {
                        read_only_hint: Some(true),
                        destructive_hint: Some(false),
                        idempotent_hint: None,
                        open_world_hint: None,
                    }),
                    default_policy: McpToolPolicy::Allow,
                    override_policy: None,
                    effective_policy: McpToolPolicy::Allow,
                },
                McpToolPermission {
                    name: "write_tool".into(),
                    description: "Change an issue".into(),
                    annotations: None,
                    default_policy: McpToolPolicy::Ask,
                    override_policy: None,
                    effective_policy: McpToolPolicy::Ask,
                },
            ],
            error: Some("Discovery used cached tools".into()),
        };
        let load_id = format!("settings:mcp:perm_load:{token}#h0");
        s.settings_on_net_reply(&load_id, true, Some(serde_json::to_value(&tools).unwrap()), None);
        let perms = s.settings.mcp.permissions.as_ref().unwrap();
        assert!(!perms.loading);
        assert_eq!(perms.tools.len(), 2);
        assert_eq!(perms.error.as_deref(), Some("Discovery used cached tools"));
        assert!(perms.selects.contains_key("search") && perms.selects.contains_key("write_tool"));

        // Refresh sends a new load; an older load reply is ignored.
        let old_token = token;
        s.mcp_refresh_permissions();
        let new_token = s.settings.mcp.permissions.as_ref().unwrap().load_token.clone().unwrap();
        assert_ne!(old_token, new_token);
        let mut refreshed = tools.clone();
        refreshed.tools[0].description = "Refreshed".into();
        refreshed.error = None;
        s.settings_on_net_reply(
            &format!("settings:mcp:perm_load:{old_token}#h0"),
            true,
            Some(serde_json::to_value(&refreshed).unwrap()),
            None,
        );
        assert!(s.settings.mcp.permissions.as_ref().unwrap().loading);
        s.settings_on_net_reply(
            &format!("settings:mcp:perm_load:{new_token}#h0"),
            true,
            Some(serde_json::to_value(&refreshed).unwrap()),
            None,
        );
        assert!(!s.settings.mcp.permissions.as_ref().unwrap().loading);
        assert_eq!(s.settings.mcp.permissions.as_ref().unwrap().tools[0].description, "Refreshed");

        // Same policy sends nothing.
        s.mcp_set_tool_policy("search", "default");
        assert!(s.settings.mcp.pending_perm_sets.is_empty());
        // Saving a policy waits for the PUT and refreshes list counts on success.
        s.mcp_set_tool_policy("write_tool", "deny");
        assert_eq!(s.settings.mcp.permissions.as_ref().unwrap().saving.as_deref(), Some("write_tool"));
        assert_eq!(s.settings.mcp.pending_perm_sets.len(), 1);
        let token = s.settings.mcp.pending_perm_sets[0].token.clone();
        s.settings_on_net_reply(
            &format!("settings:mcp:perm_set:{token}#h0"),
            true,
            Some(json!({})),
            None,
        );
        let perms = s.settings.mcp.permissions.as_ref().unwrap();
        let tool = perms.tools.iter().find(|t| t.name == "write_tool").unwrap();
        assert_eq!(tool.override_policy, Some(McpToolPolicy::Deny));
        assert_eq!(tool.effective_policy, McpToolPolicy::Deny);
        assert!(perms.saving.is_none() && s.settings.mcp.pending_perm_sets.is_empty());
        assert!(s.settings.mcp.list_in_flight == Some(s.settings.mcp.list_seq));

        // A failed policy save shows in the dialog and does not reload the list.
        s.mcp_set_tool_policy("write_tool", "allow");
        let token = s.settings.mcp.pending_perm_sets[0].token.clone();
        s.settings_on_net_reply(
            &format!("settings:mcp:perm_set:{token}#h0"),
            false,
            None,
            Some("Permission store unavailable".into()),
        );
        let perms = s.settings.mcp.permissions.as_ref().unwrap();
        assert_eq!(perms.error.as_deref(), Some("Permission store unavailable"));
        assert!(perms.saving.is_none());
        s.mcp_close_permissions();
        assert!(s.settings.mcp.permissions.is_none());

        // Patterm's own tools load the same way and have no refresh.
        s.mcp_open_permissions("patterm", "Patterm");
        let token = s.settings.mcp.permissions.as_ref().unwrap().load_token.clone().unwrap();
        let patterm = McpToolPermissions {
            server_key: "patterm".into(),
            server_name: "Patterm".into(),
            tools: vec![McpToolPermission {
                name: "todo_list".into(),
                description: "List todos".into(),
                annotations: None,
                default_policy: McpToolPolicy::Allow,
                override_policy: None,
                effective_policy: McpToolPolicy::Allow,
            }],
            error: None,
        };
        s.settings_on_net_reply(
            &format!("settings:mcp:perm_load:{token}#h0"),
            true,
            Some(serde_json::to_value(patterm).unwrap()),
            None,
        );
        assert_eq!(s.settings.mcp.permissions.as_ref().unwrap().tools[0].name, "todo_list");
        let before = s.settings.mcp.permissions.as_ref().unwrap().load_token.clone();
        s.mcp_refresh_permissions();
        assert_eq!(s.settings.mcp.permissions.as_ref().unwrap().load_token, before);
    }

    #[test]
    fn editing_arguments_and_auth_modes_serialises_payload() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.tab = Tab::Settings;
        let mut server = test_server("local_srv");
        server.transport = McpTransport::Stdio {
            command: "npx".into(),
            args: vec!["-y".into(), "@scope/pkg".into()],
            env: BTreeMap::from([("TOKEN".into(), "secret".into())]),
        };
        s.settings.mcp.servers = vec![redact_mcp(server.clone())];
        s.settings_edit_mcp("local_srv");
        let token = match &s.settings.mcp.editor.as_ref().unwrap().pending {
            Some(PendingEdit::Loading { token }) => token.clone(),
            _ => panic!("loading"),
        };
        let load_id = s.settings.host.fence(&format!("settings:mcp:edit_load:{token}"));
        s.settings_on_net_reply(
            &load_id,
            true,
            Some(serde_json::to_value(McpServerList {
                servers: vec![server],
                patterm_override_count: 0,
                redirect: McpRedirect::Origin,
            }).unwrap()),
            None,
        );
        {
            let ed = s.settings.mcp.editor.as_mut().unwrap();
            ed.command = TextEdit::new("  npx  ");
            ed.args = TextEdit::new("--flag\n  two words  \n\n");
        }
        s.settings_mcp_editor_add_env();
        {
            let ed = s.settings.mcp.editor.as_mut().unwrap();
            let row = ed.env.last_mut().unwrap();
            row.key = TextEdit::new(" NEW_KEY ");
            row.value = TextEdit::new(" value with spaces ");
        }
        s.settings_mcp_editor_remove_env(0);
        let payload = editor_payload(s.settings.mcp.editor.as_ref().unwrap());
        match payload.transport {
            SaveMcpTransport::Stdio { command, args, env } => {
                assert_eq!(command, "npx");
                assert_eq!(args, vec!["--flag".to_owned(), "  two words  ".to_owned()]);
                assert_eq!(env.len(), 1);
                assert_eq!(env.get("NEW_KEY").map(String::as_str), Some(" value with spaces "));
            }
            other => panic!("expected stdio, got {other:?}"),
        }

        // HTTP auth mode None omits OAuth fields from the payload without losing the draft.
        s.settings_close_mcp_editor();
        let mut http = McpServerView {
            id: "http_srv".into(),
            name: "http_srv".into(),
            enabled: true,
            delivery: McpDelivery::Codemode,
            transport: McpTransport::Http {
                url: "https://old.example/mcp".into(),
                headers: BTreeMap::from([("Authorization".into(), "Bearer sk-secret".into())]),
                auth: McpAuth::Oauth,
                oauth_client_id: Some("client".into()),
                oauth_client_secret: Some("shh-client-secret".into()),
                oauth_scopes: Some("read write".into()),
            },
            override_count: 0,
            created_at: "t0".into(),
            updated_at: "t3".into(),
            sign_in: Some(McpSignInState {
                signed_in: true,
                expires_at: None,
                pending: None,
            }),
        };
        http.updated_at = "t3".into();
        s.settings.mcp.servers = vec![redact_mcp(http.clone())];
        s.settings_edit_mcp("http_srv");
        let token = match &s.settings.mcp.editor.as_ref().unwrap().pending {
            Some(PendingEdit::Loading { token }) => token.clone(),
            _ => panic!("loading"),
        };
        let load_id = s.settings.host.fence(&format!("settings:mcp:edit_load:{token}"));
        s.settings_on_net_reply(
            &load_id,
            true,
            Some(serde_json::to_value(McpServerList {
                servers: vec![http],
                patterm_override_count: 0,
                redirect: McpRedirect::Origin,
            }).unwrap()),
            None,
        );
        s.settings_mcp_editor_set_auth("none");
        match editor_payload(s.settings.mcp.editor.as_ref().unwrap()).transport {
            SaveMcpTransport::Http {
                headers,
                auth,
                oauth_client_id,
                oauth_client_secret,
                oauth_scopes,
                ..
            } => {
                assert_eq!(auth, McpAuth::None);
                assert_eq!(headers.get("Authorization").map(String::as_str), Some("Bearer sk-secret"));
                assert_eq!(oauth_client_id, None);
                assert_eq!(oauth_client_secret, None);
                assert_eq!(oauth_scopes, None);
            }
            other => panic!("expected http, got {other:?}"),
        }
        s.settings_mcp_editor_set_auth("oauth");
        match editor_payload(s.settings.mcp.editor.as_ref().unwrap()).transport {
            SaveMcpTransport::Http { oauth_client_secret, .. } => {
                assert_eq!(oauth_client_secret.as_deref(), Some("shh-client-secret"));
            }
            other => panic!("expected http, got {other:?}"),
        }
    }

    #[test]
    fn mcp_callback_paste_uses_the_local_route_and_never_falls_back() {
        let callback = "http://127.0.0.1:51234/callback?code=secret-code&state=state-1";
        for valid in [
            callback,
            "http://localhost:80/?error=denied&state=x",
            "  http://[::1]:9999/cb?state=x&code=y  ",
        ] {
            assert!(is_mcp_callback_paste(valid), "{valid}");
        }
        let too_long = format!(
            "http://127.0.0.1:80/cb?code=a&state={}",
            "x".repeat(8200)
        );
        for invalid in [
            "ordinary pasted text",
            "https://127.0.0.1:1234/cb?code=a&state=b",
            "http://127.0.0.2:1234/cb?code=a&state=b",
            "http://127.0.0.1/cb?code=a&state=b",
            "http://127.0.0.1:12a/cb?code=a&state=b",
            "http://127.0.0.1:1234?code=a&state=b",
            "http://127.0.0.1:1234/cb?code=a",
            "http://127.0.0.1:1234/cb?state=a",
            "http://127.0.0.1:1234/cb?code=a&state=b with space",
            "HTTP://127.0.0.1:1234/cb?code=a&state=b",
            too_long.as_str(),
        ] {
            assert!(!is_mcp_callback_paste(invalid), "accepted {invalid:?}");
        }

        // Even with a paired host chosen, the callback is offered only to this host's route.
        let mut scope = HostScope::default();
        assert!(scope.select(Some("mac-studio".into())));
        match mcp_callback_paste_command(&scope, "tok", callback) {
            NetCommand::HttpPost { id, path, body } => {
                assert_eq!(id, "settings:mcp:callback_paste:tok#h1");
                assert_eq!(path, "/api/mcp-sign-in/paste");
                assert_eq!(body, Some(json!({ "url": callback })));
                assert!(!path.contains("host="));
            }
            other => panic!("expected local POST, got {other:?}"),
        }

        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.tab = Tab::Conversation;
        assert!(s.settings.host.select(Some("mac-studio".into())));
        s.composer = TextEdit::new("draft");
        assert!(s.mcp_intercept_callback_paste(callback));
        assert_eq!(s.composer.text, "draft", "a callback never enters the composer");
        assert_eq!(s.settings.mcp.pending_callback_pastes.len(), 1);
        let token = s
            .settings
            .mcp
            .pending_callback_pastes
            .iter()
            .next()
            .unwrap()
            .clone();
        let reply = s
            .settings
            .host
            .fence(&format!("settings:mcp:callback_paste:{token}"));
        s.composer = TextEdit::new("other thread draft");
        s.settings_on_net_reply(
            &reply,
            true,
            Some(json!({ "handled": false, "name": null })),
            None,
        );
        assert!(s.settings.mcp.pending_callback_pastes.is_empty());
        assert_eq!(s.composer.text, "other thread draft", "no fallback insert");
        match &s.shell.feedback {
            Some((crate::state::shell::Feedback::ActionFailed(message), _)) => {
                assert!(message.contains("Settings → MCP servers"), "{message}");
                assert!(message.contains("sign-in field"), "{message}");
            }
            other => panic!("expected explanation, got {other:?}"),
        }

        // Ambiguous failure is consumed and explained, never replayed into a draft or shell.
        s.shell.feedback = None;
        assert!(s.mcp_intercept_callback_paste(callback));
        let token = s
            .settings
            .mcp
            .pending_callback_pastes
            .iter()
            .next()
            .unwrap()
            .clone();
        let reply = s
            .settings
            .host
            .fence(&format!("settings:mcp:callback_paste:{token}"));
        s.settings_on_net_reply(&reply, false, None, Some("HTTP 502".into()));
        assert!(s.settings.mcp.pending_callback_pastes.is_empty());
        assert_eq!(s.composer.text, "other thread draft");
        match &s.shell.feedback {
            Some((crate::state::shell::Feedback::ActionFailed(message), _)) => {
                assert!(message.contains("Couldn't confirm"), "{message}");
                assert!(message.contains("sign-in field"), "{message}");
            }
            other => panic!("expected ambiguous failure explanation, got {other:?}"),
        }

        // A handled success confirms once and reloads this host's list.
        s.shell.feedback = None;
        s.settings.host.select(None);
        assert!(s.mcp_intercept_callback_paste(callback));
        let token = s
            .settings
            .mcp
            .pending_callback_pastes
            .iter()
            .next()
            .unwrap()
            .clone();
        let reply = s
            .settings
            .host
            .fence(&format!("settings:mcp:callback_paste:{token}"));
        s.settings_on_net_reply(
            &reply,
            true,
            Some(json!({ "handled": true, "name": "linear" })),
            None,
        );
        assert!(s.settings.mcp.pending_callback_pastes.is_empty());
        assert_eq!(s.composer.text, "other thread draft");
        match &s.shell.feedback {
            Some((crate::state::shell::Feedback::Notice(message), _)) => {
                assert_eq!(message, "Signed in to linear");
            }
            other => panic!("expected success notice, got {other:?}"),
        }
        assert_eq!(s.settings.mcp.list_in_flight, Some(s.settings.mcp.list_seq));

        // A reconnect invalidates an in-flight callback and explains the ambiguity; a late
        // success from the old connection cannot land or insert text.
        s.shell.feedback = None;
        assert!(s.mcp_intercept_callback_paste(callback));
        let token = s
            .settings
            .mcp
            .pending_callback_pastes
            .iter()
            .next()
            .unwrap()
            .clone();
        let old_reply = s
            .settings
            .host
            .fence(&format!("settings:mcp:callback_paste:{token}"));
        s.settings_on_connected();
        assert!(s.settings.mcp.pending_callback_pastes.is_empty());
        match &s.shell.feedback {
            Some((crate::state::shell::Feedback::ActionFailed(message), _)) => {
                assert!(message.contains("Couldn't confirm"), "{message}");
            }
            other => panic!("expected reconnect explanation, got {other:?}"),
        }
        s.shell.feedback = None;
        s.settings_on_net_reply(
            &old_reply,
            true,
            Some(json!({ "handled": true, "name": "late" })),
            None,
        );
        assert!(s.shell.feedback.is_none());
        assert_eq!(s.composer.text, "other thread draft");

        // Switching the Settings host while a callback is in flight also explains it.
        assert!(s.mcp_intercept_callback_paste(callback));
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(s.settings.mcp.pending_callback_pastes.is_empty());
        assert!(matches!(
            &s.shell.feedback,
            Some((crate::state::shell::Feedback::ActionFailed(message), _))
                if message.contains("sign-in field")
        ));

        // Offline demo consumes the callback too instead of pasting the code.
        let mut offline = AppState::demo();
        offline.composer = TextEdit::new("keep");
        assert!(offline.mcp_intercept_callback_paste(callback));
        assert_eq!(offline.composer.text, "keep");
        assert!(offline.settings.mcp.pending_callback_pastes.is_empty());
        assert!(matches!(
            &offline.shell.feedback,
            Some((crate::state::shell::Feedback::ActionFailed(message), _))
                if message.contains("live connection") && message.contains("sign-in field")
        ));
        assert!(!offline.mcp_intercept_callback_paste("ordinary text"));
    }

    #[test]
    fn paired_pending_sign_in_polls_its_host_list() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.tab = Tab::Settings;
        s.settings_choose_host(Some("mac-studio".into()));
        let mut server = test_server("http_srv");
        server.transport = McpTransport::Http {
            url: "https://example.invalid/mcp".into(),
            headers: BTreeMap::new(),
            auth: McpAuth::Oauth,
            oauth_client_id: None,
            oauth_client_secret: None,
            oauth_scopes: None,
        };
        server.sign_in = Some(McpSignInState {
            signed_in: false,
            expires_at: None,
            pending: Some(McpSignInPending {
                authorization_url: "https://auth.example/authorize?state=poll".into(),
                redirect_uri: "https://patterm.example/oauth/mcp/callback".into(),
                loopback: false,
            }),
        });
        s.settings.mcp.servers = vec![redact_mcp(server.clone())];
        let mut rt = rune::Runtime::new(
            s,
            crate::views::view,
            (1280.0, 800.0),
            rune::Env::new(true, 1.0),
        );
        rt.update(|st, tx| {
            st.settings.mcp.list_in_flight = None;
            let seq = st.settings.mcp.list_seq;
            assert!(!st.mcp_poll(0.0, tx));
            assert_eq!(st.settings.mcp.poll_at, Some(2.0));
            assert_eq!(st.settings.mcp.list_seq, seq);
            assert!(!st.mcp_poll(1.9, tx));
            assert_eq!(st.settings.mcp.list_seq, seq);
            assert!(!st.mcp_poll(2.0, tx));
            assert_eq!(st.settings.mcp.list_seq, seq + 1);
            assert_eq!(st.settings.mcp.list_in_flight, Some(seq + 1));
            assert_eq!(st.settings.mcp.poll_at, Some(4.0));
            // Without a pending sign-in there is nothing to poll.
            st.settings.mcp.servers.clear();
            assert!(!st.mcp_poll(4.0, tx));
            assert_eq!(st.settings.mcp.poll_at, None);
        });
    }

    fn test_server(id: &str) -> McpServerView {
        demo_mcp(
            id,
            id,
            true,
            McpDelivery::Codemode,
            McpTransport::Stdio {
                command: "true".into(),
                args: Vec::new(),
                env: BTreeMap::new(),
            },
        )
    }

    fn test_server_list(id: &str) -> Value {
        use patterm_protocol::mcp_servers::McpRedirect;
        serde_json::to_value(McpServerList {
            servers: vec![test_server(id)],
            patterm_override_count: 0,
            redirect: McpRedirect::Origin,
        })
        .unwrap()
    }

    #[test]
    fn live_settings_start_empty_and_demo_fills_every_page() {
        let live = SettingsUiState::live();
        assert!(live.labels.is_empty());
        assert!(live.bots.is_empty());
        assert!(live.harnesses.is_empty());
        assert!(live.presets.presets.is_empty());
        assert!(live.mcp.servers.is_empty());
        assert!(live.hosts.is_none());
        assert!(live.label_editor.is_none());
        assert!(live.ui_font_custom.text.is_empty());
        assert!(live.remote.is_none() && live.idle_minutes.is_none());
        assert!(live.summary_providers.is_empty() && live.search.text.is_empty());
        assert!(live.updates.state.is_none() && !live.updates.loaded);
        assert!(!live.telemetry.loaded && live.telemetry.api_key.text.is_empty());
        assert!(!live.usage.loaded && live.usage.currency.text.is_empty());

        let demo = SettingsUiState::demo();
        assert_eq!(demo.labels.len(), 3);
        assert!(
            demo.labels
                .iter()
                .any(|l| l.created_by == StatusLabelCreator::Agent)
        );
        assert!(!demo.bots.is_empty() && !demo.mcp.servers.is_empty());
        assert!(demo.hosts.as_ref().is_some_and(|h| !h.peers.is_empty()));
        assert!(
            demo.updates
                .state
                .as_ref()
                .is_some_and(|state| state.status == patterm_protocol::updates::UpdateStatus::Available)
        );
        assert!(demo.telemetry.loaded && demo.telemetry.saved.enabled);
        assert!(demo.usage.loaded && demo.usage.currency.text == "GBP");

        let mut reset = SettingsUiState::demo();
        reset.section = SettingsSection::Bots;
        reset.reset_for_live();
        assert!(reset.labels.is_empty() && reset.bots.is_empty() && reset.hosts.is_none());
        assert!(reset.remote.is_none() && reset.summary_providers.is_empty());
        assert!(reset.updates.state.is_none() && !reset.telemetry.loaded);
        assert!(!reset.usage.loaded && reset.usage.currency.text.is_empty());
        assert_eq!(reset.section, SettingsSection::Bots);
    }

    #[test]
    fn demo_label_editor_validates_and_saves_locally() {
        let mut s = AppState::demo();
        s.settings_add_label();
        // The new label takes a colour no label uses yet.
        let color = s.settings.label_editor.as_ref().unwrap().color;
        assert!(!s.settings.labels.iter().any(|l| l.color == color));
        s.settings_apply_label_editor();
        assert!(
            s.settings.label_editor.as_ref().unwrap().error.is_some(),
            "empty name refused"
        );
        s.settings.label_editor.as_mut().unwrap().name = TextEdit::new("waiting for CI");
        s.settings_apply_label_editor();
        assert!(
            s.settings.label_editor.as_ref().unwrap().error.is_some(),
            "duplicate name refused ignoring case"
        );
        s.settings.label_editor.as_mut().unwrap().name = TextEdit::new("Blocked on deploy");
        s.settings_pick_label_color(StatusLabelColor::Graphite);
        s.settings_apply_label_editor();
        assert!(s.settings.label_editor.is_none());
        let added = s.settings.labels.last().unwrap();
        assert_eq!(added.name, "Blocked on deploy");
        assert_eq!(added.color, StatusLabelColor::Graphite);

        let id = added.id.clone();
        s.settings_delete_label(&id);
        assert!(!s.settings.labels.iter().any(|l| l.id == id));
    }

    #[test]
    fn live_replies_hydrate_each_page() {
        let mut s = AppState::live();
        s.settings_on_net_reply(
            "settings:labels",
            true,
            Some(json!({ "labels": [{ "id": "l1", "name": "Review", "color": "violet", "description": "", "createdBy": "agent" }] })),
            None,
        );
        assert_eq!(s.settings.labels.len(), 1);
        assert_eq!(s.settings.labels[0].created_by, StatusLabelCreator::Agent);

        s.settings_on_net_reply(
            "settings:hosts",
            true,
            Some(json!({
                "self": { "host_id": "h", "name": "box" },
                "accepts_pairing": true,
                "pairing_blocked": null,
                "password_set": false,
                "peers": []
            })),
            None,
        );
        assert_eq!(s.settings.hosts.as_ref().unwrap().identity.name, "box");

        s.settings_on_net_reply(
            "settings:bots_save",
            false,
            None,
            Some("Revision conflict".into()),
        );
        assert_eq!(s.settings.error.as_deref(), Some("Revision conflict"));
    }

    #[test]
    fn search_filters_sections_by_title_group_and_keyword() {
        let shown = |q: &str| visible_sections(q);
        assert_eq!(
            shown(""),
            SettingsSection::ALL.to_vec(),
            "empty search shows all"
        );
        assert_eq!(shown("   "), SettingsSection::ALL.to_vec());

        let font = shown("font");
        assert!(font.contains(&SettingsSection::LookAndFeel));
        assert!(font.contains(&SettingsSection::Terminal));
        assert!(!font.contains(&SettingsSection::IdleCompaction));
        assert!(!font.contains(&SettingsSection::Hosts));

        assert_eq!(shown("compaction"), vec![SettingsSection::IdleCompaction]);
        assert_eq!(shown("Remote"), vec![SettingsSection::RemoteAccess]);
        assert_eq!(shown("pricing"), vec![SettingsSection::Usage]);
        assert_eq!(shown("exchange rate"), vec![SettingsSection::Usage]);
        // Group names match, and every word must.
        assert!(shown("connections").contains(&SettingsSection::McpServers));
        assert!(shown("system").contains(&SettingsSection::Telemetry));
        assert_eq!(shown("posthog analytics"), vec![SettingsSection::Telemetry]);
        assert_eq!(shown("pre-release restart"), vec![SettingsSection::About]);
        assert_eq!(shown("terminal frame"), vec![SettingsSection::Terminal]);
        assert!(shown("zzz-nothing").is_empty());
    }

    #[test]
    fn selecting_a_page_clears_the_search() {
        let mut s = AppState::demo();
        s.settings.search = TextEdit::new("font");
        assert!(s.settings.searching());
        s.settings_select(SettingsSection::Terminal);
        assert!(!s.settings.searching());
        assert_eq!(s.settings.section, SettingsSection::Terminal);
    }

    #[test]
    fn sections_sit_in_vue_groups() {
        use SettingsSection as S;
        let group = |g: &str| -> Vec<S> { S::ALL.into_iter().filter(|s| s.group() == g).collect() };
        assert_eq!(
            group("Workspace"),
            vec![S::LookAndFeel, S::Conversations, S::Terminal]
        );
        assert_eq!(
            group("Agents"),
            vec![
                S::Harnesses,
                S::Bots,
                S::AutoSummaries,
                S::IdleCompaction,
                S::StatusLabels,
                S::Figures
            ]
        );
        assert_eq!(group("Activity"), vec![S::Notifications, S::History, S::Usage]);
        assert_eq!(
            group("Connections"),
            vec![S::McpServers, S::Hosts, S::RemoteAccess]
        );
        assert_eq!(group("System"), vec![S::About, S::Telemetry]);
        assert_eq!(S::Telemetry.label(), "Usage telemetry");
        assert_eq!(S::Telemetry.slug(), "telemetry");
        assert_eq!(S::Hosts.label(), "Hosts");
        assert_eq!(S::Usage.label(), "Usage");
        assert_eq!(S::Usage.slug(), "usage");
        assert!(S::Usage.follows_host());
    }

    /// A live, connected state whose client points at a closed loopback port, so writes
    /// take their live path without reaching a server.
    fn live_connected() -> AppState {
        let mut s = AppState::live();
        s.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        s.conn = ConnState::Live;
        s
    }

    #[test]
    fn adversarial_old_appearance_replies_cannot_undo_the_latest_choice() {
        let mut s = live_connected();
        s.settings.appearance_loaded = true;
        s.settings_set_conversation_width(ConversationWidth::Narrow);
        let first = serde_json::to_value(&s.settings.appearance).unwrap();
        s.settings_set_conversation_width(ConversationWidth::Wide);
        assert!(s.settings.appearance_dirty);
        s.settings_on_net_reply(
            "settings:appearance_save:1",
            true,
            Some(first.clone()),
            None,
        );
        assert!(s.settings.appearance_saving);
        assert_eq!(s.settings.appearance_generation, 2);
        assert_eq!(
            s.settings.appearance.conversation_width,
            ConversationWidth::Wide
        );
        let second = serde_json::to_value(&s.settings.appearance).unwrap();
        s.settings_on_net_reply("settings:appearance_save:2", true, Some(second), None);
        assert!(!s.settings.appearance_saving);
        s.settings_on_net_reply("settings:appearance:0", true, Some(first), None);
        assert_eq!(
            s.settings.appearance.conversation_width,
            ConversationWidth::Wide
        );
    }

    #[test]
    fn adversarial_terminal_resize_sequences_increase_across_subscriptions() {
        let mut s = live_connected();
        s.select_pty("pty_a");
        s.select_pty("pty_b");
        let subscribed = s.terminal_subscribe_seq;
        s.terminal_controlling = true;
        s.update_terminal_layout(135, 49);
        assert!(s.terminal_resize_seq > subscribed);
        let resized = s.terminal_resize_seq;
        s.select_pty("pty_a");
        assert!(s.terminal_subscribe_seq > resized);
    }

    #[test]
    fn live_writes_wait_for_their_reads() {
        let mut s = live_connected();
        s.settings_toggle_idle_compaction("claude");
        assert!(
            s.settings.idle_compaction.claude,
            "idle compaction unchanged before its GET"
        );
        assert!(
            s.settings
                .error
                .as_deref()
                .unwrap()
                .contains("idle compaction")
        );
        s.settings.error = None;
        s.settings_toggle_auto_summaries();
        assert!(
            s.settings
                .error
                .as_deref()
                .unwrap()
                .contains("auto-summary")
        );
        s.settings.error = None;
        s.settings_set_conversation_width(ConversationWidth::Wide);
        assert!(s.settings.error.as_deref().unwrap().contains("appearance"));

        s.settings.error = None;
        s.settings_on_net_reply(
            "settings:idle_compaction",
            true,
            Some(json!({
                "settings": { "claude": true, "codex": false, "opencode": true },
                "afterMinutes": { "claude": 55, "codex": 25, "opencode": 25 }
            })),
            None,
        );
        assert_eq!(s.settings.idle_minutes.unwrap().claude, 55);
        s.settings_toggle_idle_compaction("codex");
        assert!(s.settings.idle_compaction.codex && s.settings.error.is_none());

        s.settings_on_net_reply(
            "settings:auto_summaries",
            true,
            Some(json!({
                "settings": { "enabled": false, "provider": "codex" },
                "providers": [{ "provider": "codex", "available": true, "reason": null }],
                "inFlight": 0,
                "lastError": null,
                "lastErrorAt": null
            })),
            None,
        );
        assert_eq!(s.settings.auto_summaries.provider, SummaryProvider::Codex);
        assert_eq!(s.settings.summary_model.text, "gpt-5.6-luna");
        s.settings_toggle_auto_summaries();
        assert!(s.settings.auto_summaries.enabled && s.settings.error.is_none());

        s.settings_on_net_reply(
            "settings:remote",
            true,
            Some(json!({
                "saved": null,
                "running": { "mode": "tailscale", "origin": "https://box.ts.net", "warnings": [] },
                "password_set": false,
                "addresses": [],
                "tailscale": { "hostname": "box.ts.net", "owner_login": null },
                "can_restart": false
            })),
            None,
        );
        let remote = s.settings.remote.as_ref().unwrap();
        assert_eq!(tailscale_url(remote).as_deref(), Some("https://box.ts.net"));
        assert!(!remote.password_set);

        // A failed save re-reads; a failed first read lets Settings retry.
        s.settings.loaded = true;
        s.settings_on_net_reply("settings:remote", false, None, Some("boom".into()));
        assert!(!s.settings.loaded);
    }

    #[test]
    fn notification_settings_follow_host_and_fence_replies() {
        let mut s = live_connected();
        s.settings.hosts = AppState::demo().settings.hosts;
        s.tab = Tab::Settings;
        s.settings.section = SettingsSection::Notifications;
        s.settings.notifications_loaded = true;
        s.settings_choose_host(Some("mac-studio".into()));
        assert_eq!(s.settings.host.selected(), Some("mac-studio"));
        assert!(!s.settings.notifications_loaded);
        assert_eq!(s.settings.notifications, NotificationSettings::default());

        let mut remote = NotificationSettings::default();
        remote.sources.agent_requests = DeliveryLevel::Off;
        remote.workday_start = "17:30".into();
        let body = serde_json::to_value(&remote).unwrap();
        let seq = s.settings.notifications_ui.load_seq;
        let current = s
            .settings
            .host
            .fence(&format!("settings:notifications_load:{seq}"));

        // An old host's reply, a stale sequence, and an unfenced reply are all dropped.
        s.settings_on_net_reply(
            &format!("settings:notifications_load:{seq}#h0"),
            true,
            Some(body.clone()),
            None,
        );
        s.settings_on_net_reply(
            &s.settings
                .host
                .fence(&format!("settings:notifications_load:{}", seq.wrapping_sub(1))),
            true,
            Some(body.clone()),
            None,
        );
        s.settings_on_net_reply(
            &format!("settings:notifications_load:{seq}"),
            true,
            Some(body.clone()),
            None,
        );
        assert!(!s.settings.notifications_loaded);

        s.settings_on_net_reply(&current, true, Some(body), None);
        assert!(s.settings.notifications_loaded);
        assert!(!s.settings.notifications_ui.load_pending);
        assert_eq!(
            s.settings.notifications.sources.agent_requests,
            DeliveryLevel::Off
        );
        let time = s.settings.notifications_ui.workday.value().unwrap();
        assert_eq!((time.hour(), time.minute()), (17, 30));

        // A failed load keeps the generic retry message and can be read again.
        s.settings.notifications_loaded = false;
        s.settings_read_notifications();
        let seq = s.settings.notifications_ui.load_seq;
        let id = s
            .settings
            .host
            .fence(&format!("settings:notifications_load:{seq}"));
        s.settings_on_net_reply(&id, false, None, Some("boom".into()));
        assert!(!s.settings.notifications_loaded);
        assert_eq!(
            s.settings.notifications_ui.error.as_deref(),
            Some("Could not load notification settings. Close and reopen Settings to retry.")
        );

        // Sign-out/disconnect resets the draft, workday field and pending work.
        s.settings.notifications_loaded = true;
        s.settings_notifications_workday_changed(Some(rune_kit::TimeValue::hm(18, 0).unwrap()));
        assert_eq!(s.settings.notifications.workday_start, "18:00");
        s.mcp_on_disconnect();
        assert!(!s.settings.notifications_loaded);
        assert_eq!(s.settings.notifications.workday_start, "09:00");
        let time = s.settings.notifications_ui.workday.value().unwrap();
        assert_eq!((time.hour(), time.minute()), (9, 0));
        assert!(s.settings.notifications_ui.error.is_none());
    }

    #[test]
    fn notification_writes_are_pinned_and_old_replies_are_ignored() {
        let local = HostScope::default();
        match notifications::notifications_load_command(&local, 7) {
            NetCommand::HttpGet { id, path } => {
                assert_eq!(id, "settings:notifications_load:7#h0");
                assert_eq!(path, "/api/settings/notifications");
            }
            other => panic!("expected GET, got {other:?}"),
        }
        let mut paired = HostScope::default();
        assert!(paired.select(Some("mac-studio".into())));
        match notifications::notifications_load_command(&paired, 8) {
            NetCommand::HttpGet { id, path } => {
                assert_eq!(id, "settings:notifications_load:8#h1");
                assert_eq!(path, "/api/settings/notifications?host=mac-studio");
            }
            other => panic!("expected GET, got {other:?}"),
        }
        match notifications::notifications_save_command(
            &paired,
            2,
            "/api/settings/notifications?host=mac-studio".into(),
            &NotificationSettings::default(),
        ) {
            NetCommand::HttpPut { id, path, body } => {
                assert_eq!(id, "settings:notifications_save:2#h1");
                assert_eq!(path, "/api/settings/notifications?host=mac-studio");
                assert!(body.is_some());
            }
            other => panic!("expected PUT, got {other:?}"),
        }
        match notifications::notifications_test_command(
            &paired,
            3,
            "/api/notifications/test?host=mac-studio".into(),
        ) {
            NetCommand::HttpPost { id, path, .. } => {
                assert_eq!(id, "settings:notifications_test:3#h1");
                assert_eq!(path, "/api/notifications/test?host=mac-studio");
            }
            other => panic!("expected POST, got {other:?}"),
        }

        let mut s = live_connected();
        s.settings.hosts = AppState::demo().settings.hosts;
        s.tab = Tab::Settings;
        s.settings.section = SettingsSection::Notifications;
        s.settings.notifications_loaded = true;
        s.settings_notifications_set_source("agent_requests", DeliveryLevel::Off);
        let first = s.settings.notifications_ui.save_seq;
        s.settings_notifications_set_urgency(NotificationUrgency::High);
        let second = s.settings.notifications_ui.save_seq;
        assert!(second > first);

        let mut stale = NotificationSettings::default();
        stale.toasts = false;
        let first_id = s
            .settings
            .host
            .fence(&format!("settings:notifications_save:{first}"));
        s.settings_on_net_reply(
            &first_id,
            true,
            Some(serde_json::to_value(&stale).unwrap()),
            None,
        );
        assert_eq!(
            s.settings.notifications.sources.agent_requests,
            DeliveryLevel::Off
        );
        assert_eq!(
            s.settings.notifications.minimum_urgency,
            NotificationUrgency::High
        );
        assert!(s.settings.notifications.toasts, "older save reply ignored");

        let latest = serde_json::to_value(&s.settings.notifications).unwrap();
        let second_id = s
            .settings
            .host
            .fence(&format!("settings:notifications_save:{second}"));
        s.settings_on_net_reply(&second_id, true, Some(latest), None);
        assert_eq!(
            s.settings.notifications.minimum_urgency,
            NotificationUrgency::High
        );

        // Unfenced replies are dropped even with the latest sequence.
        s.settings_notifications_toggle("toasts");
        assert!(!s.settings.notifications.toasts);
        let latest_seq = s.settings.notifications_ui.save_seq;
        let mut spoof = NotificationSettings::default();
        spoof.toasts = true;
        s.settings_on_net_reply(
            &format!("settings:notifications_save:{latest_seq}"),
            true,
            Some(serde_json::to_value(&spoof).unwrap()),
            None,
        );
        assert!(!s.settings.notifications.toasts);

        // An offline paired host refuses before changing the draft or falling back locally.
        s.settings_choose_host(Some("travel-laptop".into()));
        s.settings.notifications_loaded = true;
        s.settings_notifications_toggle("toasts");
        assert!(s.settings.notifications.toasts);
        let error = s.settings.notifications_ui.error.as_deref().unwrap_or_default();
        assert!(error.contains("travel-laptop isn't connected"), "{error}");

        // A write while the first read is still loading is refused and retried.
        s.settings_choose_host(None);
        s.settings.notifications_loaded = false;
        s.settings.notifications_ui.error = None;
        s.settings_notifications_toggle("toasts");
        assert!(!s.settings.notifications.toasts, "preserve local choice while loading");
        let error = s.settings.notifications_ui.error.as_deref().unwrap_or_default();
        assert!(error.contains("Still loading"), "{error}");
        assert!(s.settings.notifications_ui.load_pending);
    }

    #[test]
    fn notification_test_workday_and_push_state() {
        use rune_kit::TimeValue;

        use super::notifications::{DevicePlatform, PushPermission, PushSnapshot};

        let mut s = AppState::demo();
        s.tab = Tab::Settings;
        s.settings.section = SettingsSection::Notifications;
        s.settings_notifications_workday_changed(Some(TimeValue::hm(17, 30).unwrap()));
        assert_eq!(s.settings.notifications.workday_start, "17:30");
        let time = s.settings.notifications_ui.workday.value().unwrap();
        assert_eq!((time.hour(), time.minute()), (17, 30));
        s.settings_notifications_workday_changed(None);
        assert_eq!(s.settings.notifications.workday_start, "17:30");
        s.settings_notifications_test();
        assert!(s.settings.notifications_ui.test_sent);
        assert!(!s.settings.notifications_ui.test_pending);

        let mut s = live_connected();
        s.tab = Tab::Settings;
        s.settings.section = SettingsSection::Notifications;
        s.settings.notifications_loaded = true;
        s.settings_notifications_test();
        assert!(s.settings.notifications_ui.test_pending);
        let first = s.settings.notifications_ui.test_seq;
        let first_id = s
            .settings
            .host
            .fence(&format!("settings:notifications_test:{first}"));
        s.settings_notifications_test();
        assert_eq!(s.settings.notifications_ui.test_seq, first, "a second press is ignored while pending");
        s.settings_on_net_reply(&first_id, true, Some(json!({ "raised": true })), None);
        assert!(s.settings.notifications_ui.test_sent);
        assert!(!s.settings.notifications_ui.test_pending);

        s.settings_notifications_test();
        let latest = s.settings.notifications_ui.test_seq;
        s.settings_on_net_reply(&first_id, false, None, Some("old".into()));
        assert!(s.settings.notifications_ui.test_pending, "stale test reply ignored");
        let latest_id = s
            .settings
            .host
            .fence(&format!("settings:notifications_test:{latest}"));
        s.settings_on_net_reply(&latest_id, false, None, Some("boom".into()));
        assert!(!s.settings.notifications_ui.test_pending);
        assert!(!s.settings.notifications_ui.test_sent);
        assert_eq!(s.settings.notifications_ui.error.as_deref(), Some("boom"));

        let mut s = live_connected();
        s.tab = Tab::Settings;
        s.settings.section = SettingsSection::Notifications;
        s.settings.notifications_loaded = true;
        s.settings.hosts = AppState::demo().settings.hosts;
        {
            let push = &mut s.settings.notifications_ui.push;
            push.platform = DevicePlatform::Browser;
            push.supported = true;
            push.permission = PushPermission::Default;
            push.standalone = false;
            push.apple_mobile = false;
        }
        assert!(s.settings.notifications_ui.push.hint().starts_with("Get notifications"));
        s.settings_notifications_enable_push();
        assert!(s.settings.notifications_ui.push.busy);
        let seq = s.settings.notifications_ui.push_seq;
        let snapshot = PushSnapshot {
            devices: vec![patterm_protocol::push::PushSubscriptionSummary {
                id: "push_current".into(),
                endpoint: "https://push.example/current".into(),
                label: "Linux · Chrome".into(),
                created_at: "2026-12-16T10:00:00Z".into(),
                last_success_at: None,
                failure_count: 0,
            }],
            current_endpoint: Some("https://push.example/current".into()),
            permission: Some(PushPermission::Granted),
        };
        assert!(s.settings_notifications_apply_push_result(seq, Ok(snapshot)));
        let push = &s.settings.notifications_ui.push;
        assert!(!push.busy && push.devices_loaded && push.subscribed());
        assert_eq!(push.permission, PushPermission::Granted);
        let old_seq = seq;
        assert!(!s.settings_notifications_apply_push_result(
            old_seq.wrapping_sub(1),
            Ok(PushSnapshot::default())
        ));
        assert_eq!(s.settings.notifications_ui.push.devices.len(), 1);
        s.settings_notifications_disable_push();
        let latest = s.settings.notifications_ui.push_seq;
        assert!(latest > old_seq);
        assert!(s.settings_notifications_apply_push_result(
            latest,
            Err("push failed".into())
        ));
        assert!(!s.settings.notifications_ui.push.busy);
        assert_eq!(
            s.settings.notifications_ui.error.as_deref(),
            Some("push failed")
        );
        assert_eq!(s.settings.notifications_ui.push.devices.len(), 1);

        s.settings_choose_host(Some("mac-studio".into()));
        let push = &s.settings.notifications_ui.push;
        assert!(push.devices.is_empty());
        assert!(push.current_endpoint.is_none());
        assert!(!push.devices_loaded && !push.busy);
        assert!(!s.settings_notifications_apply_push_result(
            old_seq,
            Ok(PushSnapshot::default())
        ));
        {
            let push = &mut s.settings.notifications_ui.push;
            push.permission = PushPermission::Denied;
        }
        assert!(s.settings.notifications_ui.push.hint().contains("blocked"));
        {
            let push = &mut s.settings.notifications_ui.push;
            push.supported = false;
            push.apple_mobile = true;
            push.standalone = false;
        }
        assert!(s.settings.notifications_ui.push.hint().contains("home screen"));
        s.settings.notifications_ui.push.standalone = true;
        assert!(s.settings.notifications_ui.push.hint().contains("does not support"));
    }

    #[test]
    fn correctness_saved_sizes_drive_the_terminal_grid_and_transcript() {
        use crate::terminal::{TerminalProvider, cell_metrics_pt};
        let mut app = AppState::demo();
        app.settings_set_terminal_font_size(false, 20);
        app.settings_set_terminal_font_size(true, 10);
        app.settings_set_conversation_font_size(false, 18);
        app.settings_set_conversation_font_size(true, 12);
        let saved = serde_json::to_value(&app.settings.appearance).unwrap();
        let mut fresh = AppState::demo();
        fresh.settings_on_net_reply("settings:appearance", true, Some(saved), None);
        let desktop = cell_metrics_pt(fresh.terminal_font_pt(false));
        let phone = cell_metrics_pt(fresh.terminal_font_pt(true));
        assert!(desktop.0 > phone.0 && desktop.1 > phone.1);
        assert_eq!(fresh.terminal_font_pt(false), 20.0);
        assert_eq!(fresh.terminal_font_pt(true), 10.0);
        assert_eq!(fresh.conversation_size(false), 18.0);
        assert_eq!(fresh.conversation_size(true), 12.0);
    }

    /// Every font choice draws in the family Settings names, and one that isn't here says so.
    #[test]
    fn saved_typefaces_drive_the_interface_and_terminals() {
        use crate::fonts;
        use crate::terminal::cell_metrics_pt;
        let mut rt = rune::Runtime::new(
            AppState::demo(),
            crate::views::view,
            (1280.0, 800.0),
            rune::Env::new(true, 1.0),
        );
        for (preset, family) in [
            (UiFontPreset::Geist, "Geist"),
            (UiFontPreset::FiraSans, "Fira Sans"),
            (UiFontPreset::IbmPlexSans, "IBM Plex Sans"),
            (UiFontPreset::Inter, "Inter"),
        ] {
            rt.update(move |s, tx| {
                s.settings.appearance.ui_font.preset = preset;
                assert!(s.typefaces_poll(tx));
                assert!(!s.typefaces_poll(tx), "resolved once per change");
                for file in fonts::interface(&s.settings.appearance.ui_font).1 {
                    assert_eq!(tx.add_font(fonts::interface_face(family, file).unwrap()), [family]);
                }
            });
            rt.frame(1.0 / 60.0);
            assert_eq!(rt.state.typefaces.interface().unwrap(), &fonts::Pick { family: family.into(), missing: None });
            let expected = if family == "Inter" { "Inter".to_owned() } else { format!("\"{family}\", Inter") };
            assert_eq!(rt.font_families(), (expected.as_str(), "IBM Plex Mono"));
        }

        rt.state.fit_terminal(1020.0, 500.0, false);
        let mut seen = std::collections::HashSet::new();
        for (preset, family) in [
            (TerminalFontPreset::JetbrainsMono, "JetBrains Mono"),
            (TerminalFontPreset::GeistMono, "Geist Mono"),
            (TerminalFontPreset::FiraCode, "Fira Code"),
            (TerminalFontPreset::Iosevka, "Iosevka"),
            (TerminalFontPreset::IbmPlexMono, "IBM Plex Mono"),
            (TerminalFontPreset::SourceCodePro, "Source Code Pro"),
            (TerminalFontPreset::ComicMono, "Comic Mono"),
        ] {
            rt.update(move |s, tx| {
                s.settings.appearance.terminal_font.preset = preset;
                s.typefaces_poll(tx);
            });
            assert_eq!(rt.state.typefaces.terminal().unwrap(), &fonts::Pick { family: family.into(), missing: None });
            let cell = cell_metrics_pt(rt.state.terminal_size(false)).0;
            assert_eq!(rt.state.terminal_cols_rows.0, (1000.0 / cell) as u16, "{family} refits the pane");
            let faces = fonts::terminal_faces();
            assert!(seen.insert(faces.rasterize('g', 32.0).1), "{family} draws its own glyphs");
            let cell = cell_metrics_pt(32.0).0;
            // Latin, accents, and the box drawing a bundled subset may leave to IBM Plex Mono.
            for ch in ['M', 'é', 'ł', '─', '│', '█'] {
                let (metrics, _) = faces.rasterize(ch, 32.0);
                assert!(metrics.width > 0, "{family} draws {ch}");
                assert!(metrics.advance_width <= cell + 0.5, "{family} keeps {ch} in its cell");
            }
        }

        // Names are looked up as names. One nothing answers to keeps a bundled font.
        rt.update(|s, tx| {
            let a = &mut s.settings.appearance;
            a.ui_font.preset = UiFontPreset::Custom;
            a.ui_font.custom_family = font_family("/etc/passwd, 'No Such Sans'");
            a.terminal_font.preset = TerminalFontPreset::Custom;
            a.terminal_font.custom_family = font_family("No Such Mono");
            s.typefaces_poll(tx);
        });
        let pick = |family: &str, missing: &str| fonts::Pick { family: family.into(), missing: Some(missing.into()) };
        assert_eq!(rt.state.typefaces.interface().unwrap(), &pick("Inter", "/etc/passwd"));
        assert_eq!(rt.state.typefaces.terminal().unwrap(), &pick("JetBrains Mono", "No Such Mono"));
        rt.update(|s, tx| {
            s.settings.appearance.ui_font.custom_family = font_family("No Such Sans, geist");
            s.typefaces_poll(tx);
        });
        assert_eq!(rt.state.typefaces.interface().unwrap().family, "Geist");
    }

    /// The first read only notes what had already failed; later failures show once, and only
    /// while the switch is on.
    #[test]
    fn import_notices_show_each_new_failure_once() {
        use crate::state::shell::Feedback;
        let mut s = live_connected();
        s.settings.appearance_loaded = true;
        let mut tx = rune::Tx::default();
        let mut now = 0.0;
        let mut turn = 0;
        let mut read = |s: &mut AppState, jobs: &[(&str, &str)]| {
            now += 20.0;
            s.import_notices_poll(now, &mut tx);
            now += 20.0;
            s.import_notices_poll(now, &mut tx);
            turn += 1;
            let recent: Vec<Value> = jobs.iter().map(|(id, status)| serde_json::json!({
                "id": id, "status": status, "error": "Codex history is locked\nstack", "provider": "codex",
            })).collect();
            let status = serde_json::json!({"batches": [], "files": [], "queue": {"running": null, "queued": [], "recent": recent}});
            assert!(s.import_notices_on_reply(&format!("imports:{turn}"), true, Some(&status)));
            s.shell.feedback.take().map(|(feedback, _)| feedback)
        };
        assert_eq!(read(&mut s, &[("old", "failed")]), None);
        assert_eq!(
            read(&mut s, &[("new", "failed"), ("fine", "succeeded"), ("old", "failed")]),
            Some(Feedback::ImportFailed("History import failed: Codex history is locked".into()))
        );
        assert_eq!(read(&mut s, &[("new", "failed"), ("old", "failed")]), None);
        assert_eq!(
            read(&mut s, &[("b", "failed"), ("a", "stale"), ("new", "failed")]),
            Some(Feedback::ImportFailed("2 history imports failed".into()))
        );
        // Off, nothing is read; a reply already on its way says nothing.
        s.settings.appearance.history_import_toasts = false;
        s.import_notices_poll(1000.0, &mut rune::Tx::default());
        assert!(s.import_notices_on_reply("imports:4", true, None));
        assert!(s.shell.feedback.is_none());
        assert!(!s.import_notices_on_reply("settings:appearance", true, None));
    }

    #[test]
    fn conversation_and_terminal_sizes_stay_in_range() {
        let mut s = AppState::demo();
        s.settings_set_conversation_font_size(false, 18);
        assert_eq!(
            bounded_value(&s.settings.appearance.conversation_font_size_px),
            18
        );
        s.settings_set_conversation_font_size(false, 40);
        assert_eq!(
            bounded_value(&s.settings.appearance.conversation_font_size_px),
            18
        );
        s.settings_set_terminal_font_size(true, 11);
        assert_eq!(
            bounded_value(&s.settings.appearance.mobile_terminal_font_size_px),
            11
        );
        assert_eq!(
            bounded_value(&s.settings.appearance.terminal_font_size_px),
            14
        );
    }

    #[test]
    fn version_reads_from_package_json() {
        assert!(
            patterm_version()
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
        );
        assert!(LICENCE_TEXT.contains("MIT"));
    }

    #[test]
    fn preset_editor_uses_the_catalogue_and_keeps_codex_speed() {
        let mut s = AppState::demo();
        s.settings_edit_preset("preset_codex_fast");
        let ed = s.settings.preset_editor.as_ref().unwrap();
        assert_eq!(ed.model_choice, "gpt-5.4");
        assert_eq!(ed.reasoning, "low");
        assert_eq!(ed.service_tier, "priority");
        assert_eq!(
            s.settings.model_display(HarnessId::Codex, Some("gpt-5.4")),
            "GPT-5.4"
        );
        assert_eq!(s.settings.speed_label(HarnessId::Codex, "priority"), "Fast");

        s.settings_apply_preset_editor();
        let preset = s
            .settings
            .presets
            .presets
            .iter()
            .find(|preset| preset.id == "preset_codex_fast")
            .unwrap();
        assert_eq!(preset.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(preset.reasoning.as_deref(), Some("low"));
        assert_eq!(
            preset.service_tier.as_deref(),
            Some("priority"),
            "editing a preset keeps its Codex speed"
        );
    }

    #[test]
    fn preset_editor_rejects_a_reasoning_level_the_model_does_not_offer() {
        let models: Vec<HarnessModel> = serde_json::from_value(serde_json::json!([
            {"id":"gpt-6.3-astra","label":"Astra","reasoning":["ultra","persistent"]},
            {"id":"other","label":"Other","reasoning":[]}
        ])).unwrap();
        assert_eq!(reasoning_levels_from(&models, Some("gpt-6.3-astra")), ["ultra", "persistent"]);
        assert!(reasoning_levels_from(&models, Some("other")).is_empty());
        assert_eq!(reasoning_levels_from(&models, None), ["ultra"]);

        let mut s = AppState::demo();
        s.settings_add_preset(HarnessId::Claude);
        assert_eq!(
            s.settings.preset_editor.as_ref().unwrap().model_choice,
            "claude-opus-4-6",
            "a new preset starts on the first catalogued model"
        );
        s.settings.preset_editor.as_mut().unwrap().name = TextEdit::new("Deep");
        s.settings_preset_reasoning_chosen("maximum");
        s.settings_apply_preset_editor();
        assert!(
            s.settings
                .preset_editor
                .as_ref()
                .unwrap()
                .error
                .as_deref()
                .is_some_and(|error| error.contains("doesn't offer maximum")),
            "unsafe reasoning stays in the dialog"
        );

        s.settings_preset_reasoning_chosen("high");
        s.settings_apply_preset_editor();
        let preset = s
            .settings
            .presets
            .presets
            .iter()
            .find(|preset| preset.name == "Deep")
            .unwrap();
        assert_eq!(preset.model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(preset.reasoning.as_deref(), Some("high"));
        assert_eq!(preset.service_tier, None);
    }

    #[test]
    fn custom_model_needs_an_id_and_the_harness_default_clears_overrides() {
        let mut s = AppState::demo();
        s.settings_edit_preset("preset_opus_high");
        s.settings_preset_model_chosen(CUSTOM_MODEL);
        s.settings_apply_preset_editor();
        assert_eq!(
            s.settings.preset_editor.as_ref().unwrap().error.as_deref(),
            Some("Enter a custom model ID.")
        );

        s.settings.preset_editor.as_mut().unwrap().custom_model = TextEdit::new("claude-opus-4-8");
        s.settings_apply_preset_editor();
        let preset = s
            .settings
            .presets
            .presets
            .iter()
            .find(|preset| preset.id == "preset_opus_high")
            .unwrap();
        assert_eq!(preset.model.as_deref(), Some("claude-opus-4-8"));

        s.settings_edit_preset("preset_opus_high");
        s.settings_preset_model_chosen("");
        let ed = s.settings.preset_editor.as_ref().unwrap();
        assert!(ed.reasoning.is_empty(), "no reasoning without a model");
        assert!(ed.service_tier.is_empty());
    }

    #[test]
    fn deleting_a_preset_requires_confirmation() {
        let mut s = AppState::demo();
        let preset = &s.settings.presets.presets[0];
        let id = preset.id.clone();
        let action = SettingsConfirm::DeletePreset { id: id.clone(), name: preset.name.clone() };
        s.settings_ask(action.clone());
        s.settings_cancel_confirm();
        assert!(s.settings.presets.presets.iter().any(|p| p.id == id));
        s.settings_ask(action);
        s.settings_run_confirm();
        assert!(!s.settings.presets.presets.iter().any(|p| p.id == id));
    }

    #[test]
    fn launch_profiles_put_the_default_preset_first_and_resolve_overrides() {
        let mut s = AppState::demo();
        let profiles = s.launch_profiles(HarnessId::Claude);
        assert_eq!(profiles[0].name, "Opus deep");
        assert_eq!(
            s.launch_selection().preset_id.as_deref(),
            Some("preset_opus_high")
        );
        assert_eq!(
            s.launch_selection().model.as_deref(),
            Some("claude-opus-4-6")
        );

        s.shell.launch_preset = usize::MAX;
        let last = profiles.last().unwrap();
        assert_eq!(
            s.launch_selection().preset_id.as_deref(),
            last.id.as_deref(),
            "an out-of-range index clamps instead of panicking"
        );

        s.shell.launch_harness = HarnessId::Codex;
        s.shell.launch_preset = 0;
        let codex = s.launch_selection();
        assert_eq!(codex.preset_id.as_deref(), Some("preset_codex_fast"));
        assert_eq!(codex.service_tier.as_deref(), Some("priority"));
        assert_eq!(
            s.launch_selection().reasoning.as_deref(),
            Some("low"),
            "the payload carries the preset's reasoning"
        );
    }

    #[test]
    fn model_choice_without_a_profile_can_return_to_cli_default() {
        let mut s = AppState::demo();
        s.settings.presets.presets.clear();
        s.open_new_conversation();
        s.choose_launch_harness(HarnessId::Codex);
        s.choose_launch_model("gpt-5.4-mini");
        assert_eq!(s.launch_selection().model.as_deref(), Some("gpt-5.4-mini"));
        assert!(s.launch_selection().preset_id.is_none());
        s.choose_launch_model("");
        assert_eq!(s.launch_selection(), super::LaunchSelection::default());
        s.choose_launch_model("gpt-5.4");
        s.choose_launch_harness(HarnessId::Claude);
        assert_eq!(s.launch_selection(), super::LaunchSelection::default());
    }

    #[test]
    fn launch_falls_back_to_the_cli_default_without_saved_presets() {
        let live = AppState::live();
        let profiles = live.launch_profiles(HarnessId::Codex);
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].name, "Default model");
        assert_eq!(profiles[0].id, None);
        assert_eq!(live.launch_selection().preset_id, None);
    }

    #[test]
    fn direct_model_launch_omits_seeded_preset_and_keeps_the_chosen_model_on_refresh() {
        let mut s = AppState::demo();
        s.settings.presets = HarnessPresetSettings::seeded();
        let mut catalog = HarnessModelCatalog::default();
        catalog.providers.set(
            HarnessId::Agy,
            Some(demo_provider(
                HarnessId::Agy,
                CatalogSource::Cli,
                vec![demo_model(
                    "gemini-4-neon",
                    "Gemini 4 Neon",
                    &["low", "medium", "high"],
                    Some("high"),
                    None,
                    None,
                )],
            )),
        );
        s.settings.catalog = catalog;
        s.open_new_conversation();
        s.choose_launch_harness(HarnessId::Agy);
        assert_eq!(
            s.launch_profiles(HarnessId::Agy)[0].id.as_deref(),
            Some("preset_default_agy"),
            "the seeded local preset is real and still offered"
        );
        assert_eq!(
            s.launch_selection().preset_id.as_deref(),
            Some("preset_default_agy")
        );
        let preset_payload = crate::state::shell::launch_agent_payload(
            HarnessId::Agy,
            s.launch_selection(),
            "proj_patterm".into(),
            None,
            "hello".into(),
            false,
            Vec::new(),
        );
        assert_eq!(preset_payload.preset.as_deref(), Some("preset_default_agy"));

        s.choose_launch_model("gemini-4-neon");
        s.choose_launch_reasoning("high");
        let selection = s.launch_selection();
        assert_eq!(selection.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(selection.reasoning.as_deref(), Some("high"));
        assert_eq!(selection.preset_id, None, "a direct model launch needs no seeded preset id");
        assert_eq!(selection.service_tier, None);
        let payload = crate::state::shell::launch_agent_payload(
            HarnessId::Agy,
            selection.clone(),
            "proj_patterm".into(),
            None,
            "hello".into(),
            false,
            Vec::new(),
        );
        assert_eq!(payload.harness, Some(HarnessId::Agy));
        assert_eq!(payload.preset, None);
        assert_eq!(payload.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(payload.reasoning.as_deref(), Some("high"));

        // Clearing the model returns to the real preset; an unknown model changes nothing.
        s.choose_launch_model("");
        assert_eq!(
            s.launch_selection().preset_id.as_deref(),
            Some("preset_default_agy")
        );
        s.choose_launch_model("gemini-4-neon");
        s.choose_launch_reasoning("high");
        s.choose_launch_model("missing-model");
        assert_eq!(
            s.launch_selection().model.as_deref(),
            Some("gemini-4-neon")
        );

        // A later preset list change must not silently replace the explicit model.
        s.settings_on_net_reply(
            "settings:presets",
            true,
            Some(json!({ "presets": [], "defaultPresetIdByHarness": {} })),
            None,
        );
        let selection = s.launch_selection();
        assert_eq!(selection.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(selection.reasoning.as_deref(), Some("high"));
        assert_eq!(selection.preset_id, None);
    }

    #[test]
    fn failed_launch_keeps_the_draft_and_direct_model_without_a_retry() {
        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.settings.presets = HarnessPresetSettings::seeded();
        let mut catalog = HarnessModelCatalog::default();
        catalog.providers.set(
            HarnessId::Agy,
            Some(demo_provider(
                HarnessId::Agy,
                CatalogSource::Cli,
                vec![demo_model(
                    "gemini-4-neon",
                    "Gemini 4 Neon",
                    &["low", "high"],
                    Some("high"),
                    None,
                    None,
                )],
            )),
        );
        s.settings.catalog = catalog;
        s.open_new_conversation();
        s.choose_launch_harness(HarnessId::Agy);
        s.choose_launch_model("gemini-4-neon");
        s.choose_launch_reasoning("high");
        let project = s.selected_project_id.clone().expect("project");
        s.shell.launch_prompt = TextEdit::new("Draft stays");
        s.shell.launch_pending = true;
        s.shell.launch_origin = Some((project, "Draft stays".into(), Vec::new()));

        s.launcher_on_launch_reply(false, None);
        s.apply_shell_rpc(
            "launch_agent",
            false,
            None,
            Some("unknown preset 'preset_default_agy'. Available presets: none".into()),
        );
        assert_eq!(s.shell.launch_prompt.text, "Draft stays");
        assert!(!s.shell.launch_pending);
        assert!(s.shell.launch_origin.is_none());
        assert_eq!(
            s.shell.launch_error.as_deref(),
            Some("unknown preset 'preset_default_agy'. Available presets: none")
        );
        let selection = s.launch_selection();
        assert_eq!(selection.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(selection.reasoning.as_deref(), Some("high"));
        assert_eq!(selection.preset_id, None);
        assert!(!s.shell.launch_pending, "a failed launch is never retried");
    }

    #[test]
    fn slow_launch_preserves_queued_input_and_does_not_yank_navigation() {
        let mut s = AppState::demo();
        let project = s.selected_project_id.clone().expect("project");
        let current = s.selected_session_id.clone().expect("selected session");
        let other = s
            .sessions
            .iter()
            .find(|session| session.id != current)
            .map(|session| session.id.clone())
            .expect("another session");
        s.open_new_conversation();
        s.shell.launch_prompt = TextEdit::new("First message while the CLI boots");
        s.shell.launch_pending = true;
        s.shell.launch_origin = Some((
            project,
            "First message while the CLI boots".into(),
            Vec::new(),
        ));

        // The launch holds the hero's queued message while the user reads another thread.
        s.select_session(&other);
        s.composer = TextEdit::new("keep this draft for the open thread");
        s.open_tab(Tab::NewConversation);
        assert_eq!(
            s.shell.launch_prompt.text,
            "First message while the CLI boots"
        );
        assert!(s.shell.launch_pending);

        // Returning to the open thread and letting the launch finish late must not
        // pull the user away or disturb their draft.
        s.select_session(&other);
        s.composer = TextEdit::new("keep this draft for the open thread");
        s.launcher_on_launch_reply(true, Some(&serde_json::json!({"session_id":"new_launch"})));
        s.apply_shell_rpc("launch_agent", true, Some(serde_json::json!({})), None);
        assert_eq!(s.selected_session_id.as_deref(), Some(other.as_str()));
        assert_eq!(s.tab, Tab::Conversation);
        assert_eq!(s.composer.text, "keep this draft for the open thread");
        assert!(s.shell.launch_prompt.text.is_empty());
        assert!(!s.shell.launch_pending);
    }

    #[test]
    fn model_catalogue_reply_replaces_the_fixture_and_labels_providers() {
        let mut s = AppState::demo();
        s.settings_on_net_reply(
            "settings:models",
            true,
            Some(json!({
                "providers": {
                    "opencode": {
                        "harness": "opencode",
                        "source": "api",
                        "refreshedAt": "2026-12-12T10:00:00Z",
                        "error": null,
                        "models": [
                            { "id": "zen/opus", "label": "Opus via Zen", "reasoning": ["low", "high"], "defaultReasoning": "high", "provider": "Zen" }
                        ]
                    }
                }
            })),
            None,
        );
        assert_eq!(
            s.settings
                .model_display(HarnessId::OpenCode, Some("zen/opus")),
            "Opus via Zen (Zen)"
        );
        assert_eq!(
            s.settings.catalog_line(HarnessId::OpenCode),
            "1 model · Models updated 2026-12-12"
        );
        assert!(
            s.settings.catalog.providers.claude.is_none(),
            "the reply is the whole catalogue, not a merge"
        );
        assert_eq!(
            s.settings
                .reasoning_levels(HarnessId::OpenCode, Some("zen/opus")),
            vec!["low".to_owned(), "high".to_owned()]
        );
    }

    #[test]
    fn history_commands_stay_local_and_carry_host_and_session_fences() {
        let scope = HostScope::default();
        match history::history_import_status_command(&scope, 2, 5) {
            NetCommand::HttpGet { id, path } => {
                assert_eq!(id, "settings:history_import_status:2:5#h0");
                assert_eq!(path, "/api/history/import-status");
            }
            other => panic!("expected a GET, got {other:?}"),
        }
        match history::history_import_command(&scope, 2) {
            NetCommand::HttpPost { id, path, body } => {
                assert_eq!(id, "settings:history_import:2#h0");
                assert_eq!(path, "/api/history/import");
                assert_eq!(body, Some(json!({ "trigger": "manual" })));
            }
            other => panic!("expected a POST, got {other:?}"),
        }
        match history::history_reset_imports_command(&scope, 2) {
            NetCommand::HttpPost { id, path, body } => {
                assert_eq!(id, "settings:history_reset:2#h0");
                assert_eq!(path, "/api/history/reset-imports");
                assert_eq!(body, Some(json!({ "reimport": true })));
            }
            other => panic!("expected a POST, got {other:?}"),
        }
        match history::history_semantic_read_command(&scope, 2, 5) {
            NetCommand::HttpGet { id, path } => {
                assert_eq!(id, "settings:history_semantic_read:2:5#h0");
                assert_eq!(path, "/api/settings/semantic-search");
            }
            other => panic!("expected a GET, got {other:?}"),
        }
        for (command, method, suffix, body) in [
            (
                history::history_semantic_install_command(&scope, 2),
                "POST",
                "install",
                json!({}),
            ),
            (
                history::history_semantic_cancel_command(&scope, 2),
                "POST",
                "cancel",
                json!({}),
            ),
            (
                history::history_semantic_rebuild_command(&scope, 2),
                "POST",
                "rebuild",
                json!({}),
            ),
            (
                history::history_semantic_remove_command(&scope, 2),
                "POST",
                "remove",
                json!({ "confirmed": true }),
            ),
            (
                history::history_semantic_update_command(&scope, 2, true),
                "PUT",
                "enable",
                json!({ "enabled": true }),
            ),
            (
                history::history_semantic_update_command(&scope, 2, false),
                "PUT",
                "disable",
                json!({ "enabled": false }),
            ),
        ] {
            let (id, path, actual, got_body) = match command {
                NetCommand::HttpPost { id, path, body } => (id, path, "POST", body),
                NetCommand::HttpPut { id, path, body } => (id, path, "PUT", body),
                other => panic!("expected a POST or PUT, got {other:?}"),
            };
            assert_eq!(actual, method);
            assert_eq!(id, format!("settings:history_semantic_write:2:{suffix}#h0"));
            let expected_path = if method == "PUT" {
                "/api/settings/semantic-search".to_owned()
            } else {
                format!("/api/settings/semantic-search/{suffix}")
            };
            assert_eq!(path, expected_path);
            assert_eq!(got_body, Some(body));
        }
        let mut paired = HostScope::default();
        paired.select(Some("mac-studio".into()));
        match history::history_import_command(&paired, 2) {
            NetCommand::HttpPost { id, path, .. } => {
                assert_eq!(id, "settings:history_import:2#h1");
                assert_eq!(path, "/api/history/import", "local-only path has no ?host=");
            }
            other => panic!("expected a POST, got {other:?}"),
        }
    }

    #[test]
    fn history_imports_semantic_lifecycle_pins_and_resets_work_together() {
        let mut s = live_connected();
        s.tab = Tab::Settings;
        s.settings.section = SettingsSection::History;
        s.settings_history_enter();
        assert_eq!(s.settings.history.session, 0);
        assert_eq!(s.settings.history.import_seq, 1);
        assert_eq!(s.settings.history.semantic_seq, 1);

        s.settings_on_net_reply(
            "settings:history_import_status:0:1#h0",
            true,
            Some(json!({
                "batches": [{ "id": "b1", "status": "succeeded", "conversationsImported": 4, "errorCount": 0 }],
                "files": [{ "id": "f1", "status": "imported", "path": "/tmp/session.jsonl" }]
            })),
            None,
        );
        assert_eq!(s.settings.history.status.batches[0].conversations_imported, 4);
        assert_eq!(s.settings.history.status.files[0].path, "/tmp/session.jsonl");

        let absent = json!({
            "enabled": false,
            "model": {
                "label": "EmbeddingGemma 2", "quantization": "Q8_0", "bytes": 309855456,
                "license": "Apache-2.0", "modelCardUrl": "https://example.invalid/card",
                "dimensions": 512, "install": { "status": "absent" }
            },
            "index": { "state": "off", "counts": null, "error": null },
            "threads": 2
        });
        s.settings_on_net_reply(
            "settings:history_semantic_read:0:1#h0",
            true,
            Some(absent),
            None,
        );
        assert_eq!(
            s.settings.history.model_description(),
            "Downloads EmbeddingGemma 2 (Q8_0, Apache-2.0) from Hugging Face: 310 MB. Nothing is sent to an external service when you search."
        );
        assert!(!s.settings.history.can_toggle());

        s.settings_history_model_action();
        assert!(s.settings.history.semantic_busy);
        let downloading = json!({
            "enabled": false,
            "model": {
                "label": "EmbeddingGemma 2", "quantization": "Q8_0", "bytes": 309855456,
                "license": "Apache-2.0", "modelCardUrl": "https://example.invalid/card",
                "dimensions": 512,
                "install": { "status": "downloading", "receivedBytes": 154927728, "totalBytes": 309855456 }
            },
            "index": { "state": "off", "counts": null, "error": null },
            "threads": 2
        });
        s.settings_on_net_reply(
            "settings:history_semantic_write:0:install#h0",
            true,
            Some(downloading),
            None,
        );
        assert!(!s.settings.history.semantic_busy);
        assert_eq!(s.settings.history.percent(), 50);
        assert!(s.settings.history.model_description().contains("Downloading EmbeddingGemma 2 (Q8_0, Apache-2.0): 155 MB of 310 MB"));

        let mut tx = rune::Tx::default();
        assert!(!s.history_settings_poll(1.0, &mut tx));
        assert_eq!(s.settings.history.semantic_seq, 3);
        let installed_off = json!({
            "enabled": false,
            "model": {
                "label": "EmbeddingGemma 2", "quantization": "Q8_0", "bytes": 309855456,
                "license": "Apache-2.0", "modelCardUrl": "https://example.invalid/card",
                "dimensions": 512, "install": { "status": "installed" }
            },
            "index": { "state": "off", "counts": null, "error": null },
            "threads": 2
        });
        s.settings_on_net_reply(
            "settings:history_semantic_read:0:3#h0",
            true,
            Some(installed_off),
            None,
        );
        assert!(s.settings.history.installed() && s.settings.history.can_toggle());
        assert_eq!(
            s.settings.history.model_description(),
            "EmbeddingGemma 2 (Q8_0, Apache-2.0), 310 MB on this host."
        );

        let waiting = json!({
            "enabled": true,
            "model": {
                "label": "EmbeddingGemma 2", "quantization": "Q8_0", "bytes": 309855456,
                "license": "Apache-2.0", "modelCardUrl": "https://example.invalid/card",
                "dimensions": 512, "install": { "status": "installed" }
            },
            "index": {
                "state": "waiting",
                "counts": { "conversations": 12, "indexed": 3, "pending": 9, "failed": 1, "passages": 10, "lastError": null },
                "error": null
            },
            "threads": 2
        });
        s.settings_history_toggle_semantic();
        assert!(s.settings.history.semantic_busy);
        s.settings_on_net_reply(
            "settings:history_semantic_write:0:enable#h0",
            true,
            Some(waiting.clone()),
            None,
        );
        assert!(!s.settings.history.semantic_busy);
        assert!(s.settings.history.enabled());
        assert_eq!(
            s.settings.history.index_description(),
            "3 of 12 conversations indexed · 9 queued · 1 failed, retrying later. Waiting for imports to finish."
        );
        assert!(s.settings.history.ready_to_rebuild());

        s.settings_ask(SettingsConfirm::RebuildHistoryIndex {
            pin: s.settings.host.pin(),
        });
        s.settings_run_confirm();
        assert!(s.settings.history.semantic_busy);
        s.settings_on_net_reply(
            "settings:history_semantic_write:0:rebuild#h0",
            true,
            Some(waiting.clone()),
            None,
        );
        assert!(!s.settings.history.semantic_busy);

        s.settings_ask(SettingsConfirm::RemoveHistoryModel {
            pin: s.settings.host.pin(),
        });
        s.settings_run_confirm();
        assert!(s.settings.history.semantic_busy);
        let removed = json!({
            "enabled": false,
            "model": {
                "label": "EmbeddingGemma 2", "quantization": "Q8_0", "bytes": 309855456,
                "license": "Apache-2.0", "modelCardUrl": "https://example.invalid/card",
                "dimensions": 512, "install": { "status": "absent" }
            },
            "index": { "state": "off", "counts": null, "error": null },
            "threads": 2
        });
        s.settings_on_net_reply(
            "settings:history_semantic_write:0:remove#h0",
            true,
            Some(removed),
            None,
        );
        assert!(!s.settings.history.installed() && !s.settings.history.semantic_busy);

        s.settings_history_import_now();
        assert!(s.settings.history.import_busy());
        s.settings_on_net_reply(
            "settings:history_import:0#h0",
            true,
            Some(json!({ "jobId": "j1", "status": "queued", "position": 1, "queue_depth": 1 })),
            None,
        );
        assert_eq!(s.settings.history.import_seq, 2);
        assert!(s.settings.history.import_busy(), "busy until status reloads");
        s.settings_on_net_reply(
            "settings:history_import_status:0:2#h0",
            true,
            Some(json!({ "batches": [], "files": [] })),
            None,
        );
        assert!(!s.settings.history.import_busy());
        assert!(s.settings.history.status.batches.is_empty());

        s.settings_ask(SettingsConfirm::ResetHistoryImports {
            pin: s.settings.host.pin(),
        });
        s.settings_run_confirm();
        assert!(s.settings.history.import_busy());
        s.settings_on_net_reply(
            "settings:history_reset:0#h0",
            true,
            Some(json!({ "jobId": "j2", "status": "queued", "position": 1, "queue_depth": 1 })),
            None,
        );
        assert_eq!(s.settings.history.import_seq, 3);
        s.settings_on_net_reply(
            "settings:history_import_status:0:3#h0",
            true,
            Some(json!({
                "batches": [{ "id": "b2", "status": "running", "conversationsImported": 0, "errorCount": 0 }],
                "files": []
            })),
            None,
        );
        assert!(!s.settings.history.import_busy());
        assert_eq!(s.settings.history.status.batches[0].id, "b2");

        let local_pin = s.settings.host.pin();
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(s.settings.history.status.files.is_empty());
        assert!(s.settings.history.semantic.is_none());
        s.settings_on_net_reply(
            "settings:history_semantic_read:0:3#h0",
            true,
            Some(waiting),
            None,
        );
        assert!(s.settings.history.semantic.is_none(), "late reply dropped on paired page");
        s.settings.confirm = Some(SettingsConfirm::ResetHistoryImports { pin: local_pin });
        s.settings_run_confirm();
        assert!(
            s.settings
                .history
                .import_error
                .as_deref()
                .is_some_and(|error| error.contains("another host")),
            "a local write refused after host change"
        );

        s.settings_choose_host(None);
        s.settings_history_import_now();
        assert!(s.settings.history.import_busy());
        let old_session = s.settings.history.session;
        s.settings_on_connected();
        assert!(!s.settings.history.import_busy());
        assert!(s.settings.history.status.files.is_empty());
        s.settings_on_net_reply(
            &format!("settings:history_import:{old_session}#h0"),
            true,
            Some(json!({})),
            None,
        );
        assert!(!s.settings.history.import_busy());
        assert!(s.settings.history.status.files.is_empty());

        s.settings_history_import_now();
        assert!(s.settings.history.import_busy());
        s.mcp_on_disconnect();
        assert!(!s.settings.history.import_busy());
        assert!(s.settings.history.status.files.is_empty());
    }

    #[test]
    fn updates_follow_the_chosen_host_and_save_the_real_settings() {
        use patterm_protocol::updates::{UpdateChannel, UpdateSettingsChange};
        let state_json = |auto_check: bool, status: &str| {
            json!({
                "supported": true,
                "currentVersion": "1.2.0",
                "settings": { "autoCheck": auto_check, "channel": "stable" },
                "status": status,
                "checkedAt": "2026-12-16T12:00:00Z",
                "error": null,
                "latest": {
                    "version": "1.3.0",
                    "prerelease": false,
                    "publishedAt": "2026-12-15T12:00:00Z",
                    "notesUrl": "https://github.com/hjbdev/patterm/releases/tag/v1.3.0",
                    "sha256": "a".repeat(64)
                },
                "canApply": true,
                "applyUnavailable": null,
                "requiresQuit": false,
                "restartDetail": "The server restarts to install the update."
            })
        };
        let mut s = live_connected();
        s.tab = Tab::Settings;
        s.settings.section = SettingsSection::About;
        s.settings.hosts = AppState::demo().settings.hosts.clone();

        match updates::updates_read_command(&HostScope::default(), 0, 1) {
            NetCommand::HttpGet { id, path } => {
                assert_eq!(id, "settings:updates:0:read:1#h0");
                assert_eq!(path, "/api/settings/updates");
            }
            other => panic!("expected GET, got {other:?}"),
        }
        s.settings_refresh_updates();
        assert!(s.settings.updates.loading);
        s.settings_on_net_reply(
            "settings:updates:0:read:1#h0",
            true,
            Some(state_json(true, "available")),
            None,
        );
        assert!(s.settings.updates.loaded && !s.settings.updates.loading);
        let state = s.settings.updates.state.as_ref().unwrap();
        assert_eq!(state.current_version.as_deref(), Some("1.2.0"));
        assert_eq!(
            updates::update_status_line(Some(state), None, 0),
            "Patterm 1.3.0 is available."
        );
        assert_eq!(
            updates::version_text(Some(state), false),
            "1.2.0"
        );

        // Saving is optimistic and sends the whole update settings record.
        s.settings_update_toggle_auto_check();
        assert!(!s.settings.updates.state.as_ref().unwrap().settings.auto_check);
        assert!(!s.settings.updates.loading);
        let change = UpdateSettingsChange {
            auto_check: Some(false),
            channel: Some(UpdateChannel::Stable),
        };
        match updates::updates_settings_command(
            &s.settings.host,
            0,
            "/api/settings/updates".into(),
            &change,
        ) {
            NetCommand::HttpPut { id, path, body } => {
                assert_eq!(id, "settings:updates:0:settings#h0");
                assert_eq!(path, "/api/settings/updates");
                assert_eq!(
                    body,
                    Some(json!({ "autoCheck": false, "channel": "stable" }))
                );
            }
            other => panic!("expected PUT, got {other:?}"),
        }
        s.settings_on_net_reply(
            "settings:updates:0:settings#h0",
            true,
            Some(state_json(false, "up_to_date")),
            None,
        );
        assert!(!s.settings.updates.state.as_ref().unwrap().settings.auto_check);
        assert_eq!(
            s.settings.updates.state.as_ref().unwrap().status,
            patterm_protocol::updates::UpdateStatus::UpToDate
        );

        // Channel changes are optimistic too; changing host drops the old host's state and
        // reads the paired host's status there.
        s.settings_update_set_prerelease(true);
        assert_eq!(
            s.settings.updates.state.as_ref().unwrap().settings.channel,
            UpdateChannel::Prerelease
        );
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(s.settings.updates.state.is_none() && !s.settings.updates.loaded);
        s.settings_on_net_reply(
            "settings:updates:0:read:2#h1",
            true,
            Some(state_json(true, "available")),
            None,
        );
        assert!(s.settings.updates.state.is_none(), "pre-switch reply dropped");
        s.settings_on_net_reply(
            "settings:updates:1:read:1#h1",
            true,
            Some(state_json(true, "available")),
            None,
        );
        assert_eq!(
            s.settings.updates
                .state
                .as_ref()
                .unwrap()
                .latest
                .as_ref()
                .unwrap()
                .version,
            "1.3.0"
        );

        // A paired host whose desktop install needs a quit cannot start the install from
        // here; a self-restarting paired host applies on its own host with its own pin.
        let state = s.settings.updates.state.as_mut().unwrap();
        state.requires_quit = true;
        assert!(!updates::can_apply_here(state, Some("mac-studio")));
        assert!(updates::can_apply_here(state, None));
        assert!(
            updates::update_status_line(Some(state), Some("mac-studio"), 0)
                .contains("Update Patterm directly on mac-studio.")
        );
        s.settings_update_open_confirm();
        assert!(s.settings.updates.confirm.is_none());
        s.settings.updates.state.as_mut().unwrap().requires_quit = false;
        s.settings_update_open_confirm();
        let confirm = s.settings.updates.confirm.as_ref().unwrap();
        assert_eq!(confirm.version, "1.3.0");
        assert_eq!(confirm.pin.host.as_deref(), Some("mac-studio"));
        s.settings_update_apply();
        assert!(s.settings.updates.confirm.as_ref().unwrap().applying);

        // Signing in again or losing the connection drops the open confirmation and update
        // state, and a reply fenced to the previous connection never lands.
        s.mcp_on_disconnect();
        assert!(s.settings.updates.confirm.is_none());
        assert!(s.settings.updates.state.is_none());
        s.settings_on_net_reply(
            "settings:updates:1:read:1#h1",
            true,
            Some(state_json(true, "available")),
            None,
        );
        assert!(s.settings.updates.state.is_none());

        // An offline paired host refuses Check now without falling back to this host.
        s.settings_choose_host(Some("travel-laptop".into()));
        s.settings_update_check();
        assert!(!s.settings.updates.checking);
        let error = s.settings.updates.error.as_deref().unwrap_or_default();
        assert!(error.contains("travel-laptop isn't connected"), "{error}");
    }

    #[test]
    fn update_check_and_apply_pin_the_confirmed_release_and_host() {
        use patterm_protocol::updates::{UpdateApply, UpdateStatus};
        let available = |version: &str, sha: &str| {
            json!({
                "supported": true,
                "currentVersion": "1.2.0",
                "settings": { "autoCheck": true, "channel": "stable" },
                "status": "available",
                "checkedAt": "2026-12-16T12:00:00Z",
                "error": null,
                "latest": {
                    "version": version,
                    "prerelease": false,
                    "publishedAt": "2026-12-15T12:00:00Z",
                    "notesUrl": format!("https://github.com/hjbdev/patterm/releases/tag/v{version}"),
                    "sha256": sha.repeat(64)
                },
                "canApply": true,
                "applyUnavailable": null,
                "requiresQuit": false,
                "restartDetail": "The server restarts to install the update."
            })
        };
        let mut s = live_connected();
        s.tab = Tab::Settings;
        s.settings.section = SettingsSection::About;
        s.settings.hosts = AppState::demo().settings.hosts.clone();
        s.settings_refresh_updates();
        s.settings_on_net_reply(
            "settings:updates:0:read:1#h0",
            true,
            Some(available("1.3.0", "a")),
            None,
        );
        match updates::updates_check_command(
            &s.settings.host,
            0,
            "/api/updates/check".into(),
        ) {
            NetCommand::HttpPost { id, path, body } => {
                assert_eq!(id, "settings:updates:0:check#h0");
                assert_eq!(path, "/api/updates/check");
                assert_eq!(body, None);
            }
            other => panic!("expected POST, got {other:?}"),
        }
        s.settings_update_open_confirm();
        s.settings_update_refresh_confirm();
        let confirm = s.settings.updates.confirm.as_ref().unwrap();
        assert_eq!(confirm.version, "1.3.0");
        assert_eq!(confirm.sha256, "a".repeat(64));
        assert_eq!(confirm.pin.host, None);
        assert!(!updates::confirmation_stale(
            confirm,
            s.settings.updates.state.as_ref()
        ));

        // A newer release or reissued package disables apply until reviewed again.
        s.settings.updates.state.as_mut().unwrap().latest.as_mut().unwrap().version =
            "1.4.0".into();
        let confirm = s.settings.updates.confirm.as_ref().unwrap();
        assert!(updates::confirmation_stale(
            confirm,
            s.settings.updates.state.as_ref()
        ));
        assert_eq!(
            updates::confirmation_message(confirm, s.settings.updates.state.as_ref()),
            "Patterm 1.4.0 is now the latest release."
        );
        s.settings_update_apply();
        assert!(!s.settings.updates.confirm.as_ref().unwrap().applying);
        s.settings_update_refresh_confirm();
        let confirm = s.settings.updates.confirm.as_ref().unwrap();
        assert_eq!(confirm.version, "1.4.0");
        assert_eq!(confirm.sha256, "a".repeat(64));
        s.settings.updates.state.as_mut().unwrap().latest.as_mut().unwrap().sha256 =
            Some("b".repeat(64));
        let confirm = s.settings.updates.confirm.as_ref().unwrap();
        assert!(updates::confirmation_stale(
            confirm,
            s.settings.updates.state.as_ref()
        ));
        assert_eq!(
            updates::confirmation_message(confirm, s.settings.updates.state.as_ref()),
            "A new package for Patterm 1.4.0 is available."
        );
        s.settings_update_refresh_confirm();
        let confirm = s.settings.updates.confirm.as_ref().unwrap();
        let apply = UpdateApply {
            confirmed: true,
            version: confirm.version.clone(),
            sha256: confirm.sha256.clone(),
        };
        match updates::updates_apply_command(
            &s.settings.host,
            0,
            "/api/updates/apply".into(),
            &apply,
        ) {
            NetCommand::HttpPost { id, path, body } => {
                assert_eq!(id, "settings:updates:0:apply#h0");
                assert_eq!(path, "/api/updates/apply");
                assert_eq!(
                    body,
                    Some(json!({
                        "confirmed": true,
                        "version": "1.4.0",
                        "sha256": "b".repeat(64)
                    }))
                );
            }
            other => panic!("expected POST, got {other:?}"),
        }
        s.settings_update_apply();
        assert!(s.settings.updates.confirm.as_ref().unwrap().applying);
        s.settings_update_apply();
        assert!(s.settings.updates.confirm.as_ref().unwrap().applying);
        s.settings_on_net_reply(
            "settings:updates:0:apply#h0",
            false,
            None,
            Some("Could not install Patterm 1.4.0: download failed".into()),
        );
        let confirm = s.settings.updates.confirm.as_ref().unwrap();
        assert!(!confirm.applying);
        assert_eq!(
            confirm.error.as_deref(),
            Some("Could not install Patterm 1.4.0: download failed")
        );
        s.settings_on_net_reply(
            "settings:updates:0:apply#h0",
            true,
            Some(json!({
                "quit": false,
                "state": {
                    "supported": true,
                    "currentVersion": "1.2.0",
                    "settings": { "autoCheck": true, "channel": "stable" },
                    "status": "installing",
                    "checkedAt": "2026-12-16T12:00:00Z",
                    "error": null,
                    "latest": {
                        "version": "1.4.0",
                        "prerelease": false,
                        "publishedAt": "2026-12-15T12:00:00Z",
                        "notesUrl": "https://github.com/hjbdev/patterm/releases/tag/v1.4.0",
                        "sha256": "b".repeat(64)
                    },
                    "canApply": false,
                    "applyUnavailable": null,
                    "requiresQuit": false,
                    "restartDetail": "The server restarts to install the update."
                }
            })),
            None,
        );
        assert!(s.settings.updates.confirm.is_none());
        assert_eq!(
            s.settings.updates.state.as_ref().unwrap().status,
            UpdateStatus::Installing
        );

        // A host change drops an open confirmation; a reconnect resets update state so an
        // earlier reply cannot land or replay a write.
        s.settings.updates.state.as_mut().unwrap().status = UpdateStatus::Available;
        s.settings_update_open_confirm();
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(s.settings.updates.confirm.is_none());
        assert!(s.settings.updates.state.is_none());
        s.settings_on_connected();
        assert!(s.settings.updates.confirm.is_none());
        assert!(s.settings.updates.state.is_none());
        assert!(!s.settings.updates.checking);
    }

    #[test]
    fn telemetry_loads_saves_in_order_and_drops_secrets_on_host_and_auth_changes() {
        use patterm_protocol::telemetry::{
            Sentiment, TelemetryFeedback, TelemetryHost, TelemetrySettingsUpdate,
        };
        let saved = |enabled: bool, key: &str, host: &str| {
            json!({
                "enabled": enabled,
                "apiKey": key,
                "host": host,
                "epoch": (enabled && !key.is_empty()).then_some("11111111-1111-4111-8111-111111111111")
            })
        };
        let mut s = live_connected();
        s.tab = Tab::Settings;
        s.settings_select(SettingsSection::Telemetry);
        assert!(s.settings.telemetry.loading);
        match telemetry::telemetry_read_command(&HostScope::default(), 0) {
            NetCommand::HttpGet { id, path } => {
                assert_eq!(id, "settings:telemetry:0:read#h0");
                assert_eq!(path, "/api/settings/telemetry");
            }
            other => panic!("expected GET, got {other:?}"),
        }
        s.settings_on_net_reply(
            "settings:telemetry:0:read#h0",
            true,
            Some(saved(true, "phc_saved", "eu")),
            None,
        );
        assert!(s.settings.telemetry.loaded && !s.settings.telemetry.loading);
        assert!(s.settings.telemetry.enabled);
        assert_eq!(s.settings.telemetry.host, TelemetryHost::Eu);
        assert_eq!(s.settings.telemetry.api_key.text, "phc_saved");

        // A region change saves optimistically; a newer edit made while that save is in
        // flight waits and is sent next without being overwritten by the first reply.
        s.settings_telemetry_set_host(TelemetryHost::Us);
        assert_eq!(s.settings.telemetry.host, TelemetryHost::Us);
        assert!(s.settings.telemetry.saving);
        let save = TelemetrySettingsUpdate {
            enabled: true,
            api_key: "phc_new".into(),
            host: TelemetryHost::Us,
        };
        match telemetry::telemetry_save_command(
            &s.settings.host,
            0,
            "/api/settings/telemetry".into(),
            &save,
        ) {
            NetCommand::HttpPut { id, path, body } => {
                assert_eq!(id, "settings:telemetry:0:save#h0");
                assert_eq!(path, "/api/settings/telemetry");
                assert_eq!(
                    body,
                    Some(json!({
                        "enabled": true,
                        "apiKey": "phc_new",
                        "host": "us"
                    }))
                );
            }
            other => panic!("expected PUT, got {other:?}"),
        }
        s.settings.telemetry.api_key = TextEdit::new("  phc_new  ");
        s.settings_telemetry_key_changed();
        s.settings_telemetry_apply_key();
        assert!(s.settings.telemetry.saving && s.settings.telemetry.queued);
        s.settings_on_net_reply(
            "settings:telemetry:0:save#h0",
            true,
            Some(saved(true, "phc_saved", "us")),
            None,
        );
        assert_eq!(s.settings.telemetry.saved.host, TelemetryHost::Us);
        assert_eq!(s.settings.telemetry.api_key.text, "  phc_new  ");
        assert!(s.settings.telemetry.saving && !s.settings.telemetry.queued);
        s.settings_on_net_reply(
            "settings:telemetry:0:save#h0",
            true,
            Some(saved(true, "phc_new", "us")),
            None,
        );
        assert!(!s.settings.telemetry.saving);
        assert_eq!(s.settings.telemetry.api_key.text, "phc_new");

        // A refused save restores the last server settings and shows the error.
        s.settings_telemetry_set_host(TelemetryHost::Eu);
        assert!(s.settings.telemetry.saving);
        s.settings_on_net_reply(
            "settings:telemetry:0:save#h0",
            false,
            None,
            Some("The project API key format is invalid.".into()),
        );
        assert!(!s.settings.telemetry.saving);
        assert_eq!(s.settings.telemetry.host, TelemetryHost::Us);
        assert_eq!(
            s.settings.telemetry.error.as_deref(),
            Some("The project API key format is invalid.")
        );
        assert!(s.settings.telemetry.api_key.text == "phc_new");

        // Feedback only sends the sentiment and note, never the project key.
        let feedback = TelemetryFeedback {
            sentiment: Sentiment::Like,
            feature: None,
            note: "It helps".into(),
        };
        match telemetry::telemetry_feedback_command(
            &s.settings.host,
            0,
            "/api/telemetry/feedback".into(),
            &feedback,
        ) {
            NetCommand::HttpPost { id, path, body } => {
                assert_eq!(id, "settings:telemetry:0:feedback#h0");
                assert_eq!(path, "/api/telemetry/feedback");
                let body = body.unwrap();
                assert_eq!(body, json!({ "sentiment": "like", "note": "It helps" }));
                assert!(!body.to_string().contains("phc_"));
            }
            other => panic!("expected POST, got {other:?}"),
        }

        // Switching hosts resets the draft and saved key, and ignores the old host's reply.
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(!s.settings.telemetry.loaded);
        assert!(s.settings.telemetry.api_key.text.is_empty());
        assert!(s.settings.telemetry.saved.api_key.is_empty());
        assert!(!s.settings.telemetry.saving && !s.settings.telemetry.queued);
        s.settings_on_net_reply(
            "settings:telemetry:0:read#h1",
            true,
            Some(saved(true, "phc_old_host", "us")),
            None,
        );
        assert!(s.settings.telemetry.api_key.text.is_empty());

        // Reconnecting/auth reset clears secrets and pending work; nothing is resent.
        s.settings.telemetry.api_key = TextEdit::new("phc_secret");
        s.settings.telemetry.saved.api_key = "phc_secret".into();
        s.settings.telemetry.saving = true;
        s.settings_on_connected();
        assert!(s.settings.telemetry.api_key.text.is_empty());
        assert!(s.settings.telemetry.saved.api_key.is_empty());
        assert!(!s.settings.telemetry.saving && !s.settings.telemetry.queued);
        let old_epoch = s.settings.telemetry.epoch.wrapping_sub(1);
        s.settings_telemetry_on_reply(
            &format!("telemetry:{old_epoch}:read"),
            true,
            Some(saved(true, "phc_secret", "us")),
            None,
        );
        assert!(s.settings.telemetry.api_key.text.is_empty());

        // Leaving Settings drops a local draft's key as well, and an auth/disconnect reset
        // clears it even if the tab changed without `open_tab`.
        s.settings.telemetry.api_key = TextEdit::new("phc_local_secret");
        s.settings.telemetry.saved.api_key = "phc_local_secret".into();
        s.settings_on_leave();
        assert!(s.settings.telemetry.api_key.text.is_empty());
        assert!(s.settings.telemetry.saved.api_key.is_empty());
        s.settings.telemetry.api_key = TextEdit::new("phc_direct_secret");
        s.tab = Tab::Conversation;
        assert!(s.settings_left_behind());
        assert!(s.settings.telemetry.api_key.text.is_empty());
        s.settings.telemetry.api_key = TextEdit::new("phc_auth_secret");
        s.settings.telemetry.saved.api_key = "phc_auth_secret".into();
        s.mcp_on_disconnect();
        assert!(s.settings.telemetry.api_key.text.is_empty());
        assert!(s.settings.telemetry.saved.api_key.is_empty());
        assert!(!s.settings.telemetry.saved.enabled);
    }

    #[test]
    fn telemetry_feedback_tracks_accepted_and_off_without_dropping_errors() {
        use patterm_protocol::telemetry::Sentiment;
        let mut s = live_connected();
        s.tab = Tab::Settings;
        s.settings_select(SettingsSection::Telemetry);
        s.settings_on_net_reply(
            "settings:telemetry:0:read#h0",
            true,
            Some(json!({
                "enabled": true,
                "apiKey": "phc_saved",
                "host": "us",
                "epoch": "11111111-1111-4111-8111-111111111111"
            })),
            None,
        );
        s.settings.telemetry.note = TextEdit::new("Clear and useful");
        s.settings_send_telemetry_feedback(Sentiment::Like);
        assert!(s.settings.telemetry.sending_feedback);
        s.settings_send_telemetry_feedback(Sentiment::Dislike);
        assert!(s.settings.telemetry.sending_feedback);
        s.settings_on_net_reply(
            "settings:telemetry:0:feedback#h0",
            true,
            Some(json!({ "accepted": true })),
            None,
        );
        assert!(!s.settings.telemetry.sending_feedback);
        assert_eq!(
            s.settings.telemetry.feedback_status.as_deref(),
            Some("Sent.")
        );
        assert!(s.settings.telemetry.note.text.is_empty());

        s.settings.telemetry.note = TextEdit::new("Sent after opting out");
        s.settings_send_telemetry_feedback(Sentiment::Dislike);
        s.settings_on_net_reply(
            "settings:telemetry:0:feedback#h0",
            true,
            Some(json!({ "accepted": false })),
            None,
        );
        assert_eq!(
            s.settings.telemetry.feedback_status.as_deref(),
            Some("Telemetry is off.")
        );
        assert!(s.settings.telemetry.note.text.is_empty());

        s.settings.telemetry.note = TextEdit::new("Keep on failure");
        s.settings_send_telemetry_feedback(Sentiment::Like);
        s.settings_on_net_reply(
            "settings:telemetry:0:feedback#h0",
            false,
            None,
            Some("The note must be at most 2000 characters".into()),
        );
        assert!(!s.settings.telemetry.sending_feedback);
        assert_eq!(
            s.settings.telemetry.feedback_status.as_deref(),
            Some("The note must be at most 2000 characters")
        );
        assert_eq!(s.settings.telemetry.note.text, "Keep on failure");
    }

    #[test]
    fn usage_plan_settings_follow_the_host_and_save_only_pinned_drafts() {
        use patterm_protocol::usage::UsagePlanSettings;
        use super::usage::{usage_read_command, usage_save_command};

        let mut s = AppState::demo();
        s.conn = ConnState::Live;
        s.tab = Tab::Settings;
        s.settings.section = SettingsSection::Usage;
        s.settings.usage.reset();
        s.settings.error = None;

        // Local read: no ?host=, fenced to this host choice.
        match usage_read_command(&s.settings.host) {
            NetCommand::HttpGet { id, path } => {
                assert_eq!(id, "settings:usage_plans#h0");
                assert_eq!(path, "/api/settings/usage-plans");
            }
            other => panic!("expected GET, got {other:?}"),
        }
        s.settings_read_usage_plans();
        s.settings_on_net_reply(
            "settings:usage_plans#h0",
            true,
            Some(json!({
                "currency": "gbp",
                "usdRate": 0.764,
                "plans": { "claude": 90.0, "codex": null, "agy": 12.5 },
                "runawayAlerts": false
            })),
            None,
        );
        let u = &s.settings.usage;
        assert!(u.loaded && !u.runaway_alerts);
        assert_eq!((u.currency.text.as_str(), u.usd_rate.text.as_str()), ("GBP", "0.764"));
        assert_eq!(
            (u.claude.text.as_str(), u.codex.text.as_str(), u.agy.text.as_str()),
            ("90", "", "12.5")
        );
        let body = u.draft().expect("valid loaded draft");
        assert_eq!(body.currency, "GBP");
        assert_eq!(body.plans.claude, Some(90.0));
        assert_eq!(body.plans.agy, Some(12.5));
        match usage_save_command(
            &s.settings.host,
            "/api/settings/usage-plans".into(),
            &body,
        ) {
            NetCommand::HttpPut { id, path, body: Some(v) } => {
                assert_eq!(id, "settings:usage_plans_save#h0");
                assert_eq!(path, "/api/settings/usage-plans");
                assert_eq!(v["currency"], json!("GBP"));
                assert_eq!(v["plans"]["claude"], json!(90.0));
                assert_eq!(v["runawayAlerts"], json!(false));
            }
            other => panic!("expected PUT, got {other:?}"),
        }

        // A valid edit debounces and blurs flush; a newer edit while the save is
        // in flight waits for its reply and is then sent, never replayed on error.
        s.settings.usage.claude = TextEdit::new("95");
        s.settings_usage_edited_at(10.0);
        assert!(s.settings.usage.has_unsaved_edits());
        s.settings_usage_flush_typing();
        assert!(s.settings.usage.has_unsaved_edits(), "first save in flight");
        s.settings.usage.currency = TextEdit::new("eur");
        s.settings_usage_edited_at(11.0);
        assert_eq!(s.settings.usage.draft().unwrap().currency, "EUR");
        s.usage.loaded_days = Some(30);
        s.settings_on_net_reply(
            "settings:usage_plans_save#h0",
            true,
            Some(json!(UsagePlanSettings::default())),
            None,
        );
        assert_eq!(s.usage.loaded_days, None, "plan settings invalidate usage");
        assert_eq!(
            s.shell.feedback.as_ref().map(|(f, _)| matches!(f, crate::state::shell::Feedback::Saved)),
            Some(true)
        );
        assert!(s.settings.usage.has_unsaved_edits(), "newer draft waits");
        s.settings_usage_flush_typing();
        s.settings_on_net_reply(
            "settings:usage_plans_save#h0",
            false,
            None,
            Some("Invalid plan price".into()),
        );
        assert!(!s.settings.usage.has_unsaved_edits(), "failure is not retried");
        assert_eq!(s.settings.error.as_deref(), Some("Invalid plan price"));

        // A pending edit is dropped with the page on a host switch; stale replies
        // from the old host never land, and Usage follows the chosen peer.
        s.settings.error = None;
        s.settings.usage.claude = TextEdit::new("100");
        s.settings_usage_edited_at(12.0);
        let old_read = s.settings.host.fence("settings:usage_plans");
        s.settings_choose_host(Some("mac-studio".into()));
        assert_eq!(s.settings.section, SettingsSection::Usage);
        assert!(!s.settings.usage.loaded && !s.settings.usage.has_unsaved_edits());
        assert!(s.settings.usage.currency.text.is_empty());
        s.settings_on_net_reply(
            &old_read,
            true,
            Some(json!(UsagePlanSettings::default())),
            None,
        );
        assert!(!s.settings.usage.loaded, "old host's read is dropped");
        let remote_read = s.settings.host.fence("settings:usage_plans");
        assert_eq!(remote_read, "settings:usage_plans#h1");
        s.settings_on_net_reply(
            &remote_read,
            true,
            Some(json!({
                "currency": "EUR",
                "usdRate": 1.25,
                "plans": { "claude": 120.0, "codex": null, "agy": null },
                "runawayAlerts": true
            })),
            None,
        );
        assert_eq!(s.settings.usage.currency.text, "EUR");
        assert_eq!(s.settings.usage.usd_rate.text, "1.25");
        let pin = s.settings.host.pin();
        let path = s
            .host_write_path(
                HostList::Connected,
                &s.settings.host,
                &pin,
                "/api/settings/usage-plans",
            )
            .expect("connected peer write path");
        assert_eq!(path, "/api/settings/usage-plans?host=mac-studio");
        match usage_save_command(
            &s.settings.host,
            path,
            &s.settings.usage.draft().unwrap(),
        ) {
            NetCommand::HttpPut { id, path, .. } => {
                assert_eq!(id, "settings:usage_plans_save#h1");
                assert_eq!(path, "/api/settings/usage-plans?host=mac-studio");
            }
            other => panic!("expected paired PUT, got {other:?}"),
        }
        s.settings.usage.codex = TextEdit::new("200");
        s.settings_usage_edited_at(13.0);
        s.settings_usage_flush_typing();
        let old_save = s.settings.host.fence("settings:usage_plans_save");
        s.settings_choose_host(None);
        assert!(!s.settings.usage.loaded && !s.settings.usage.has_unsaved_edits());
        s.settings_on_net_reply(
            &old_save,
            true,
            Some(json!(UsagePlanSettings::default())),
            None,
        );
        assert!(!s.settings.usage.has_unsaved_edits(), "old host save dropped");

        // An offline paired host refuses the alert toggle without falling back
        // here; a reconnect resets drafts and drops the old read.
        s.settings_choose_host(Some("travel-laptop".into()));
        let off_read = s.settings.host.fence("settings:usage_plans");
        s.settings_on_net_reply(
            &off_read,
            true,
            Some(json!(UsagePlanSettings::default())),
            None,
        );
        let before = s.settings.usage.runaway_alerts;
        s.settings_usage_toggle_alerts();
        assert_eq!(s.settings.usage.runaway_alerts, before);
        let error = s.settings.error.as_deref().unwrap_or_default();
        assert!(error.contains("travel-laptop isn't connected"), "{error}");

        s.settings.error = None;
        s.settings.usage.claude = TextEdit::new("130");
        s.settings_usage_edited_at(30.0);
        s.settings_on_connected();
        assert!(!s.settings.usage.loaded && !s.settings.usage.has_unsaved_edits());
        assert_eq!(s.settings.host.selected(), Some("travel-laptop"));
        s.settings_on_net_reply(
            "settings:usage_plans#h3",
            true,
            Some(json!(UsagePlanSettings::default())),
            None,
        );
        assert!(!s.settings.usage.loaded, "reply from before reconnect dropped");

        // Draft guards match the protocol: currency uppercased/trimmed, prices
        // empty or 0..=100000, rate positive.
        let mut u = usage::UsagePlanUiState::default();
        let defaults = UsagePlanSettings::default();
        u.loaded_from(&defaults);
        u.currency = TextEdit::new(" eur ");
        u.claude = TextEdit::new("");
        u.usd_rate = TextEdit::new("1.1");
        let draft = u.draft().expect("valid partial plans");
        assert_eq!(draft.currency, "EUR");
        assert_eq!(draft.plans.claude, None);
        u.claude = TextEdit::new("100001");
        assert!(u.draft().is_none());
        u.claude = TextEdit::new("90");
        u.usd_rate = TextEdit::new("0");
        assert!(u.draft().is_none());
        u.usd_rate = TextEdit::new("1.1");
        u.currency = TextEdit::new("EU");
        assert!(u.draft().is_none());
    }

    #[test]
    fn hosts_access_commands_and_workflows_are_fenced_pinned_and_reset() {
        use crate::state::settings::access::{self, AccessOp};

        match access::rename_command("settings:access:1#h0".into(), "desk") {
            NetCommand::HttpPut { id, path, body } => {
                assert_eq!(id, "settings:access:1#h0");
                assert_eq!(path, "/api/hosts/name");
                assert_eq!(body, Some(json!({ "name": "desk" })));
            }
            other => panic!("expected PUT, got {other:?}"),
        }
        match access::pair_command("id".into(), "https://other.ts.net", "ABCD-EFGH") {
            NetCommand::HttpPost { path, body, .. } => {
                assert_eq!(path, "/api/hosts/pair");
                assert_eq!(body, Some(json!({ "url": "https://other.ts.net", "code": "ABCD-EFGH" })));
            }
            other => panic!("expected pair POST, got {other:?}"),
        }
        match access::create_code_command("id".into()) {
            NetCommand::HttpPost { path, body, .. } => {
                assert_eq!(path, "/api/hosts/pairing-code");
                assert_eq!(body, None);
            }
            other => panic!("expected code POST, got {other:?}"),
        }
        match access::cancel_code_command("id".into()) {
            NetCommand::HttpDelete { path, .. } => assert_eq!(path, "/api/hosts/pairing-code"),
            other => panic!("expected code DELETE, got {other:?}"),
        }
        match access::load_session_command("id".into()) {
            NetCommand::HttpGet { path, .. } => assert_eq!(path, "/api/session"),
            other => panic!("expected session GET, got {other:?}"),
        }
        match access::load_remote_command("id".into()) {
            NetCommand::HttpGet { path, .. } => assert_eq!(path, "/api/access/remote"),
            other => panic!("expected remote GET, got {other:?}"),
        }

        let mut s = live_connected();
        let demo = AppState::demo();
        s.settings = demo.settings;
        s.tab = Tab::Settings;
        s.settings.section = SettingsSection::Hosts;
        s.settings.access.host_name = TextEdit::new("desk");
        s.access_save_name();
        assert_eq!(s.settings.access.pending.len(), 1);
        let (seq, pending) = s.settings.access.pending.iter().next().unwrap();
        assert!(matches!(pending.op, AccessOp::RenameHost));
        assert!(pending.pin.host.is_none());
        let first_id = s.settings.host.fence(&format!("settings:access:{seq}"));

        // A host switch drops the pending edit and its late rename reply.
        let mut renamed = s.settings.hosts.clone().unwrap();
        renamed.identity.name = "desk".into();
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(s.settings.access.pending.is_empty());
        assert!(s.settings.access.host_name.text.is_empty());
        s.settings_on_net_reply(&first_id, true, Some(serde_json::to_value(&renamed).unwrap()), None);
        assert_eq!(s.settings.hosts.as_ref().unwrap().identity.name, "workstation");

        // A fresh edit on this host applies by host_id, then a failed edit stays typed.
        s.settings_choose_host(None);
        s.settings.access.host_name = TextEdit::new("desk");
        s.access_save_name();
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let id = s.settings.host.fence(&format!("settings:access:{seq}"));
        s.settings_on_net_reply(&id, true, Some(serde_json::to_value(&renamed).unwrap()), None);
        assert!(s.settings.access.pending.is_empty());
        assert_eq!(s.settings.hosts.as_ref().unwrap().identity.name, "desk");
        assert_eq!(s.settings.access.host_name.text, "desk");

        s.settings.access.host_name = TextEdit::new("Bad Name");
        s.access_save_name();
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let id = s.settings.host.fence(&format!("settings:access:{seq}"));
        s.settings_on_net_reply(&id, false, None, Some("Host names use 1–32 lowercase letters".into()));
        assert!(s.settings.access.host_name_error.as_deref().unwrap().contains("Host names"));
        assert_eq!(s.settings.access.host_name.text, "Bad Name");

        // An offline app never queues a write, and auth/disconnect clears every typed secret.
        s.conn = ConnState::Disconnected;
        s.settings.access.host_name = TextEdit::new("another");
        s.access_save_name();
        assert!(s.settings.access.pending.is_empty());
        assert!(s.settings.access.host_name_error.is_some());
        s.settings.access.editing_password = true;
        s.settings.access.current_password = TextEdit::new("secret-current");
        s.settings.access.new_password = TextEdit::new("secret-new");
        s.settings.access.pair_url = TextEdit::new("https://secret.example");
        s.mcp_on_disconnect();
        assert!(s.settings.remote.is_none());
        assert!(s.settings.access.host_name.text.is_empty());
        assert!(!s.settings.access.editing_password);
        assert!(s.settings.access.current_password.text.is_empty());
        assert!(s.settings.access.new_password.text.is_empty());
        assert!(s.settings.access.pair_url.text.is_empty());

        // The same stale reply cannot revive the edit in a live connection.
        s.conn = ConnState::Live;
        let mut stale = renamed.clone();
        stale.identity.name = "stale".into();
        s.settings_on_net_reply(&id, true, Some(serde_json::to_value(&stale).unwrap()), None);
        assert_eq!(s.settings.hosts.as_ref().unwrap().identity.name, "desk");
        assert!(s.settings.access.host_name.text.is_empty());
    }

    #[test]
    fn hosts_pairing_code_pair_and_local_assistant_are_fenced() {
        use crate::state::settings::access;
        use patterm_protocol::hosts::{PeerDirection, PeerLinkState, PeerLinkStatus, PeerHost};
        let mut s = live_connected();
        let demo = AppState::demo();
        s.settings = demo.settings;
        s.tab = Tab::Settings;
        s.settings.section = SettingsSection::Hosts;

        s.access_show_pairing_code();
        assert!(s.settings.access.code_pending);
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let id = s.settings.host.fence(&format!("settings:access:{seq}"));
        let expires = jiff::Timestamp::now().as_millisecond() + 600_000;
        let expires_at = jiff::Timestamp::from_millisecond(expires).unwrap().to_string();
        s.settings_on_net_reply(
            &id,
            true,
            Some(json!({ "code": "WXYZ-2345", "expires_at": expires_at })),
            None,
        );
        assert!(!s.settings.access.code_pending);
        assert!(s.settings.access.pending.is_empty());
        let code = s.settings.access.code.clone().expect("pairing code");
        assert_eq!(code.code, "WXYZ-2345");
        assert!(access::minutes_left(&code, code.expires_ms) >= 1);
        assert_eq!(access::minutes_left(&code, code.expires_ms + 10), 1);
        s.access_hide_code();
        assert!(s.settings.access.code.is_none());
        assert!(s.settings.access.pending.is_empty());

        // Pair failure stays in the form and can be retried; a later success closes it.
        s.access_open_pairing();
        s.settings.access.pair_url = TextEdit::new("https://other.ts.net");
        s.settings.access.pair_code = TextEdit::new("ABCD-EFGH");
        s.access_pair();
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let first = s.settings.host.fence(&format!("settings:access:{seq}"));
        s.settings_on_net_reply(&first, false, None, Some("The pairing code is incorrect.".into()));
        assert_eq!(s.settings.access.pair_error.as_deref(), Some("The pairing code is incorrect."));
        assert!(s.settings.access.pairing_open);
        assert!(s.settings.access.pending.is_empty());

        s.settings.access.code = Some(access::PairingCodeState {
            code: "ABCD-EFGH".into(),
            expires_at: expires_at.clone(),
            expires_ms: expires,
        });
        s.settings.access.pair_error = None;
        s.settings.access.pair_url = TextEdit::new("https://other.ts.net");
        s.settings.access.pair_code = TextEdit::new("ABCD-EFGH");
        s.access_pair();
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let second = s.settings.host.fence(&format!("settings:access:{seq}"));
        let mut paired = s.settings.hosts.clone().unwrap();
        paired.peers.push(PeerHost {
            host_id: "host_new".into(),
            name: "new-box".into(),
            direction: PeerDirection::Outbound,
            url: Some("https://other.ts.net".into()),
            grant_id: None,
            show_agents: true,
            created_at: "2026-12-16T00:00:00Z".into(),
            last_connected_at: None,
            last_error: None,
            link: PeerLinkStatus { state: PeerLinkState::Connecting, error: None, since: "2026-12-16T00:00:00Z".into() },
            projects: Vec::new(),
        });
        s.settings_on_net_reply(&second, true, Some(serde_json::to_value(&paired).unwrap()), None);
        assert!(!s.settings.access.pairing_pending && !s.settings.access.pairing_open);
        assert!(s.settings.access.pair_url.text.is_empty() && s.settings.access.pair_code.text.is_empty());
        assert!(s.settings.access.pair_error.is_none() && s.settings.access.pending.is_empty());
        assert!(s.settings.access.code.is_none(), "a new paired host hides the code");
        assert!(s.settings.hosts.as_ref().unwrap().peers.iter().any(|peer| peer.host_id == "host_new"));

        // Local assistant optimistically saves the full bot list and reverts on failure.
        let assistant = |s: &AppState| {
            s.settings.bots.iter().find(|bot| bot.id == ASSISTANT_BOT_ID).unwrap().enabled
        };
        let before = assistant(&s);
        s.access_toggle_local_assistant();
        assert_eq!(assistant(&s), !before);
        assert!(s.settings.access.assistant_pending);
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let id = s.settings.host.fence(&format!("settings:access:{seq}"));
        s.settings_on_net_reply(&id, false, None, Some("Revision conflict".into()));
        assert_eq!(assistant(&s), before);
        assert_eq!(s.settings.access.assistant_error.as_deref(), Some("Revision conflict"));
        assert!(!s.settings.access.assistant_pending && s.settings.access.pending.is_empty());

        s.access_toggle_local_assistant();
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let id = s.settings.host.fence(&format!("settings:access:{seq}"));
        let saved = json!({
            "bots": s.settings.bots,
            "userName": null,
            "revision": "rev2",
        });
        s.settings_on_net_reply(&id, true, Some(saved), None);
        assert_eq!(s.settings.bots_revision.as_deref(), Some("rev2"));
        assert_eq!(assistant(&s), !before);
        assert!(!s.settings.access.assistant_pending && s.settings.access.assistant_error.is_none());

        // Switching host forgets a pending assistant save and ignores its late reply.
        s.access_toggle_local_assistant();
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let late = s.settings.host.fence(&format!("settings:access:{seq}"));
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(s.settings.access.pending.is_empty() && !s.settings.access.assistant_pending);
        assert!(s.settings.bots.is_empty(), "local bots cleared on host switch");
        s.settings_on_net_reply(&late, true, Some(json!({ "bots": [], "userName": null, "revision": "old" })), None);
        assert!(s.settings.bots.is_empty());
        assert_ne!(s.settings.bots_revision.as_deref(), Some("old"));
    }

    #[test]
    fn remote_access_draft_apply_password_and_signout_are_pinned() {
        use crate::state::settings::access::{
            self, AccessOp, RemoteDraft, SessionState, draft_changed, leaves_host,
        };
        use patterm_protocol::remote::RemoteAccess;
        use patterm_protocol::session::PasswordChange;

        let mut s = live_connected();
        let demo = AppState::demo();
        s.settings = demo.settings;
        s.tab = Tab::Settings;
        s.settings.section = SettingsSection::RemoteAccess;
        let original = s.settings.remote.clone().unwrap();
        assert!(!draft_changed(&original, &RemoteDraft::from_view(&original)));
        assert_eq!(s.settings.access.session.as_ref().unwrap().password_set, true);
        assert_eq!(s.settings.access.nav_hint(Some(&original)), Some("Tailscale"));

        let tailscale = RemoteDraft {
            mode: patterm_protocol::remote::RemoteAccessMode::Tailscale,
            bind: None,
            owner_login: None,
        };
        assert!(leaves_host("desk.example", &tailscale) && !leaves_host("box.ts.net", &tailscale));

        // Draft changes and network applicability follow the server view and session.
        let view = s.settings.remote.clone().unwrap();
        s.access_set_remote_mode(patterm_protocol::remote::RemoteAccessMode::Network);
        let draft = &s.settings.access.draft;
        assert!(draft_changed(&view, draft));
        assert!(!draft_changed(&view, &RemoteDraft::from_view(&view)));
        assert_eq!(draft.mode, patterm_protocol::remote::RemoteAccessMode::Network);
        assert!(!s.settings.access.remote_applicable(Some(&view)));
        s.access_pick_remote_bind("192.0.2.1");
        assert!(s.settings.access.draft.bind.is_none(), "unknown address ignored");
        s.access_pick_remote_bind("100.64.0.7");
        assert_eq!(s.settings.access.draft.bind.as_deref(), Some("100.64.0.7"));
        assert!(s.settings.access.remote_applicable(Some(&view)));
        s.settings.access.session.as_mut().unwrap().password_set = false;
        assert!(!s.settings.access.remote_applicable(Some(&view)), "network needs a password");
        s.settings.access.session.as_mut().unwrap().password_set = true;
        let with_bind = s.settings.access.draft.clone();
        assert!(leaves_host("192.0.2.4", &with_bind));
        assert!(!leaves_host("100.64.0.7", &with_bind));
        let mut other_net = with_bind;
        other_net.bind = Some("192.0.2.4".into());
        assert!(leaves_host("192.0.2.5", &other_net));

        // Apply failure keeps the draft; success resets it and shows the restart notice.
        s.access_apply_remote();
        assert!(s.settings.access.applying_remote);
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let first = s.settings.host.fence(&format!("settings:access:{seq}"));
        s.settings_on_net_reply(&first, false, None, Some("Choose one of this machine's addresses".into()));
        assert_eq!(s.settings.access.remote_error.as_deref(), Some("Choose one of this machine's addresses"));
        assert!(!s.settings.access.applying_remote && s.settings.access.pending.is_empty());
        assert_eq!(s.settings.access.draft.bind.as_deref(), Some("100.64.0.7"));

        s.access_apply_remote();
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let second = s.settings.host.fence(&format!("settings:access:{seq}"));
        let mut saved_view = view.clone();
        saved_view.saved = Some(RemoteAccess {
            mode: patterm_protocol::remote::RemoteAccessMode::Network,
            bind: Some("100.64.0.7".into()),
            owner_login: None,
        });
        let mut saved_json = serde_json::to_value(&saved_view).unwrap();
        saved_json["restarting"] = json!(true);
        s.settings_on_net_reply(&second, true, Some(saved_json), None);
        assert!(s.settings.access.applying_remote == false && s.settings.access.pending.is_empty());
        assert!(s.settings.access.remote_error.is_none());
        assert!(s.settings.access.remote_notice.as_deref().unwrap().contains("Restarting"));
        assert_eq!(s.settings.access.draft.mode, patterm_protocol::remote::RemoteAccessMode::Network);
        assert_eq!(s.settings.remote.as_ref().unwrap().saved.as_ref().unwrap().bind.as_deref(), Some("100.64.0.7"));

        // A background remote refresh keeps a dirty mode draft.
        s.access_set_remote_mode(patterm_protocol::remote::RemoteAccessMode::Local);
        s.access_reload_remote();
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let refresh = s.settings.host.fence(&format!("settings:access:{seq}"));
        s.settings_on_net_reply(&refresh, true, Some(serde_json::to_value(&view).unwrap()), None);
        assert_eq!(s.settings.access.draft.mode, patterm_protocol::remote::RemoteAccessMode::Local);

        // A host switch clears pending apply and remote editor state.
        s.access_apply_remote();
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let stale = s.settings.host.fence(&format!("settings:access:{seq}"));
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(s.settings.access.pending.is_empty() && !s.settings.access.applying_remote);
        assert!(s.settings.access.session.is_none() && s.settings.access.remote_notice.is_none());
        assert!(s.settings.remote.is_none(), "a host switch drops the local access view");
        let mut late_view = view.clone();
        late_view.saved = Some(RemoteAccess {
            mode: patterm_protocol::remote::RemoteAccessMode::Local,
            bind: None,
            owner_login: None,
        });
        s.settings_on_net_reply(&stale, true, Some(serde_json::to_value(&late_view).unwrap()), None);
        assert!(s.settings.remote.is_none());
        s.settings_choose_host(None);
        s.settings.remote = Some(view.clone());
        s.settings.access.session = Some(SessionState { password_set: true, signed_in: true, tailnet: true });

        // Password mismatch is caught locally; the request id never carries a secret.
        match access::change_password_command(
            "settings:access:9#h0".into(),
            &PasswordChange { current: Some("old-secret".into()), password: None },
        ) {
            NetCommand::HttpPost { path, body, .. } => {
                assert_eq!(path, "/api/access/password");
                assert_eq!(body, Some(json!({ "current": "old-secret", "password": null })));
            }
            other => panic!("expected password POST, got {other:?}"),
        }
        s.access_start_password_edit();
        s.settings.access.new_password = TextEdit::new("first-password");
        s.settings.access.repeat_password = TextEdit::new("second-password");
        s.access_save_password();
        assert_eq!(s.settings.access.password_error.as_deref(), Some("The new passwords are different"));
        assert!(s.settings.access.pending.is_empty());

        s.settings.access.current_password = TextEdit::new("old-secret");
        s.settings.access.repeat_password = TextEdit::new("first-password");
        s.access_save_password();
        assert!(s.settings.access.password_pending);
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let id = s.settings.host.fence(&format!("settings:access:{seq}"));
        assert!(!id.contains("old-secret") && !id.contains("first-password"));
        let pending = &s.settings.access.pending[&seq];
        assert_eq!(pending.op, AccessOp::ChangePassword);
        assert!(pending.pin.host.is_none());
        s.settings_on_net_reply(&id, false, None, Some("The current password is wrong".into()));
        assert_eq!(s.settings.access.password_error.as_deref(), Some("The current password is wrong"));
        assert!(s.settings.access.editing_password && !s.settings.access.password_pending);
        assert_eq!(s.settings.access.current_password.text, "old-secret");

        s.access_save_password();
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let id = s.settings.host.fence(&format!("settings:access:{seq}"));
        s.settings_on_net_reply(&id, true, Some(json!({ "password_set": true })), None);
        assert!(!s.settings.access.editing_password && s.settings.access.password_error.is_none());
        assert!(s.settings.access.current_password.text.is_empty());
        assert!(s.settings.access.new_password.text.is_empty());
        assert!(s.settings.access.repeat_password.text.is_empty());
        assert!(s.settings.access.password_set());
        assert!(s.settings.remote.as_ref().unwrap().password_set);
        let seq = *s.settings.access.pending.keys().next().unwrap();
        assert!(matches!(s.settings.access.pending[&seq].op, AccessOp::LoadSession));
        let id = s.settings.host.fence(&format!("settings:access:{seq}"));
        s.settings_on_net_reply(&id, true, Some(json!({ "password_set": true, "signed_in": true, "tailnet": true })), None);
        assert!(s.settings.access.pending.is_empty());

        // Removing needs the current password and signs out the browser.
        s.access_start_password_remove();
        s.settings.access.current_password = TextEdit::new("first-password");
        s.access_save_password();
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let id = s.settings.host.fence(&format!("settings:access:{seq}"));
        let body = match access::change_password_command("id".into(), &PasswordChange {
            current: Some("first-password".into()),
            password: None,
        }) {
            NetCommand::HttpPost { body, .. } => body,
            other => panic!("expected password POST, got {other:?}"),
        };
        assert_eq!(body, Some(json!({ "current": "first-password", "password": null })));
        s.settings_on_net_reply(&id, true, Some(json!({ "password_set": false })), None);
        assert!(!s.settings.access.password_set());
        assert!(!s.settings.remote.as_ref().unwrap().password_set);
        assert!(s.settings.access.current_password.text.is_empty());

        // Switching host or leaving while editing clears typed secrets and pending replies.
        s.access_start_password_edit();
        s.settings.access.new_password = TextEdit::new("typed-secret");
        s.access_save_password();
        assert!(!s.settings.access.pending.is_empty());
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(s.settings.access.pending.is_empty());
        assert!(s.settings.access.new_password.text.is_empty() && !s.settings.access.editing_password);

        // Signing out clears every secret/editor and returns to the sign-in gate.
        s.settings_choose_host(None);
        s.settings.access.session = Some(SessionState { password_set: true, signed_in: true, tailnet: true });
        s.access_start_password_edit();
        s.settings.access.new_password = TextEdit::new("another-secret");
        s.access_sign_out();
        assert!(s.settings.access.signing_out);
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let id = s.settings.host.fence(&format!("settings:access:{seq}"));
        s.settings_on_net_reply(&id, true, Some(json!({ "signed_in": false })), None);
        assert!(s.show_sign_in() && s.conn == ConnState::AuthRequired);
        assert!(s.settings.access.session.is_none() && s.settings.remote.is_none());
        assert!(!s.settings.access.editing_password);
        assert!(s.settings.access.new_password.text.is_empty());
        assert!(s.settings.access.pending.is_empty());
        assert!(!s.settings.loaded);
    }

    #[test]
    fn remote_access_loads_are_fenced_and_dirty_drafts_survive_background_refresh() {
        use crate::state::settings::access::{AccessOp, RemoteDraft};
        use patterm_protocol::remote::{RemoteAccess, RemoteAccessMode};
        let mut s = live_connected();
        let demo = AppState::demo();
        s.settings = demo.settings;
        s.settings.loaded = false;
        s.tab = Tab::Conversation;
        s.open_settings(SettingsSection::RemoteAccess);
        let ops: Vec<AccessOp> = s.settings.access.pending.values().map(|p| p.op.clone()).collect();
        assert_eq!(ops.iter().filter(|op| matches!(op, AccessOp::LoadSession)).count(), 1);
        assert_eq!(ops.iter().filter(|op| matches!(op, AccessOp::LoadRemote { .. })).count(), 1);
        assert_eq!(ops.len(), 2);

        let mut view = s.settings.remote.clone().unwrap();
        view.saved = Some(RemoteAccess {
            mode: RemoteAccessMode::Local,
            bind: None,
            owner_login: None,
        });
        let seq = *s
            .settings
            .access
            .pending
            .iter()
            .find_map(|(seq, pending)| matches!(pending.op, AccessOp::LoadRemote { .. }).then_some(seq))
            .unwrap();
        let remote_id = s.settings.host.fence(&format!("settings:access:{seq}"));
        let seq = *s
            .settings
            .access
            .pending
            .iter()
            .find_map(|(seq, pending)| matches!(pending.op, AccessOp::LoadSession).then_some(seq))
            .unwrap();
        let session_id = s.settings.host.fence(&format!("settings:access:{seq}"));

        s.settings_on_net_reply(&remote_id, true, Some(serde_json::to_value(&view).unwrap()), None);
        assert_eq!(s.settings.access.draft.mode, RemoteAccessMode::Local);
        assert!(s.settings.access.session.is_none());

        // A host switch (or leaving Settings) drops the session load so no first-session
        // password state can paint a later page.
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(s.settings.access.pending.is_empty());
        s.tab = Tab::Conversation;
        s.settings_left_behind();
        s.settings_on_net_reply(&session_id, true, Some(json!({ "password_set": true, "signed_in": true, "tailnet": true })), None);
        assert!(s.settings.access.session.is_none());

        // Settle the initial reads on entering Remote access.
        s.open_settings(SettingsSection::RemoteAccess);
        let pending: Vec<(u64, AccessOp)> = s
            .settings
            .access
            .pending
            .iter()
            .map(|(seq, pending)| (*seq, pending.op.clone()))
            .collect();
        assert_eq!(pending.len(), 2);
        for (seq, op) in pending {
            let id = s.settings.host.fence(&format!("settings:access:{seq}"));
            let result = match op {
                AccessOp::LoadRemote { .. } => serde_json::to_value(&view).unwrap(),
                AccessOp::LoadSession => json!({ "password_set": true, "signed_in": true, "tailnet": true }),
                other => panic!("unexpected access load {other:?}"),
            };
            s.settings_on_net_reply(&id, true, Some(result), None);
        }
        assert_eq!(s.settings.access.draft.mode, RemoteAccessMode::Local);
        assert!(s.settings.access.session.is_some());

        // Background remote refresh keeps a dirty draft; a clean draft follows the server.
        s.settings.access.draft = RemoteDraft {
            mode: RemoteAccessMode::Network,
            bind: Some("100.64.0.7".into()),
            owner_login: None,
        };
        s.access_reload_remote();
        let seq = *s.settings.access.pending.keys().next().unwrap();
        let id = s.settings.host.fence(&format!("settings:access:{seq}"));
        s.settings_on_net_reply(&id, true, Some(serde_json::to_value(&view).unwrap()), None);
        assert_eq!(s.settings.access.draft.mode, RemoteAccessMode::Network);
        assert_eq!(s.settings.access.draft.bind.as_deref(), Some("100.64.0.7"));

        // Leaving Settings clears typed passwords and the dirty draft/reset state.
        s.settings.access.session = Some(crate::state::settings::access::SessionState {
            password_set: true,
            signed_in: true,
            tailnet: true,
        });
        s.access_start_password_edit();
        s.settings.access.current_password = TextEdit::new("secret");
        s.settings.access.new_password = TextEdit::new("newsecret");
        s.tab = Tab::Conversation;
        assert!(s.settings_left_behind());
        assert!(s.settings.access.current_password.text.is_empty());
        assert!(s.settings.access.new_password.text.is_empty());
        assert!(s.settings.access.draft == s.settings.access.baseline);
        assert!(s.settings.access.pending.is_empty());
    }

    #[test]
    fn bots_editor_validates_every_field_offline_and_queues_no_secret() {
        let mut s = AppState::demo();
        s.open_settings(SettingsSection::Bots);
        assert_eq!(s.settings.section, SettingsSection::Bots);

        // Add bot dialog: name/harness validation, default profile, all fields.
        s.settings_add_bot();
        assert!(s.settings.bots_ui.add.is_some());
        s.settings_bot_create();
        assert_eq!(
            s.settings.bots_ui.add.as_ref().unwrap().error.as_deref(),
            Some("Give the bot a name.")
        );
        s.settings.bots_ui.add.as_mut().unwrap().name = TextEdit::new("Scout");
        s.settings_bot_create();
        assert_eq!(
            s.settings.bots_ui.add.as_ref().unwrap().error.as_deref(),
            Some("A bot named 'Scout' already exists.")
        );
        s.settings.bots_ui.add.as_mut().unwrap().name = TextEdit::new("Nova");
        s.settings_add_bot_choose_harness(HarnessId::Claude);
        s.settings_bot_create();
        assert!(s.settings.bots_ui.add.is_none());
        assert_eq!(s.settings.bots.len(), 4);
        let nova = s.settings.bots.last().unwrap().clone();
        assert!(nova.id.starts_with("bot_"));
        assert_eq!(nova.name, "Nova");
        assert_eq!(nova.harness, HarnessId::Claude);
        assert_eq!(nova.model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(nova.reasoning.as_deref(), Some("high"));
        assert_eq!(nova.purview, BotPurview::None);
        assert!(nova.enabled && nova.memory);
        assert_eq!(nova.memory_budget_tokens, 4000);
        assert!(!nova.voice.enabled && nova.voice.voice.is_none());
        assert_eq!(nova.voice.profile, Default::default());
        assert_eq!(nova.voice.acknowledgements, Default::default());
        assert!(!nova.discord.enabled && nova.discord.allowed_user_ids.is_empty());
        assert!(!nova.digests && !nova.focus && !nova.requests && !nova.pinned);
        assert_eq!(s.settings.bot_editor.as_ref().unwrap().bot_id, nova.id);

        // Profile: name/about/pin validation and save.
        s.settings.bot_editor.as_mut().unwrap().name = TextEdit::new("   ");
        s.settings_bot_save_name();
        assert_eq!(
            s.settings.bot_editor.as_ref().unwrap().name_error.as_deref(),
            Some("Give the bot a name.")
        );
        s.settings.bot_editor.as_mut().unwrap().name = TextEdit::new("Nova Prime");
        s.settings_bot_save_name();
        assert!(s.settings.bot_editor.as_ref().unwrap().name_error.is_none());
        let id = nova.id.clone();
        assert_eq!(s.settings.bots.iter().find(|b| b.id == id).unwrap().name, "Nova Prime");
        s.settings.bot_editor.as_mut().unwrap().about = TextEdit::new("Looks after deploys.");
        s.settings_bot_save_about();
        assert_eq!(
            s.settings.bots.iter().find(|b| b.id == id).unwrap().instructions,
            "Looks after deploys."
        );
        s.settings_bot_toggle_pinned(&id);
        assert!(s.settings.bots.iter().find(|b| b.id == id).unwrap().pinned);

        // Avatar: kinds, palette emoji, custom emoji validation, picture and look.
        s.settings_bot_choose_avatar_kind(BotAvatarKind::Emoji);
        let bot = |s: &AppState| s.settings.bots.iter().find(|b| b.id == id).unwrap().clone();
        assert_eq!(bot(&s).avatar.kind, BotAvatarKind::Emoji);
        assert_eq!(bot(&s).avatar.emoji.as_deref(), Some("🦊"));
        s.settings_bot_pick_avatar_emoji("🦉");
        assert_eq!(bot(&s).avatar.emoji.as_deref(), Some("🦉"));
        s.settings.bot_editor.as_mut().unwrap().custom_emoji = TextEdit::new("not emoji");
        s.settings_bot_custom_emoji_changed();
        assert_eq!(bot(&s).avatar.emoji.as_deref(), Some("🦉"));
        s.settings.bot_editor.as_mut().unwrap().custom_emoji = TextEdit::new("👩‍👩‍👧‍👦");
        s.settings_bot_custom_emoji_changed();
        assert_eq!(bot(&s).avatar.emoji.as_deref(), Some("👩‍👩‍👧‍👦"));
        s.settings_bot_choose_avatar_kind(BotAvatarKind::Picture);
        assert_eq!(
            bot(&s).avatar.kind,
            BotAvatarKind::Emoji,
            "choosing Picture without a picture waits to save"
        );
        let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";
        s.settings_bot_set_picture(Some("not-an-image".into()));
        assert!(s.settings.bot_editor.as_ref().unwrap().avatar_error.is_some());
        s.settings_bot_set_picture(Some(png.into()));
        assert_eq!(bot(&s).avatar.kind, BotAvatarKind::Picture);
        assert_eq!(bot(&s).avatar.picture.as_deref(), Some(png));
        assert!(s.settings.bot_editor.as_ref().unwrap().avatar_error.is_none());
        s.settings_bot_choose_avatar_kind(BotAvatarKind::Face);
        assert_eq!(bot(&s).avatar.kind, BotAvatarKind::Face);
        s.settings_bot_update_look(|look| look.color = patterm_protocol::harnesses::FaceColor::Violet);
        assert_eq!(
            bot(&s).avatar.look.color,
            patterm_protocol::harnesses::FaceColor::Violet
        );
        s.settings_bot_set_avatar_part(super::bots::FacePart::Hat);
        assert_eq!(
            s.settings.bot_editor.as_ref().unwrap().avatar_part,
            super::bots::FacePart::Hat
        );
        s.settings_bot_choose_avatar_kind(BotAvatarKind::Mark);
        assert_eq!(bot(&s).avatar.kind, BotAvatarKind::Mark);

        // Model: harness, catalog choice, custom ID, reasoning, speed and profile copy.
        s.settings_bot_choose_harness(HarnessId::Codex);
        assert_eq!(bot(&s).harness, HarnessId::Codex);
        assert_eq!(bot(&s).model, None);
        assert_eq!(bot(&s).reasoning, None);
        assert_eq!(
            s.settings.bots_ui.restarts.get(&id).map(|r| r.need),
            Some(super::bots::RestartNeed::Harness)
        );
        s.settings_bot_restart_now(&id, false);
        assert!(
            s.settings.bots_ui.restart(&id).is_none(),
            "the offline demo dismisses a restart without a live process"
        );
        s.settings_bot_dismiss_restart(&id);
        s.settings_bot_choose_model("gpt-5.4");
        assert_eq!(bot(&s).model.as_deref(), Some("gpt-5.4"));
        s.settings_bot_choose_reasoning("low");
        assert_eq!(bot(&s).reasoning.as_deref(), Some("low"));
        s.settings_bot_choose_speed("priority");
        assert_eq!(bot(&s).service_tier.as_deref(), Some("priority"));
        s.settings_bot_choose_model(super::bots::CUSTOM_MODEL);
        assert_eq!(
            s.settings.bot_editor.as_ref().unwrap().model_error.as_deref(),
            Some("Enter a custom model ID.")
        );
        assert_eq!(bot(&s).model.as_deref(), Some("gpt-5.4"));
        s.settings.bot_editor.as_mut().unwrap().model.custom_model = TextEdit::new("my-model");
        s.settings_bot_save_custom_model();
        assert_eq!(bot(&s).model.as_deref(), Some("my-model"));
        s.settings_bot_choose_model(super::bots::DEFAULT_MODEL);
        assert_eq!(bot(&s).model, None);
        assert_eq!(bot(&s).reasoning, None);
        s.settings_bot_copy_profile("preset_opus_high");
        assert_eq!(bot(&s).harness, HarnessId::Claude);
        assert_eq!(bot(&s).model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(bot(&s).reasoning.as_deref(), Some("high"));
        assert_eq!(bot(&s).service_tier, None);

        // Projects: named selection waits for one project, then saves.
        s.settings_bot_choose_purview(super::bots::BotPurviewDraft::Named);
        assert_eq!(bot(&s).purview, BotPurview::None);
        s.settings_bot_toggle_project("proj_patterm", true);
        assert_eq!(
            bot(&s).purview,
            BotPurview::Projects {
                project_ids: vec!["proj_patterm".into()]
            }
        );
        s.settings_bot_toggle_project("proj_rune", true);
        s.settings_bot_toggle_project("proj_patterm", false);
        assert_eq!(
            bot(&s).purview,
            BotPurview::Projects {
                project_ids: vec!["proj_rune".into()]
            }
        );
        s.settings_bot_choose_purview(super::bots::BotPurviewDraft::All);
        assert_eq!(bot(&s).purview, BotPurview::All);
        s.settings_bot_choose_purview(super::bots::BotPurviewDraft::Named);
        assert_eq!(
            bot(&s).purview,
            BotPurview::Projects {
                project_ids: vec!["proj_rune".into()]
            },
            "previous named choices return when Chosen is picked again"
        );
        s.settings_bot_choose_purview(super::bots::BotPurviewDraft::None);
        assert_eq!(bot(&s).purview, BotPurview::None);

        // Behaviour and voice.
        s.settings_bot_set_memory_budget("8000");
        assert_eq!(bot(&s).memory_budget_tokens, 8000);
        s.settings_bot_set_memory_budget("3000");
        assert_eq!(bot(&s).memory_budget_tokens, 8000);
        s.settings_bot_set_memory(false);
        assert!(!bot(&s).memory);
        s.settings_bot_set_digests(true);
        s.settings_bot_set_focus(true);
        s.settings_bot_set_requests(true);
        assert!(bot(&s).digests && bot(&s).focus && bot(&s).requests);
        s.settings_bot_set_voice_enabled(true);
        assert!(bot(&s).voice.enabled);
        s.settings_bot_choose_voice("cove");
        assert_eq!(bot(&s).voice.voice, Some(patterm_protocol::bots::BotVoiceName::Cove));
        s.settings_bot_choose_voice("missing");
        assert_eq!(bot(&s).voice.voice, Some(patterm_protocol::bots::BotVoiceName::Cove));
        s.settings_bot_set_voice_profile(patterm_protocol::bots::BotVoiceProfile::Patterm);
        s.settings_bot_set_voice_acknowledgements(
            patterm_protocol::bots::BotVoiceAcknowledgements::On,
        );
        assert_eq!(bot(&s).voice.profile, patterm_protocol::bots::BotVoiceProfile::Patterm);
        assert_eq!(
            bot(&s).voice.acknowledgements,
            patterm_protocol::bots::BotVoiceAcknowledgements::On
        );

        // Discord: ids validation/dedupe, token draft clearing and remove confirmation.
        s.settings_bot_set_discord_enabled(true);
        assert!(bot(&s).discord.enabled);
        s.settings.bot_editor.as_mut().unwrap().discord_ids =
            TextEdit::new("123456789012345678, 234567890123456789 123456789012345678");
        s.settings_bot_save_discord_users();
        assert_eq!(
            bot(&s).discord.allowed_user_ids,
            vec!["123456789012345678", "234567890123456789"]
        );
        s.settings.bot_editor.as_mut().unwrap().discord_ids = TextEdit::new("12345");
        s.settings_bot_save_discord_users();
        assert!(
            s.settings
                .bot_editor
                .as_ref()
                .unwrap()
                .discord_error
                .as_deref()
                .is_some_and(|e| e.contains("Copy User ID"))
        );
        assert_eq!(
            bot(&s).discord.allowed_user_ids,
            vec!["123456789012345678", "234567890123456789"]
        );
        s.settings.bot_editor.as_mut().unwrap().token = TextEdit::new("super-secret-token");
        assert!(
            !format!("{:?}", s.settings.bot_editor)
                .contains("super-secret-token"),
            "the token draft is redacted from debug output"
        );
        s.settings_bot_save_discord_token();
        let ed = s.settings.bot_editor.as_ref().unwrap();
        assert!(ed.token.text.is_empty(), "the token draft is cleared once sent");
        assert!(ed.discord_status.as_ref().is_some_and(|st| st.token_saved));
        assert!(!ed.discord_token_busy);
        s.settings_bot_request_remove_discord_token();
        assert!(s.settings.bots_ui.confirm.is_some());
        s.settings_bot_run_confirm();
        assert!(
            !s.settings
                .bot_editor
                .as_ref()
                .unwrap()
                .discord_status
                .as_ref()
                .unwrap()
                .token_saved
        );
        s.settings_bot_cancel_confirm();

        // The assistant cannot be deleted or change its project reach.
        s.settings_edit_bot("assistant");
        s.settings_bot_request_delete("assistant");
        assert!(s.settings.bots_ui.confirm.is_none());
        s.settings_bot_choose_purview(super::bots::BotPurviewDraft::Named);
        assert_eq!(
            s.settings.bots.iter().find(|b| b.id == "assistant").unwrap().purview,
            BotPurview::All
        );
        s.settings_bot_request_delete(&id);
        assert!(s.settings.bots_ui.confirm.is_some());
        s.settings_bot_run_confirm();
        assert!(s.settings.bots.iter().all(|b| b.id != id));
        assert_eq!(s.settings.bot_editor.as_ref().map(|e| e.bot_id.as_str()), Some("assistant"));
    }

    #[test]
    fn bots_live_saves_coalesce_keep_revision_and_drop_stale_replies() {
        let demo = AppState::demo();
        let mut s = live_connected();
        s.tab = Tab::Settings;
        s.settings.bots_loaded = true;
        s.settings.presets = demo.settings.presets.clone();
        s.settings.catalog = demo.settings.catalog.clone();
        s.settings.harnesses = demo.settings.harnesses.clone();
        s.settings.bots = demo.settings.bots.clone();
        s.settings.bots_revision = Some("r1".into());
        s.settings_edit_bot("bot_scout");

        // Two changes while the first full-list save is in flight.
        s.settings_bot_toggle_pinned("bot_scout");
        s.settings_bot_set_digests(true);
        let scout = |s: &AppState| s.settings.bots.iter().find(|b| b.id == "bot_scout").unwrap().clone();
        assert!(scout(&s).pinned && scout(&s).digests);

        // First save answer is older than the queued second change: it supplies the
        // new revision but never overwrites the newer local fields.
        let first_server = s.settings.bots.iter().map(|b| {
            let mut b = b.clone();
            if b.id == "bot_scout" {
                b.pinned = false;
                b.digests = false;
            }
            b
        }).collect::<Vec<_>>();
        s.settings_on_net_reply(
            "settings:bots_save",
            true,
            Some(json!({ "bots": first_server, "revision": "r2", "userName": null })),
            None,
        );
        assert!(scout(&s).pinned && scout(&s).digests);
        assert_eq!(s.settings.bots_revision.as_deref(), Some("r2"));

        // Second answer lands authoritatively when no newer draft is waiting.
        let mut second_server = s.settings.bots.clone();
        second_server.iter_mut().find(|b| b.id == "bot_scout").unwrap().name = "Scout saved".into();
        s.settings_on_net_reply(
            "settings:bots_save",
            true,
            Some(json!({ "bots": second_server, "revision": "r3", "userName": "Harry" })),
            None,
        );
        assert_eq!(scout(&s).name, "Scout saved");
        assert_eq!(s.settings.bots_revision.as_deref(), Some("r3"));
        assert_eq!(s.settings.bot_user_name.as_deref(), Some("Harry"));

        // A late duplicate answer after the queue is empty is ignored.
        s.settings_on_net_reply(
            "settings:bots_save",
            true,
            Some(json!({ "bots": [], "revision": "stale", "userName": null })),
            None,
        );
        assert_eq!(s.settings.bots.len(), 3);
        assert_eq!(s.settings.bots_revision.as_deref(), Some("r3"));
    }

    #[test]
    fn bots_remote_editor_uses_host_projects_and_drops_stale_pinned_replies() {
        let demo = AppState::demo();
        let mut s = live_connected();
        s.tab = Tab::Settings;
        s.settings.hosts = demo.settings.hosts.clone();
        s.settings.presets = demo.settings.presets.clone();
        s.settings.catalog = demo.settings.catalog.clone();
        s.settings.harnesses = demo.settings.harnesses.clone();
        s.settings_choose_host(Some("mac-studio".into()));
        s.settings.section = SettingsSection::Bots;
        s.settings.bots_loaded = true;
        s.settings.bots = demo.settings.bots.clone();
        s.settings
            .bots
            .iter_mut()
            .find(|b| b.id == "bot_scout")
            .unwrap()
            .purview = BotPurview::None;
        s.settings.bots_revision = Some("r1".into());
        s.settings_edit_bot("bot_scout");
        let ed = s.settings.bot_editor.as_ref().expect("editor");
        assert_eq!(ed.pin.host.as_deref(), Some("mac-studio"));
        assert_eq!(ed.discord_status, None, "Discord status is local only");
        assert!(!s.settings.bots_ui.projects.iter().any(|p| p.id == "proj_patterm"));

        // Stale host fence is dropped; the current host reply supplies its projects.
        s.settings_on_net_reply(
            "settings:bots_projects:1#h0",
            true,
            Some(json!([{ "id": "local_fake", "name": "Local fake", "kind": "workspace" }])),
            None,
        );
        assert!(s.settings_bot_project_choices().is_empty());
        s.settings_on_net_reply(
            "settings:bots_projects:1#h1",
            true,
            Some(json!([
                { "id": "remote_docs", "name": "Docs", "kind": "workspace" },
                { "id": "remote_app", "name": "App", "kind": "personal" },
                { "id": "remote_bot", "name": "Hidden bots", "kind": "bots" }
            ])),
            None,
        );
        let choices = s.settings_bot_project_choices();
        assert_eq!(
            choices,
            vec![
                super::bots::BotProject { id: "remote_docs".into(), name: "Docs".into() },
                super::bots::BotProject { id: "remote_app".into(), name: "App".into() }
            ]
        );
        assert!(
            choices.iter().all(|p| p.id != "proj_patterm" && p.id != "proj_rune"),
            "the local workbench projects are never used for a peer"
        );
        s.settings_bot_choose_purview(super::bots::BotPurviewDraft::Named);
        assert_eq!(
            s.settings.bots.iter().find(|b| b.id == "bot_scout").unwrap().purview,
            BotPurview::None,
            "choosing Chosen without a project waits to save"
        );
        s.settings_bot_toggle_project("remote_docs", true);
        assert_eq!(
            s.settings.bots.iter().find(|b| b.id == "bot_scout").unwrap().purview,
            BotPurview::Projects { project_ids: vec!["remote_docs".into()] }
        );

        // Host switch resets the page, projects, drafts and pending requests.
        s.settings_choose_host(None);
        assert!(s.settings.bot_editor.is_none());
        assert!(s.settings.bots.is_empty());
        assert!(s.settings.bots_ui.projects.is_empty());
    }

    #[test]
    fn bots_discord_status_tokens_are_sequenced_cleared_and_host_reset() {
        let demo = AppState::demo();
        let mut s = live_connected();
        s.tab = Tab::Settings;
        s.settings.bots_loaded = true;
        s.settings.presets = demo.settings.presets.clone();
        s.settings.catalog = demo.settings.catalog.clone();
        s.settings.harnesses = demo.settings.harnesses.clone();
        s.settings.bots = demo.settings.bots.clone();
        s.settings.bots_revision = Some("r1".into());
        s.settings_edit_bot("bot_scout"); // discord status request seq 1
        s.settings_edit_bot("assistant"); // seq 2, previous request cancelled
        s.settings_on_net_reply(
            "settings:bot_discord:1#h0",
            true,
            Some(json!({
                "bot_id": "bot_scout", "enabled": true, "token_saved": true,
                "state": "connected", "user": { "id": "1", "username": "stale" }
            })),
            None,
        );
        assert!(s.settings.bot_editor.as_ref().unwrap().discord_status.is_none());
        s.settings_on_net_reply(
            "settings:bot_discord:2#h0",
            true,
            Some(json!({
                "bot_id": "assistant", "enabled": false, "token_saved": false,
                "state": "connecting"
            })),
            None,
        );
        let ed = s.settings.bot_editor.as_ref().unwrap();
        assert_eq!(
            ed.discord_status.as_ref().unwrap().state,
            patterm_protocol::bots::DiscordState::Connecting
        );

        // A token draft clears as soon as it is sent, and its reply is host-fenced.
        s.settings.bot_editor.as_mut().unwrap().token = TextEdit::new("secret-token");
        s.settings_bot_save_discord_token();
        let ed = s.settings.bot_editor.as_ref().unwrap();
        assert!(ed.token.text.is_empty());
        assert!(ed.discord_token_busy);
        s.settings.hosts = demo.settings.hosts.clone();
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(s.settings.bot_editor.is_none());
        s.settings_on_net_reply(
            "settings:bot_discord_token:3#h0",
            true,
            Some(json!({
                "bot_id": "assistant", "enabled": true, "token_saved": true,
                "state": "connected"
            })),
            None,
        );
        assert!(s.settings.bot_editor.is_none());
        assert!(s.settings.bots.is_empty());
    }

    #[test]
    fn bots_restart_probe_and_control_flow_clean_up_without_replaying() {
        let demo = AppState::demo();
        let mut s = live_connected();
        s.tab = Tab::Settings;
        s.settings.bots_loaded = true;
        s.settings.presets = demo.settings.presets.clone();
        s.settings.catalog = demo.settings.catalog.clone();
        s.settings.harnesses = demo.settings.harnesses.clone();
        s.settings.bots = demo.settings.bots.clone();
        s.settings.bots_revision = Some("r1".into());
        s.settings_edit_bot("bot_scout"); // discord status seq 1
        s.settings.bot_editor.as_mut().unwrap().about = TextEdit::new("Watches CI.");
        s.settings_bot_save_about();
        let saved = s.settings.bots.clone();
        s.settings_on_net_reply(
            "settings:bots_save",
            true,
            Some(json!({ "bots": saved, "revision": "r2", "userName": null })),
            None,
        );
        // Restart probe seq 2 asks the connected host for the bot's live process.
        s.settings_on_net_reply(
            "settings:bot_state:2#h0",
            true,
            Some(json!({ "bot_id": "bot_scout", "process_id": "proc_scout", "session_id": null })),
            None,
        );
        let offer = s.settings.bots_ui.restart("bot_scout").expect("restart offer").clone();
        assert_eq!(offer.process_id, "proc_scout");
        assert_eq!(offer.need, super::bots::RestartNeed::Settings);

        // Subscribe without control, take control, then restart; each reply advances one step.
        s.settings_bot_restart_now("bot_scout", false); // flow token seq 3
        assert!(s.settings.bots_ui.restart("bot_scout").unwrap().busy);
        // A different host, an unfenced reply and a later step cannot advance this flow.
        for id in [
            "settings:bot_restart:3:sub#h1",
            "settings:bot_restart:3:sub",
            "settings:bot_restart:3:claim#h0",
            "settings:bot_restart:3:go#h0",
        ] {
            s.settings_on_net_reply(id, false, None, Some("stale".into()));
            assert!(s.settings.bots_ui.restart("bot_scout").unwrap().busy);
        }
        s.settings_on_net_reply(
            "settings:bot_restart:3:sub#h0",
            true,
            Some(json!({ "ok": true, "controlling": false })),
            None,
        );
        assert!(s.settings.bots_ui.restart("bot_scout").unwrap().busy);
        s.settings_on_net_reply(
            "settings:bot_restart:3:claim#h0",
            true,
            Some(json!({ "ok": true })),
            None,
        );
        s.settings_on_net_reply(
            "settings:bot_restart:3:go#h0",
            true,
            Some(json!({ "bot_id": "bot_scout", "process_id": "proc_scout", "session_id": null })),
            None,
        );
        assert!(s.settings.bots_ui.restart("bot_scout").is_none());

        // A refused claim leaves the banner with the error and busy cleared.
        s.settings.bot_editor.as_mut().unwrap().about = TextEdit::new("Watches deploys.");
        s.settings_bot_save_about();
        let saved = s.settings.bots.clone();
        s.settings_on_net_reply(
            "settings:bots_save",
            true,
            Some(json!({ "bots": saved, "revision": "r3", "userName": null })),
            None,
        );
        s.settings_on_net_reply(
            "settings:bot_state:4#h0",
            true,
            Some(json!({ "bot_id": "bot_scout", "process_id": "proc_scout", "session_id": null })),
            None,
        );
        s.settings_bot_restart_now("bot_scout", true); // token seq 5
        s.settings_on_net_reply(
            "settings:bot_restart:5:sub#h0",
            true,
            Some(json!({ "ok": true, "controlling": false })),
            None,
        );
        s.settings_on_net_reply(
            "settings:bot_restart:5:claim#h0",
            false,
            None,
            Some("Take control failed".into()),
        );
        let offer = s.settings.bots_ui.restart("bot_scout").expect("offer remains");
        assert_eq!(offer.error.as_deref(), Some("Take control failed"));
        assert!(!offer.busy);

        // Disconnect clears every bot draft, token, confirmation and pending request.
        s.settings.bot_editor.as_mut().unwrap().token = TextEdit::new("secret-again");
        s.settings_bot_request_remove_discord_token();
        assert!(s.settings.bots_ui.confirm.is_some());
        s.mcp_on_disconnect();
        assert!(s.settings.bot_editor.is_none());
        assert!(s.settings.bots.is_empty());
        assert!(s.settings.bots_ui.confirm.is_none());
        assert!(s.settings.bots_ui.restart("bot_scout").is_none());
        s.settings_on_net_reply(
            "settings:bots_save",
            true,
            Some(json!({ "bots": s.settings.bots, "revision": "late" })),
            None,
        );
        assert!(s.settings.bots.is_empty());
        assert_eq!(s.settings.bots_revision, None);
    }

    #[test]
    fn usage_telemetry_requires_fresh_local_consent_and_reports_safely() {
        use crate::state::telemetry as usage_telemetry;
        use patterm_protocol::telemetry::{TelemetryHost, TelemetrySettings};
        use rune::{Key, KeyEvent, Mods, Tx};
        let epoch1 = "11111111-1111-4111-8111-111111111111";
        let epoch2 = "22222222-2222-4222-8222-222222222222";
        let saved = |enabled: bool, epoch: Option<&str>| {
            json!({
                "enabled": enabled,
                "apiKey": if enabled { "phc_local" } else { "" },
                "host": "us",
                "epoch": epoch,
            })
        };

        let mut s = live_connected();
        // Nothing counts before the local server has confirmed consent.
        s.usage_telemetry
            .observe_click("root-desktop/settings-root/x", Some("settings-nav"), "settings");
        s.usage_telemetry.observe_key(&KeyEvent {
            key: Key::Text("k".into()),
            mods: Mods { ctrl: true, cmd: true, ..Mods::default() },
        });
        assert!(s.usage_telemetry.clicks.is_empty());

        s.settings_on_connected();
        let first = s.usage_telemetry.read_generation;
        assert!(first > 0);
        // Stale, disabled and failed reads leave telemetry off.
        s.usage_telemetry_on_reply(
            &format!("usage_telemetry:read:{}", first.wrapping_sub(1)),
            true,
            Some(saved(true, Some(epoch1))),
            None,
        );
        assert!(!s.usage_telemetry.active());
        s.usage_telemetry_on_reply(
            &format!("usage_telemetry:read:{first}"),
            true,
            Some(saved(false, None)),
            None,
        );
        assert!(!s.usage_telemetry.active());
        s.usage_telemetry_refresh();
        let second = s.usage_telemetry.read_generation;
        assert!(second > first);
        s.usage_telemetry_on_reply(
            &format!("usage_telemetry:read:{second}"),
            false,
            None,
            Some("offline".into()),
        );
        assert!(!s.usage_telemetry.active());
        s.usage_telemetry_refresh();
        let third = s.usage_telemetry.read_generation;
        s.usage_telemetry_on_reply(
            &format!("usage_telemetry:read:{third}"),
            true,
            Some(saved(true, Some(epoch1))),
            None,
        );
        assert!(s.usage_telemetry.active());
        assert_eq!(s.usage_telemetry.epoch.as_deref(), Some(epoch1));

        assert_eq!(usage_telemetry::command_kind("spawn:agent:private-name"), "spawn:agent");
        assert_eq!(usage_telemetry::command_kind("custom:private-name"), "unknown");
        // Page view, page time, clicks, shortcuts and commands count only safe identifiers.
        s.tab = Tab::Conversation;
        s.selected_project_id = Some("proj_secret".into());
        s.selected_session_id = Some("sess_secret".into());
        let mut tx = Tx::default();
        s.usage_telemetry_poll(100.0, &mut tx);
        assert_eq!(s.usage_telemetry.views.get("agent"), Some(&1));
        s.usage_telemetry.observe_click(
            "root-desktop/conv-pane/conv-composer-bar/conv-send-btn",
            Some("conv-send-btn"),
            "agent",
        );
        s.usage_telemetry.observe_click(
            "root-desktop/settings-root/secret-user-title",
            Some("secret-user-name"),
            "settings",
        );
        assert_eq!(s.usage_telemetry.clicks.get("Composer:button"), Some(&1));
        assert_eq!(
            s.usage_telemetry.clicks.get("SettingsPage:control"),
            Some(&1)
        );
        usage_telemetry::observe_key(
            &mut s,
            &KeyEvent {
                key: Key::Text("K".into()),
                mods: Mods { shift: true, ctrl: true, cmd: true, ..Mods::default() },
            },
        );
        assert_eq!(
            s.usage_telemetry.clicks.get("key:ctrl+shift+k"),
            Some(&1)
        );
        usage_telemetry::observe_key(
            &mut s,
            &KeyEvent {
                key: Key::Command('p'),
                mods: Mods { shift: true, logo: true, ..Mods::default() },
            },
        );
        assert_eq!(
            s.usage_telemetry.clicks.get("key:meta+shift+p"),
            Some(&1)
        );
        usage_telemetry::observe_key(
            &mut s,
            &KeyEvent { key: Key::Text("x".into()), mods: Mods::default() },
        );
        assert!(!s.usage_telemetry.clicks.contains_key("key:x"));
        s.usage_telemetry
            .record_command("navigate:agent:proj_secret:sess_secret");
        s.usage_telemetry.record_command("spawn:agent:claude");
        assert_eq!(s.usage_telemetry.commands.get("navigate:agent"), Some(&1));
        assert_eq!(
            s.usage_telemetry.commands.get("spawn:agent:claude"),
            Some(&1)
        );

        let report = s.usage_telemetry.take_report(110.0, true).expect("report");
        let (report_id, body) = match report {
            NetCommand::HttpPost { id, path, body } => {
                assert_eq!(path, "/api/telemetry/record");
                assert!(!path.contains("host="));
                (id, body.expect("record body"))
            }
            other => panic!("expected record POST, got {other:?}"),
        };
        assert!(report_id.starts_with("usage_telemetry:record:"));
        assert_eq!(body["epoch"], json!(epoch1));
        assert_eq!(body["views"]["agent"], json!(1));
        assert_eq!(body["seconds"]["agent"], json!(10.0));
        assert_eq!(body["clicks"]["Composer:button"], json!(1));
        assert_eq!(body["clicks"]["key:ctrl+shift+k"], json!(1));
        assert_eq!(body["commands"]["navigate:agent"], json!(1));
        let components = body["components"].as_array().expect("inventory");
        assert!(!components.is_empty() && components.len() <= 2000);
        let raw = body.to_string();
        for secret in [
            "secret-user-name",
            "secret-user-title",
            "proj_secret",
            "sess_secret",
            "phc_",
        ] {
            assert!(!raw.contains(secret), "record leaked {secret}: {raw}");
        }
        for map in ["clicks", "commands", "views", "seconds"] {
            for key in body[map].as_object().expect("map").keys() {
                assert!(
                    (1..=120).contains(&key.len())
                        && key
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_.:/+-".contains(&b)),
                    "{map} key is not an identifier: {key:?}"
                );
            }
        }
        assert!(s.usage_telemetry.clicks.is_empty());
        assert!(s.usage_telemetry.seconds.is_empty());

        // Accepted reply marks the inventory sent; the next report has no components.
        s.usage_telemetry_on_reply(
            &report_id,
            true,
            Some(json!({ "accepted": true })),
            None,
        );
        assert!(s.usage_telemetry.inventory_sent);
        let next = s.usage_telemetry.take_report(140.0, true).expect("next");
        let next_body = match next {
            NetCommand::HttpPost { body, .. } => body.expect("body"),
            other => panic!("expected POST, got {other:?}"),
        };
        assert!(next_body.get("components").is_none());
        assert_eq!(next_body["seconds"]["agent"], json!(30.0));
        assert_eq!(next_body["clicks"], json!({}));

        // Opt-out clears counts and stops reports without replaying anything.
        s.usage_telemetry_apply_local(&TelemetrySettings {
            enabled: false,
            api_key: "phc_local".into(),
            host: TelemetryHost::Us,
            epoch: Some(epoch1.into()),
        });
        assert!(!s.usage_telemetry.active());
        assert!(s.usage_telemetry.clicks.is_empty());
        assert!(s.usage_telemetry.seconds.is_empty());
        assert!(s.usage_telemetry.take_report(200.0, true).is_none());
        let (polled, wake) = s.usage_telemetry.poll("agent", true, 200.0);
        assert!(polled.is_none() && wake.is_none());

        // A new epoch starts fresh and ignores replies from the old consent.
        s.usage_telemetry_apply_local(&TelemetrySettings {
            enabled: true,
            api_key: "phc_local".into(),
            host: TelemetryHost::Us,
            epoch: Some(epoch2.into()),
        });
        assert!(!s.usage_telemetry.inventory_sent);
        s.usage_telemetry.record_command("renderer:quit");
        let old = s.usage_telemetry.take_report(201.0, true).expect("report");
        let old_id = match old {
            NetCommand::HttpPost { id, .. } => id,
            other => panic!("expected POST, got {other:?}"),
        };
        s.usage_telemetry_apply_local(&TelemetrySettings {
            enabled: true,
            api_key: "phc_local".into(),
            host: TelemetryHost::Us,
            epoch: Some(epoch1.into()),
        });
        let read_before = s.usage_telemetry.read_generation;
        s.usage_telemetry_on_reply(
            &old_id,
            true,
            Some(json!({ "accepted": true })),
            None,
        );
        assert_eq!(s.usage_telemetry.read_generation, read_before);
        assert!(!s.usage_telemetry.inventory_sent);

        // Failed sends are dropped, never retried; a refusal refreshes local consent.
        s.usage_telemetry.record_command("navigate:todos");
        let report = s.usage_telemetry.take_report(202.0, true).expect("report");
        let refused_id = match report {
            NetCommand::HttpPost { id, body, .. } => {
                assert_eq!(body.unwrap()["commands"]["navigate:todos"], json!(1));
                id
            }
            other => panic!("expected POST, got {other:?}"),
        };
        let read_before = s.usage_telemetry.read_generation;
        s.usage_telemetry_on_reply(&refused_id, false, None, Some("offline".into()));
        assert_eq!(s.usage_telemetry.read_generation, read_before);
        assert!(s.usage_telemetry.commands.is_empty());
        s.usage_telemetry_on_reply(
            &refused_id,
            true,
            Some(json!({ "accepted": false })),
            None,
        );
        assert!(s.usage_telemetry.read_generation > read_before);
    }

    #[test]
    fn usage_telemetry_follows_local_save_and_resets_on_disconnect() {
        use patterm_protocol::telemetry::{TelemetryHost, TelemetrySettings};
        let epoch = "33333333-3333-4333-8333-333333333333";
        let saved = |enabled: bool| {
            json!({
                "enabled": enabled,
                "apiKey": "phc_local",
                "host": "us",
                "epoch": if enabled { Some(epoch) } else { None },
            })
        };
        let mut s = live_connected();
        s.tab = Tab::Settings;
        s.settings_select(SettingsSection::Telemetry);
        let read = telemetry::telemetry_read_command(
            &s.settings.host,
            s.settings.telemetry.epoch,
        );
        let read_id = match read {
            NetCommand::HttpGet { id, path } => {
                assert_eq!(path, "/api/settings/telemetry");
                assert!(!path.contains("host="));
                id
            }
            other => panic!("expected GET, got {other:?}"),
        };
        // Loading the local Settings page alone does not activate instrumentation.
        s.settings_on_net_reply(&read_id, true, Some(saved(true)), None);
        assert!(s.settings.telemetry.loaded);
        assert!(!s.usage_telemetry.active());

        // A local save answer applies immediately to instrumentation.
        s.usage_telemetry_apply_local(&TelemetrySettings {
            enabled: true,
            api_key: "phc_local".into(),
            host: TelemetryHost::Us,
            epoch: Some(epoch.into()),
        });
        s.usage_telemetry.record_command("renderer:settings");
        s.settings_telemetry_set_enabled(false);
        let save = telemetry::telemetry_save_command(
            &s.settings.host,
            s.settings.telemetry.epoch,
            "/api/settings/telemetry".into(),
            &patterm_protocol::telemetry::TelemetrySettingsUpdate {
                enabled: false,
                api_key: "phc_local".into(),
                host: TelemetryHost::Us,
            },
        );
        let save_id = match save {
            NetCommand::HttpPut { id, .. } => id,
            other => panic!("expected PUT, got {other:?}"),
        };
        s.settings_on_net_reply(&save_id, true, Some(saved(false)), None);
        assert!(!s.usage_telemetry.active());
        assert!(s.usage_telemetry.commands.is_empty());
        assert!(!s.usage_telemetry.inventory_sent);

        // A paired host's read or save answer never enables this window's local telemetry.
        s.settings_choose_host(Some("mac-studio".into()));
        s.settings_select(SettingsSection::Telemetry);
        let remote_read = telemetry::telemetry_read_command(
            &s.settings.host,
            s.settings.telemetry.epoch,
        );
        let remote_read_id = match remote_read {
            NetCommand::HttpGet { id, path } => {
                assert!(path.contains("host=mac-studio"));
                id
            }
            other => panic!("expected GET, got {other:?}"),
        };
        s.settings_on_net_reply(&remote_read_id, true, Some(saved(true)), None);
        assert!(s.settings.telemetry.loaded);
        assert!(!s.usage_telemetry.active());
        let ui_epoch = s.settings.telemetry.epoch;
        s.settings_telemetry_on_reply(
            &format!("telemetry:{ui_epoch}:save"),
            true,
            Some(saved(true)),
            None,
        );
        assert!(!s.usage_telemetry.active());

        // A settings change event refreshes the local server's consent even off Settings.
        s.settings_choose_host(None);
        s.tab = Tab::Conversation;
        let read_before = s.usage_telemetry.read_generation;
        s.settings_on_data_changed(&json!({ "topics": ["settings"] }));
        assert!(s.usage_telemetry.read_generation > read_before);

        // Disconnect clears consent, counts and pending fences; reconnect rereads.
        s.usage_telemetry_apply_local(&TelemetrySettings {
            enabled: true,
            api_key: "phc_local".into(),
            host: TelemetryHost::Us,
            epoch: Some(epoch.into()),
        });
        s.usage_telemetry.record_command("renderer:settings");
        let stale_read = s.usage_telemetry.read_generation;
        s.mcp_on_disconnect();
        assert!(!s.usage_telemetry.active());
        assert!(s.usage_telemetry.commands.is_empty());
        assert!(s.usage_telemetry.read_generation > stale_read);
        s.usage_telemetry_on_reply(
            &format!("usage_telemetry:read:{stale_read}"),
            true,
            Some(saved(true)),
            None,
        );
        assert!(!s.usage_telemetry.active());
        s.settings_on_connected();
        let fresh_read = s.usage_telemetry.read_generation;
        assert!(fresh_read > stale_read);
        s.usage_telemetry_on_reply(
            &format!("usage_telemetry:read:{fresh_read}"),
            true,
            Some(saved(true)),
            None,
        );
        assert!(s.usage_telemetry.active());
    }

    #[test]
    fn usage_telemetry_observes_root_and_modal_clicks() {
        use patterm_protocol::telemetry::{TelemetryHost, TelemetrySettings};
        let mut state = AppState::demo();
        state.usage_telemetry_apply_local(&TelemetrySettings {
            enabled: true,
            api_key: "phc_demo".into(),
            host: TelemetryHost::Us,
            epoch: Some("44444444-4444-4444-8444-444444444444".into()),
        });
        let mut rt = rune::Runtime::new(
            state,
            crate::views::view,
            (1280.0, 800.0),
            rune::Env::new(true, 1.0),
        );
        let settle = |rt: &mut rune::Runtime<AppState>| {
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(1.0 / 60.0);
        };
        settle(&mut rt);
        let click = |rt: &mut rune::Runtime<AppState>, key: &str| {
            let el = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
                .unwrap_or_else(|| panic!("{key} not mounted"));
            let [x, y, w, h] = el.target;
            rt.pointer_move(x + w * 0.5, y + h * 0.5);
            settle(rt);
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            settle(rt);
        };
        click(&mut rt, "rail-search");
        assert_eq!(
            rt.state.usage_telemetry.clicks.get("ModeRail:button"),
            Some(&1),
            "root click was not classified: {:?}",
            rt.state.usage_telemetry.clicks
        );
        assert!(rt.state.nav.palette.open);
        // The palette is modal, so its inner observer must count clicks on the panel.
        rt.update(|s, _| s.usage_telemetry.clicks.clear());
        settle(&mut rt);
        click(&mut rt, "palette-input");
        assert_eq!(
            rt.state.usage_telemetry.clicks.get("CommandPalette:input"),
            Some(&1),
            "modal click was not classified: {:?}",
            rt.state.usage_telemetry.clicks
        );
        let raw: Vec<&String> = rt.state.usage_telemetry.clicks.keys().collect();
        assert!(raw.iter().all(|key| !key.contains("palette-input")));
    }

    #[test]
    fn bots_picture_picker_is_async_sequenced_and_clears_on_close_or_reopen() {
        use base64::Engine as _;

        let demo = AppState::demo();
        let mut s = live_connected();
        s.tab = Tab::Settings;
        s.settings.bots_loaded = true;
        s.settings.presets = demo.settings.presets.clone();
        s.settings.catalog = demo.settings.catalog.clone();
        s.settings.harnesses = demo.settings.harnesses.clone();
        s.settings.bots = demo.settings.bots.clone();
        s.settings.bots_revision = Some("r1".into());
        s.settings_edit_bot("bot_scout");
        let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        let png_bytes = base64::engine::general_purpose::STANDARD
            .decode(png.strip_prefix("data:image/png;base64,").unwrap())
            .unwrap();
        let pick = |_session: u64, bytes: Vec<u8>, name: &str, mime: Option<&str>|
            -> Result<Option<Vec<rune::FileHandle>>, rune::FileDialogError> {
            let mut file = rune::FileHandle::from_bytes(name, bytes);
            if let Some(mime) = mime {
                file = file.with_mime(mime);
            }
            Ok(Some(vec![file]))
        };
        let ed = s.settings.bot_editor.as_ref().unwrap();
        let session1 = ed.session;
        let pin = ed.pin.clone();
        // The picker hands the file to the bounded worker; nothing is read on
        // the UI thread and the editor is busy until its reply arrives.
        s.settings_bot_picture_picked(
            session1,
            "bot_scout".into(),
            pin.clone(),
            pick(session1, png_bytes.clone(), "photo.png", Some("image/png")),
        );
        let ed = s.settings.bot_editor.as_ref().unwrap();
        assert!(ed.picture_busy);
        let seq1 = s.settings.bots_ui.picture_request_seq().unwrap();
        // A second picker request is ignored while one is preparing.
        s.settings_bot_picture_picked(
            session1,
            "bot_scout".into(),
            pin.clone(),
            pick(session1, png_bytes.clone(), "other.png", Some("image/png")),
        );
        assert_eq!(s.settings.bots_ui.picture_request_seq(), Some(seq1));

        // Closing and reopening the same bot gets a fresh editor session; the
        // old request and any late result cannot land on the reopened page.
        s.settings_close_bot_editor();
        assert!(s.settings.bots_ui.picture_request_seq().is_none());
        s.settings_edit_bot("bot_scout");
        let session2 = s.settings.bot_editor.as_ref().unwrap().session;
        assert_ne!(session1, session2);
        s.settings_bot_picture_picked(
            session1,
            "bot_scout".into(),
            pin.clone(),
            pick(session1, png_bytes.clone(), "stale.png", Some("image/png")),
        );
        assert!(s.settings.bots_ui.picture_request_seq().is_none());
        let before = s
            .settings
            .bots
            .iter()
            .find(|b| b.id == "bot_scout")
            .unwrap()
            .avatar
            .picture
            .clone();
        s.settings_on_net_reply(
            &format!("settings:bot_picture:{seq1}"),
            true,
            Some(json!(png)),
            None,
        );
        assert_eq!(
            s.settings
                .bots
                .iter()
                .find(|b| b.id == "bot_scout")
                .unwrap()
                .avatar
                .picture,
            before
        );
        assert!(!s.settings.bot_editor.as_ref().unwrap().picture_busy);

        // The reopened editor can pick, and its sequenced reply saves the picture.
        let pin = s.settings.bot_editor.as_ref().unwrap().pin.clone();
        s.settings_bot_picture_picked(
            session2,
            "bot_scout".into(),
            pin.clone(),
            pick(session2, png_bytes.clone(), "photo.png", None),
        );
        let seq2 = s.settings.bots_ui.picture_request_seq().unwrap();
        assert_ne!(seq1, seq2);
        s.settings_on_net_reply(
            &format!("settings:bot_picture:{seq2}"),
            true,
            Some(json!(png)),
            None,
        );
        let bot = s
            .settings
            .bots
            .iter()
            .find(|b| b.id == "bot_scout")
            .unwrap();
        assert_eq!(bot.avatar.kind, BotAvatarKind::Picture);
        assert_eq!(bot.avatar.picture.as_deref(), Some(png));
        let ed = s.settings.bot_editor.as_ref().unwrap();
        assert!(!ed.picture_busy);
        assert!(ed.avatar_error.is_none());

        // Unsupported files fail locally without starting a worker request.
        s.settings_bot_picture_picked(
            session2,
            "bot_scout".into(),
            pin.clone(),
            pick(session2, b"not an image".to_vec(), "notes.txt", Some("text/plain")),
        );
        let ed = s.settings.bot_editor.as_ref().unwrap();
        assert!(ed.avatar_error.is_some());
        assert!(!ed.picture_busy);
        assert!(s.settings.bots_ui.picture_request_seq().is_none());
        s.settings.bot_editor.as_mut().unwrap().avatar_error = None;

        // A failed worker reply shows the picture error on the same editor.
        s.settings_bot_picture_picked(
            session2,
            "bot_scout".into(),
            pin,
            pick(session2, png_bytes, "broken.png", Some("image/png")),
        );
        let seq3 = s.settings.bots_ui.picture_request_seq().unwrap();
        s.settings_on_net_reply(
            &format!("settings:bot_picture:{seq3}"),
            false,
            None,
            None,
        );
        let ed = s.settings.bot_editor.as_ref().unwrap();
        assert!(!ed.picture_busy);
        assert_eq!(ed.avatar_error.as_deref(), Some("That picture could not be read."));
    }

    #[test]
    fn summary_saves_send_partial_patches_and_keep_edits_made_in_flight() {
        let before = AutoSummarySettings::default();
        let mut after = before.clone();
        after.models.claude = "sonnet".into();
        after.reasoning.codex = None;
        after.titles = false;
        assert_eq!(
            super::summaries::auto_summary_patch(&before, &after),
            json!({
                "models": { "claude": "sonnet" },
                "reasoning": { "codex": null },
                "titles": false
            })
        );
        assert_eq!(super::summaries::auto_summary_patch(&before, &before), json!({}));

        let mut s = live_connected();
        s.settings_on_net_reply(
            "settings:auto_summaries",
            true,
            Some(json!({
                "settings": { "enabled": false, "provider": "claude" },
                "providers": [
                    { "provider": "claude", "available": true, "reason": null },
                    { "provider": "codex", "available": true, "reason": null },
                    { "provider": "opencode", "available": false, "reason": "OpenCode was not discovered." }
                ],
                "inFlight": 0,
                "lastError": null,
                "lastErrorAt": null
            })),
            None,
        );
        assert_eq!(s.settings.summary_ui.saved.as_ref().unwrap().models.claude, "haiku");

        s.settings_toggle_summary_titles();
        assert!(!s.settings.auto_summaries.titles && s.settings.summary_ui.saving);
        let sent = s.settings.summary_ui.sent.clone().unwrap();
        assert!(!sent.titles);
        s.settings_toggle_auto_summaries();
        assert!(s.settings.auto_summaries.enabled);

        // The first reply only carries the first field; the edit made while it was in flight
        // survives and goes out as the next partial patch.
        let mut first_server = before.clone();
        first_server.titles = false;
        s.settings_on_net_reply(
            "settings:auto_summaries_save:1#h0",
            true,
            Some(serde_json::to_value(&first_server).unwrap()),
            None,
        );
        assert!(s.settings.auto_summaries.enabled && !s.settings.auto_summaries.titles);
        assert!(s.settings.summary_ui.saving);
        let queued = s.settings.summary_ui.sent.clone().unwrap();
        assert_eq!(
            super::summaries::auto_summary_patch(&first_server, &queued),
            json!({ "enabled": true })
        );
        let mut second_server = first_server.clone();
        second_server.enabled = true;
        s.settings_on_net_reply(
            "settings:auto_summaries_save:1#h0",
            false,
            None,
            Some("late first reply".into()),
        );
        assert!(s.settings.summary_ui.saving && s.settings.auto_summaries.enabled);
        s.settings_on_net_reply(
            "settings:auto_summaries_save:2#h0",
            true,
            Some(serde_json::to_value(&second_server).unwrap()),
            None,
        );
        assert!(!s.settings.summary_ui.saving);
        assert_eq!(s.settings.summary_ui.saved.as_ref().unwrap().enabled, true);

        // A new host fences old replies and drops pending summary state.
        let stale = s.settings.host.fence("settings:auto_summaries_save:2");
        s.settings_choose_host(Some("mac-studio".into()));
        assert!(!s.settings.summary_ui.saving && s.settings.summary_ui.saved.is_none());
        assert!(!s.settings.auto_summaries.enabled);
        s.settings_on_net_reply(
            &stale,
            true,
            Some(serde_json::to_value(&second_server).unwrap()),
            None,
        );
        assert!(!s.settings.auto_summaries.enabled);
    }

    #[test]
    fn summary_availability_catalogue_reasoning_and_connection_test() {
        let mut s = AppState::demo();
        s.settings.auto_summaries.enabled = false;
        s.settings.auto_summaries.provider = SummaryProvider::Opencode;
        assert!(!s.summary_selected_available());
        assert!(s.summary_enable_disabled());
        assert_eq!(
            s.summary_provider_state(SummaryProvider::Opencode)
                .and_then(|state| state.reason.as_deref()),
            Some("OpenCode isn't signed in to a provider.")
        );
        s.settings_toggle_auto_summaries();
        assert!(!s.settings.auto_summaries.enabled);
        s.settings_test_summaries();
        assert!(!s.settings.summary_ui.test_passed);

        // Claude's catalogue drives model and reasoning choices; a missing level clears.
        let mut catalog = HarnessModelCatalog::default();
        catalog.providers.claude = Some(demo_provider(
            HarnessId::Claude,
            CatalogSource::Cli,
            vec![
                demo_model("model-a", "Model A", &["low", "high"], Some("high"), None, None),
                demo_model("model-b", "Model B", &["low"], Some("low"), None, None),
            ],
        ));
        catalog.providers.opencode = Some(demo_provider(
            HarnessId::OpenCode,
            CatalogSource::Api,
            vec![
                demo_model("openai/gpt-x", "GPT X", &[], None, Some("OpenAI"), None),
                demo_model("openai/gpt-x", "GPT X again", &[], None, Some("OpenAI"), None),
                demo_model("anthropic/claude", "Claude", &[], None, Some("Anthropic"), None),
                demo_model("openai/gpt-y", "GPT Y", &[], None, Some("OpenAI"), None),
            ],
        ));
        catalog.providers.claude.as_mut().unwrap().error = None;
        s.settings.catalog = catalog;
        s.settings.auto_summaries.provider = SummaryProvider::Claude;
        s.settings.auto_summaries.models.claude = "model-a".into();
        s.settings.auto_summaries.reasoning.claude = Some("high".into());
        assert_eq!(
            s.summary_reasoning_choices()
                .into_iter()
                .map(|choice| choice.id)
                .collect::<Vec<_>>(),
            vec!["", "low", "high"]
        );
        s.settings_set_summary_model("model-b");
        assert_eq!(s.settings.auto_summaries.models.claude, "model-b");
        assert_eq!(s.settings.auto_summaries.reasoning.claude, None);

        s.settings_set_summary_provider(SummaryProvider::Opencode);
        assert_eq!(
            s.summary_models()
                .into_iter()
                .map(|model| model.id)
                .collect::<Vec<_>>(),
            vec!["gpt-x".to_owned(), "gpt-y".to_owned()]
        );
        assert_eq!(s.summary_reasoning_value(), None);
        s.settings.catalog.providers.claude.as_mut().unwrap().error = Some("refresh failed".into());
        s.settings.auto_summaries.provider = SummaryProvider::Claude;
        assert_eq!(
            s.summary_catalog_error().as_deref(),
            Some("Model list may be out of date: refresh failed")
        );

        // The connection test posts the draft setting, ignores stale results and leaves the
        // page error alone when the provider refuses.
        let mut live = live_connected();
        live.settings_on_net_reply(
            "settings:auto_summaries",
            true,
            Some(json!({
                "settings": { "enabled": false, "provider": "claude" },
                "providers": [{ "provider": "claude", "available": true, "reason": null }],
                "inFlight": 0,
                "lastError": null,
                "lastErrorAt": null
            })),
            None,
        );
        live.settings_test_summaries();
        assert!(live.settings.summary_ui.test_running);
        let token = live.settings.summary_ui.test_token.clone().unwrap();
        live.settings_on_net_reply(
            &format!("settings:auto_summaries_test:{token}#h0"),
            false,
            None,
            Some("summariser offline".into()),
        );
        assert!(!live.settings.summary_ui.test_running);
        assert_eq!(
            live.settings.summary_ui.test_error.as_deref(),
            Some("summariser offline")
        );
        assert!(live.settings.error.is_none(), "test errors stay with their row");
        live.settings_test_summaries();
        let token = live.settings.summary_ui.test_token.clone().unwrap();
        live.settings_on_net_reply(
            &format!("settings:auto_summaries_test:{token}#h0"),
            true,
            Some(json!({ "ok": true })),
            None,
        );
        assert!(live.settings.summary_ui.test_passed);
        assert_eq!(live.settings.summary_ui.test_error, None);
        live.settings_on_net_reply(
            "settings:auto_summaries_test:stale#h0",
            false,
            None,
            Some("stale".into()),
        );
        assert!(live.settings.summary_ui.test_passed);

        // A reconnect clears pending tests and reconnect fences old replies.
        live.settings_test_summaries();
        let before_reconnect = live.settings.host.fence("settings:auto_summaries_test");
        live.settings_on_connected();
        assert!(!live.settings.summary_ui.test_running);
        assert!(live.settings.summary_ui.test_token.is_none());
        assert!(live.settings.summary_ui.saved.is_none());
        live.settings_on_net_reply(&before_reconnect, true, Some(json!({ "ok": true })), None);
        assert!(!live.settings.summary_ui.test_passed);

        // An offline paired host refuses changes and tests instead of falling back.
        live.settings_choose_host(Some("travel-laptop".into()));
        live.settings.summary_providers = vec![SummaryProviderState {
            provider: SummaryProvider::Claude,
            available: true,
            reason: None,
        }];
        live.settings.auto_summaries_loaded = true;
        live.settings.summary_ui.saved = Some(live.settings.auto_summaries.clone());
        live.settings_toggle_summary_titles();
        assert!(live.settings.auto_summaries.titles);
        assert!(
            live.settings
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("travel-laptop isn't connected")
        );
        live.settings_test_summaries();
        assert!(!live.settings.summary_ui.test_running);
    }

    #[test]
    fn harness_presets_add_when_empty_clear_defaults_and_show_installed_info() {
        let mut s = AppState::demo();
        let claude = s.settings.harness_status_line(HarnessId::Claude);
        assert_eq!(claude.text, "Version 2.4.1 · Models updated 10 Dec 2026");
        assert!(!claude.warning);
        let agy = s.settings.harness_status_line(HarnessId::Agy);
        assert_eq!(agy.text, "Not discovered");
        assert!(agy.warning);
        assert!(s.settings.harness_supports_service_tier(HarnessId::Codex));
        assert!(!s.settings.harness_supports_service_tier(HarnessId::Claude));

        s.settings_edit_preset("preset_opus_high");
        assert!(s.settings.preset_editor.as_ref().unwrap().make_default);
        s.settings.preset_editor.as_mut().unwrap().make_default = false;
        s.settings_apply_preset_editor();
        assert_eq!(
            s.settings
                .presets
                .default_preset_id_by_harness
                .get(HarnessId::Claude),
            None,
            "unchecking Default clears the harness default"
        );

        s.settings.presets.presets.clear();
        s.settings.presets.default_preset_id_by_harness = Default::default();
        s.settings_add_preset(HarnessId::Claude);
        assert!(s.settings.preset_editor.as_ref().unwrap().make_default);
        s.settings.preset_editor.as_mut().unwrap().name = TextEdit::new("Solo");
        s.settings_apply_preset_editor();
        let solo = s.settings.presets.presets.iter().find(|p| p.name == "Solo").unwrap();
        assert_eq!(
            s.settings
                .presets
                .default_preset_id_by_harness
                .get(HarnessId::Claude),
            Some(solo.id.as_str())
        );

        s.settings.catalog.providers.claude.as_mut().unwrap().error = Some("boom".into());
        assert_eq!(
            s.settings.harness_catalog_error(HarnessId::Claude).as_deref(),
            Some("boom")
        );
    }

    #[test]
    fn preset_saves_are_pinned_to_their_host_and_drop_stale_revisions() {
        let mut s = AppState::demo();
        s.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        s.conn = ConnState::Live;
        s.tab = Tab::Settings;
        s.settings_choose_host(Some("mac-studio".into()));
        s.settings.presets = HarnessPresetSettings::seeded();
        s.settings.presets_loaded = true;

        s.settings_edit_preset("preset_default_claude");
        let editor = s.settings.preset_editor.clone().unwrap();
        assert_eq!(editor.pin.host.as_deref(), Some("mac-studio"));
        let peer = s.settings.presets.clone();
        s.settings_choose_host(None);
        let before = s.settings.presets.clone();
        assert_ne!(before, peer, "local profiles are restored");
        assert!(s.settings.preset_editor.is_none(), "a host change closes it");

        // A restored stale dialog refuses to write and leaves the presets untouched.
        s.settings.preset_editor = Some(editor);
        s.settings_preset_model_chosen(CUSTOM_MODEL);
        if let Some(ed) = s.settings.preset_editor.as_mut() {
            ed.name = TextEdit::new("Stale");
            ed.custom_model = TextEdit::new("late-model");
        }
        s.settings_apply_preset_editor();
        assert_eq!(s.settings.presets, before);
        assert!(s.settings.preset_editor.as_ref().unwrap().error.is_some());
        let error = s.settings.error.clone();
        assert!(
            error.as_deref().unwrap_or_default().contains("another host"),
            "unexpected preset error: {error:?}, editor: {:?}",
            s.settings.preset_editor.as_ref().and_then(|ed| ed.error.clone())
        );
        s.settings_close_preset_editor();
        s.settings.error = None;

        // An offline host refuses immediate preset writes and catalogue refresh.
        s.settings_choose_host(Some("travel-laptop".into()));
        s.settings.presets = HarnessPresetSettings::seeded();
        s.settings.presets_loaded = true;
        s.settings
            .presets
            .default_preset_id_by_harness
            .set(HarnessId::Codex, None);
        let codex_id = "preset_default_codex";
        s.settings_delete_preset(codex_id);
        assert!(s.settings.presets.presets.iter().any(|p| p.id == codex_id));
        assert!(
            s.settings
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("travel-laptop isn't connected")
        );
        s.settings_refresh_models();
        assert!(!s.settings.models_refreshing);
        s.settings.error = None;
        s.settings_choose_host(None);
        s.settings.presets = HarnessPresetSettings::seeded();
        s.settings.presets_loaded = true;

        // Only the newest revision's reply lands; older replies and old fences are dropped.
        s.settings_make_default_preset("preset_default_claude");
        let first = s.settings.preset_ui.revision;
        s.settings_make_default_preset(codex_id);
        let second = s.settings.preset_ui.revision;
        assert!(second > first);
        let stale_id = s
            .settings
            .host
            .fence(&format!("settings:presets_save:{first}"));
        let mut older = HarnessPresetSettings::seeded();
        older.presets.retain(|p| p.id != codex_id);
        s.settings_on_net_reply(
            &stale_id,
            true,
            Some(serde_json::to_value(&older).unwrap()),
            None,
        );
        assert!(s.settings.presets.presets.iter().any(|p| p.id == codex_id));
        let current_id = s
            .settings
            .host
            .fence(&format!("settings:presets_save:{second}"));
        let mut current = HarnessPresetSettings::seeded();
        current.presets[0].name = "Peer patched".into();
        s.settings_on_net_reply(
            &current_id,
            true,
            Some(serde_json::to_value(&current).unwrap()),
            None,
        );
        assert_eq!(s.settings.presets.presets[0].name, "Peer patched");
    }
}
