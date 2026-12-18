//! Settings › Bots: the bot list, the full Vue `BotSettings` / `BotEditorSettings`
//! editor, project selection, memory, voice, Discord and restart prompts.
//!
//! Core bot reads and writes go through the page's existing `settings_get` /
//! `settings_send` paths so the host-routing layer applies unchanged. Requests
//! introduced here (host projects, Discord status/token, bot state and restart)
//! are host-scoped and pinned: a reply is never applied after a host change,
//! reconnect or sign-in change, and no write is replayed. A token draft is only
//! held while it is being entered and is cleared as soon as it is sent.

use std::collections::{HashMap, HashSet};

use patterm_protocol::bots::{
    ASSISTANT_BOT_ID, Bot, BotAvatar, BotAvatarKind, BotState, BotVoiceAcknowledgements,
    BotVoiceName, BotVoiceProfile, DiscordBotStatus, DiscordState,
};
use patterm_protocol::harnesses::{
    FaceColor, FaceEyes, FaceFinish, FaceHat, FaceIdle, FaceMarking, FaceMouth, FaceShape,
    HarnessId, ProfileLook,
};
use patterm_protocol::projects::ProjectKind;
use rune::{FileDialogError, FileHandle, TextEdit, Tx};
use rune_kit::SelectState;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::net::NetCommand;

use super::super::hosts::{HostList, HostPin};
use super::super::{AppState, ConnState, Tab, url_encode_component, uuid};
use super::SettingsSection;

pub const CUSTOM_MODEL: &str = "__custom__";
pub const DEFAULT_MODEL: &str = "";
pub const MEMORY_BUDGETS: [u32; 3] = [2000, 4000, 8000];
pub const EMOJI: [&str; 10] = ["🦊", "🐙", "🦉", "🐢", "🤖", "🌱", "⚡", "🧠", "🎩", "🍄"];
const MAX_PICTURE_BYTES: usize = 64 * 1024;
const MAX_PICTURE_DATA_URL: usize = (MAX_PICTURE_BYTES * 4).div_ceil(3) + 64;
/// Source files are copied once and rasterised in a bounded worker, never read
/// unbounded on the UI thread.
const MAX_PICTURE_SOURCE_BYTES: u64 = 16 * 1024 * 1024;

/// Which user projects a bot reaches, as the editor offers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotPurviewDraft {
    None,
    Named,
    All,
}

impl BotPurviewDraft {
    pub fn index(self) -> usize {
        match self {
            Self::None => 0,
            Self::Named => 1,
            Self::All => 2,
        }
    }
}

/// The Vue `FaceMaker` part tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FacePart {
    Body,
    Face,
    Hat,
    Motion,
}

impl FacePart {
    pub fn index(self) -> usize {
        match self {
            Self::Body => 0,
            Self::Face => 1,
            Self::Hat => 2,
            Self::Motion => 3,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ModelDraft {
    pub harness: HarnessId,
    /// `""` for the harness default, a catalogued model ID, or [`CUSTOM_MODEL`].
    pub model_choice: String,
    pub custom_model: TextEdit,
    /// `""` for the model default.
    pub reasoning: String,
    /// `""` for the harness default, `"default"` for Standard, or a tier ID.
    pub service_tier: String,
}

/// One bot's `BotEditorSettings.vue` draft state.
#[derive(Clone)]
pub struct BotEditor {
    pub bot_id: String,
    /// Distinguishes this opening of the bot page from a later reopen of the same bot.
    pub session: u64,
    /// The host the page was opened for; its bot-specific reads/writes go only there.
    pub pin: HostPin,
    pub name: TextEdit,
    pub about: TextEdit,
    pub name_error: Option<String>,
    pub avatar_kind: BotAvatarKind,
    pub avatar_part: FacePart,
    pub custom_emoji: TextEdit,
    pub avatar_error: Option<String>,
    pub picture_busy: bool,
    pub model: ModelDraft,
    pub model_error: Option<String>,
    pub purview_kind: BotPurviewDraft,
    pub project_ids: Vec<String>,
    pub token: TextEdit,
    pub discord_ids: TextEdit,
    pub discord_status: Option<DiscordBotStatus>,
    pub discord_status_loading: bool,
    pub discord_error: Option<String>,
    pub discord_token_busy: bool,
    pub copy_select: SelectState,
    pub model_select: SelectState,
    pub reasoning_select: SelectState,
    pub speed_select: SelectState,
    pub memory_select: SelectState,
    pub voice_select: SelectState,
}

impl std::fmt::Debug for BotEditor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotEditor")
            .field("bot_id", &self.bot_id)
            .field("pin", &self.pin)
            .field("name", &self.name)
            .field("about", &self.about)
            .field("name_error", &self.name_error)
            .field("avatar_kind", &self.avatar_kind)
            .field("avatar_part", &self.avatar_part)
            .field("session", &self.session)
            .field("custom_emoji", &self.custom_emoji)
            .field("avatar_error", &self.avatar_error)
            .field("picture_busy", &self.picture_busy)
            .field("model", &self.model)
            .field("model_error", &self.model_error)
            .field("purview_kind", &self.purview_kind)
            .field("project_ids", &self.project_ids)
            .field("token", &"[redacted]")
            .field("discord_ids", &self.discord_ids)
            .field("discord_status", &self.discord_status)
            .field("discord_status_loading", &self.discord_status_loading)
            .field("discord_error", &self.discord_error)
            .field("discord_token_busy", &self.discord_token_busy)
            .finish_non_exhaustive()
    }
}

/// The Add bot dialog (`BotSettings.vue`).
#[derive(Clone, Debug)]
pub struct AddBotDialog {
    pub name: TextEdit,
    pub harness: HarnessId,
    pub error: Option<String>,
    pub creating: bool,
}

impl AddBotDialog {
    fn new(harness: HarnessId) -> Self {
        Self {
            name: TextEdit::new(""),
            harness,
            error: None,
            creating: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotProject {
    pub id: String,
    pub name: String,
}

/// What a running bot needs before edits apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartNeed {
    Harness,
    Settings,
}

impl RestartNeed {
    pub fn label(self) -> &'static str {
        match self {
            Self::Harness => "harness",
            Self::Settings => "settings",
        }
    }
}

#[derive(Clone, Debug)]
pub struct RestartOffer {
    pub process_id: String,
    pub need: RestartNeed,
    pub busy: bool,
    pub error: Option<String>,
    pin: HostPin,
}

#[derive(Clone, Debug)]
pub enum BotConfirm {
    DeleteBot {
        id: String,
        name: String,
        pin: HostPin,
    },
    RemoveDiscordToken {
        id: String,
        name: String,
        pin: HostPin,
    },
}

#[derive(Default)]
struct SaveQueue {
    in_flight: bool,
    pending: bool,
    in_flight_offers: Vec<(String, RestartNeed)>,
    pending_offers: Vec<(String, RestartNeed)>,
}

#[derive(Clone)]
struct RestartProbe {
    bot_id: String,
    need: RestartNeed,
    pin: HostPin,
}

#[derive(Clone)]
struct DiscordStatusRequest {
    seq: u64,
    bot_id: String,
    pin: HostPin,
}

struct DiscordTokenRequest {
    seq: u64,
    bot_id: String,
    pin: HostPin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestartStage {
    Subscribing,
    TakingControl,
    Restarting,
}

#[derive(Clone)]
struct RestartFlow {
    token: String,
    bot_id: String,
    process_id: String,
    fresh: bool,
    pin: HostPin,
    stage: RestartStage,
    subscribed: bool,
    cancelled: bool,
}

#[derive(Clone)]
struct PictureRequest {
    seq: u64,
    bot_id: String,
    session: u64,
    pin: HostPin,
}

/// Transient Bots settings state: drafts, queued writes, pinned host requests and prompts.
pub struct BotsUi {
    pub user_name: TextEdit,
    pub voices: Vec<String>,
    pub add: Option<AddBotDialog>,
    pub confirm: Option<BotConfirm>,
    pub projects: Vec<BotProject>,
    projects_pin: Option<HostPin>,
    projects_seq: u64,
    pub(crate) restarts: HashMap<String, RestartOffer>,
    save: SaveQueue,
    probes: HashMap<u64, RestartProbe>,
    discord_status_req: Option<DiscordStatusRequest>,
    discord_poll_at: Option<f64>,
    discord_poll_bot: Option<String>,
    discord_token_req: Option<DiscordTokenRequest>,
    picture_req: Option<PictureRequest>,
    restart_flow: Option<RestartFlow>,
    refresh_discord_after_save: HashSet<String>,
    seq: u64,
    editor_seq: u64,
}

impl BotsUi {
    pub fn live() -> Self {
        Self {
            user_name: TextEdit::new(""),
            voices: Vec::new(),
            add: None,
            confirm: None,
            projects: Vec::new(),
            projects_pin: None,
            projects_seq: 0,
            restarts: HashMap::new(),
            save: SaveQueue::default(),
            probes: HashMap::new(),
            discord_status_req: None,
            discord_poll_at: None,
            discord_poll_bot: None,
            discord_token_req: None,
            picture_req: None,
            restart_flow: None,
            refresh_discord_after_save: HashSet::new(),
            seq: 0,
            editor_seq: 0,
        }
    }

    pub fn demo() -> Self {
        let mut ui = Self::live();
        ui.voices = BotVoiceName::ALL
            .into_iter()
            .map(|v| v.as_str().to_owned())
            .collect();
        ui
    }

    pub fn has_modal_open(&self) -> bool {
        self.add.is_some() || self.confirm.is_some()
    }

    pub fn text_focused(&self) -> bool {
        self.user_name.focused || self.add.as_ref().is_some_and(|a| a.name.focused)
    }

    pub fn restart(&self, id: &str) -> Option<&RestartOffer> {
        self.restarts.get(id)
    }

    #[cfg(test)]
    pub(crate) fn picture_request_seq(&self) -> Option<u64> {
        self.picture_req.as_ref().map(|request| request.seq)
    }

    pub fn confirm_prompt(&self) -> Option<(String, String, String)> {
        self.confirm.as_ref().map(|c| match c {
            BotConfirm::DeleteBot { name, .. } => (
                format!("Delete {name}?"),
                "Its conversation stops, and its helpers keep running in their projects.".into(),
                "Delete".into(),
            ),
            BotConfirm::RemoveDiscordToken { .. } => (
                "Remove the saved Discord bot token?".into(),
                "The bot disconnects from Discord.".into(),
                "Remove".into(),
            ),
        })
    }

    fn next_token(&mut self) -> u64 {
        self.seq = self.seq.wrapping_add(1).max(1);
        self.seq
    }

    fn next_editor_session(&mut self) -> u64 {
        self.editor_seq = self.editor_seq.wrapping_add(1).max(1);
        self.editor_seq
    }
}

impl std::fmt::Debug for BotsUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotsUi")
            .field("voices", &self.voices.len())
            .field("add", &self.add.is_some())
            .field("confirm", &self.confirm.is_some())
            .field("projects", &self.projects.len())
            .field("restarts", &self.restarts.len())
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BotsResponse {
    #[serde(default)]
    bots: Vec<Value>,
    #[serde(default)]
    user_name: Option<Value>,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    voices: Vec<Value>,
    #[serde(default)]
    remote: Vec<Value>,
}

fn parse_bot_list(list: Vec<Value>) -> Vec<Bot> {
    list.into_iter()
        .filter_map(|v| serde_json::from_value::<Bot>(v).ok())
        .collect()
}

fn parse_bots_response(value: &Value) -> Option<BotsResponse> {
    serde_json::from_value(value.clone()).ok()
}

fn parse_bot_state(value: &Value) -> Option<BotState> {
    serde_json::from_value(value.clone()).ok()
}

fn parse_discord_status(value: &Value) -> Option<DiscordBotStatus> {
    serde_json::from_value(value.clone()).ok()
}

fn voices_from(items: Vec<Value>) -> Vec<String> {
    items
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn parse_optional_name(value: Option<Value>) -> Option<String> {
    value.and_then(|v| v.as_str().map(str::to_owned))
}

/// Whether a harness install advertises voice, falling back to Codex.
pub fn supports_voice(s: &AppState, harness: HarnessId) -> bool {
    s.settings
        .harnesses
        .iter()
        .find(|item| item.harness == harness)
        .and_then(|item| item.capabilities.as_ref())
        .map(|caps| caps.features.voice)
        .unwrap_or(harness == HarnessId::Codex)
}

/// Vue `settingsFrom`'s service-tier capability (installed harness, else Codex).
pub fn supports_service_tier(s: &AppState, harness: HarnessId) -> bool {
    if let Some(caps) = s
        .settings
        .harnesses
        .iter()
        .find(|item| item.harness == harness)
        .and_then(|item| item.capabilities.as_ref())
    {
        return caps.features.service_tier;
    }
    harness == HarnessId::Codex
}

/// Vue `showServiceTier`: without capabilities, any listed tier also shows it.
pub fn show_service_tier(s: &AppState, harness: HarnessId) -> bool {
    s.settings
        .harnesses
        .iter()
        .find(|item| item.harness == harness)
        .and_then(|item| item.capabilities.as_ref())
        .map(|caps| caps.features.service_tier)
        .unwrap_or_else(|| {
            !s.settings.service_tiers_for(harness, None).is_empty() || harness == HarnessId::Codex
        })
}

/// Vue `settingsSummary` for a bot row. The existing `SettingsUiState` model
/// display helpers keep provider labels and speed label rules in step.
pub fn bot_model_summary(s: &AppState, bot: &Bot) -> String {
    let st = &s.settings;
    let mut out = st.model_display(bot.harness, bot.model.as_deref());
    if let Some(reasoning) = bot.reasoning.as_deref().filter(|r| !r.is_empty()) {
        out.push_str(" · ");
        out.push_str(reasoning);
    }
    if let Some(tier) = bot.service_tier.as_deref().filter(|t| !t.is_empty()) {
        out.push_str(" · ");
        out.push_str(&st.speed_label(bot.harness, tier));
    }
    out
}

/// Vue `builtinReasoning`: only Claude's built-in fallback levels are known
/// when a harness has no catalogue model.
pub fn reasoning_for(
    s: &AppState,
    harness: HarnessId,
    model_choice: &str,
    custom_model: &str,
) -> Vec<String> {
    if model_choice == DEFAULT_MODEL {
        return Vec::new();
    }
    let chosen = if model_choice == CUSTOM_MODEL {
        custom_model.trim()
    } else {
        model_choice
    };
    if let Some(entry) = s
        .settings
        .models_for(harness)
        .iter()
        .find(|entry| entry.id == chosen)
    {
        return entry.reasoning.clone();
    }
    if harness == HarnessId::Claude {
        return ["low", "medium", "high", "xhigh", "max"]
            .into_iter()
            .map(str::to_owned)
            .collect();
    }
    Vec::new()
}

pub fn reasoning_options(s: &AppState, draft: &ModelDraft) -> Vec<String> {
    let levels = reasoning_for(
        s,
        draft.harness,
        &draft.model_choice,
        &draft.custom_model.text,
    );
    let mut options = Vec::new();
    options.push(String::new());
    for level in &levels {
        if !options.contains(level) {
            options.push(level.clone());
        }
    }
    if !draft.reasoning.is_empty() && !options.contains(&draft.reasoning) {
        options.push(draft.reasoning.clone());
    }
    options
}

pub fn speed_options(s: &AppState, draft: &ModelDraft) -> Vec<(String, String)> {
    let chosen_model = if draft.model_choice == DEFAULT_MODEL {
        None
    } else if draft.model_choice == CUSTOM_MODEL {
        Some(draft.custom_model.text.trim()).filter(|s| !s.is_empty())
    } else {
        Some(draft.model_choice.as_str())
    };
    let tiers = s.settings.service_tiers_for(draft.harness, chosen_model);
    let mut options = vec![
        (String::new(), "Harness default".into()),
        ("default".into(), "Standard".into()),
    ];
    for tier in tiers {
        options.push((tier.id, tier.label));
    }
    if !draft.service_tier.is_empty()
        && draft.service_tier != "default"
        && !options.iter().any(|(id, _)| id == &draft.service_tier)
    {
        options.push((draft.service_tier.clone(), draft.service_tier.clone()));
    }
    options
}

pub fn model_label(s: &AppState, harness: HarnessId, model_choice: &str, custom: &str) -> String {
    if model_choice == DEFAULT_MODEL {
        return "Harness default (no override)".into();
    }
    if model_choice == CUSTOM_MODEL {
        return if custom.trim().is_empty() {
            "Custom model ID…".into()
        } else {
            custom.trim().to_owned()
        };
    }
    s.settings
        .models_for(harness)
        .iter()
        .find(|m| m.id == model_choice)
        .map(|m| match &m.provider {
            Some(provider) => format!("{} ({provider})", m.label),
            None => m.label.clone(),
        })
        .unwrap_or_else(|| model_choice.to_owned())
}

fn fields_from_bot(s: &AppState, bot: &Bot) -> ModelDraft {
    let known = bot.model.as_deref().is_some_and(|id| {
        s.settings
            .models_for(bot.harness)
            .iter()
            .any(|m| m.id == id)
    });
    let (model_choice, custom) = match bot.model.as_deref() {
        None => (DEFAULT_MODEL.to_owned(), String::new()),
        Some(id) if known => (id.to_owned(), String::new()),
        Some(id) => (CUSTOM_MODEL.to_owned(), id.to_owned()),
    };
    ModelDraft {
        harness: bot.harness,
        model_choice,
        custom_model: TextEdit::new(custom),
        reasoning: bot.reasoning.clone().unwrap_or_default(),
        service_tier: bot.service_tier.clone().unwrap_or_default(),
    }
}

/// Vue `settingsFrom(fields, supportsServiceTier)`.
fn profile_from_draft(
    s: &AppState,
    draft: &ModelDraft,
) -> Result<(Option<String>, Option<String>, Option<String>), String> {
    let model = if draft.model_choice == DEFAULT_MODEL {
        None
    } else if draft.model_choice == CUSTOM_MODEL {
        let trimmed = draft.custom_model.text.trim().to_owned();
        if trimmed.is_empty() {
            return Err("Enter a custom model ID.".into());
        }
        Some(trimmed)
    } else {
        Some(draft.model_choice.clone())
    };
    let reasoning = if model.is_none() {
        None
    } else {
        Some(draft.reasoning.trim().to_owned()).filter(|r| !r.is_empty())
    };
    let service_tier = if supports_service_tier(s, draft.harness) {
        Some(draft.service_tier.trim().to_owned()).filter(|t| !t.is_empty())
    } else {
        None
    };
    Ok((model, reasoning, service_tier))
}

fn restart_need(before: &Bot, after: &Bot) -> Option<RestartNeed> {
    if before.harness != after.harness {
        return Some(RestartNeed::Harness);
    }
    let changed = before.model != after.model
        || before.reasoning != after.reasoning
        || before.service_tier != after.service_tier
        || before.instructions != after.instructions
        || before.discord.enabled != after.discord.enabled;
    changed.then_some(RestartNeed::Settings)
}

fn single_emoji(value: &str) -> bool {
    let text = value.trim();
    if text.is_empty() || text.encode_utf16().count() > 32 || text.chars().any(char::is_whitespace)
    {
        return false;
    }
    // One base pictograph, allowing variation selectors, skin tones, ZWJ joins,
    // keycap combining marks and a regional-indicator flag pair.
    let mut segments = 0usize;
    let mut regional = 0usize;
    let mut join_next = false;
    let mut after_regional = false;
    for ch in text.chars() {
        let cp = ch as u32;
        if ch == '\u{200d}' {
            join_next = true;
            after_regional = false;
            continue;
        }
        if ch == '\u{fe0f}'
            || ch == '\u{fe0e}'
            || ch == '\u{20e3}'
            || (0x1f3fb..=0x1f3ff).contains(&cp)
        {
            continue;
        }
        if (0x1f1e6..=0x1f1ff).contains(&cp) {
            if after_regional && regional == 1 {
                regional += 1;
            } else {
                regional = 1;
                segments += 1;
            }
            after_regional = true;
            join_next = false;
            continue;
        }
        after_regional = false;
        let pictographic = matches!(cp,
            0x1f000..=0x1faff
            | 0x2600..=0x27bf
            | 0x2300..=0x23ff
            | 0x2b00..=0x2bff
            | 0x2190..=0x21ff
            | 0x25a0..=0x25ff
        );
        if !pictographic {
            return false;
        }
        if !join_next {
            segments += 1;
        }
        join_next = false;
    }
    segments == 1
}

fn parse_discord_ids(text: &str) -> Result<Vec<String>, String> {
    let mut ids = Vec::new();
    for raw in text.split(|c: char| c.is_whitespace() || c == ',') {
        let id = raw.trim();
        if id.is_empty() {
            continue;
        }
        if !(15..=22).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_digit()) {
            let shown: String = id.chars().take(40).collect();
            return Err(format!(
                "'{shown}' isn't a Discord user ID. Turn on Developer Mode in Discord, then right-click your name and choose Copy User ID."
            ));
        }
        if !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }
    if ids.len() > 20 {
        return Err("List at most 20 Discord user IDs.".into());
    }
    Ok(ids)
}

fn random_seed(seed: u64) -> u64 {
    let mut state = seed.wrapping_add(0x9e3779b97f4a7c15);
    state = (state ^ (state >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    state = (state ^ (state >> 27)).wrapping_mul(0x94d049bb133111eb);
    state ^ (state >> 31)
}

fn pick<T: Copy>(next: &mut impl FnMut() -> u64, list: &[T]) -> T {
    let n = list.len() as u64;
    list[((*next)() % n.max(1)) as usize]
}

fn random_look(seed: u64) -> ProfileLook {
    let mut state = random_seed(seed);
    let mut next = || {
        state = state.wrapping_add(0x6D2B79F5);
        let mut t = state;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        t ^ (t >> 14)
    };
    let hues = [
        FaceColor::Red,
        FaceColor::Orange,
        FaceColor::Amber,
        FaceColor::Yellow,
        FaceColor::Lime,
        FaceColor::Green,
        FaceColor::Teal,
        FaceColor::Cyan,
        FaceColor::Sky,
        FaceColor::Blue,
        FaceColor::Indigo,
        FaceColor::Violet,
        FaceColor::Purple,
        FaceColor::Pink,
    ];
    let color = if next() % 10 == 0 {
        pick(&mut next, &[FaceColor::White, FaceColor::Graphite])
    } else {
        pick(&mut next, &hues)
    };
    let shapes = [
        FaceShape::Circle,
        FaceShape::Squircle,
        FaceShape::Egg,
        FaceShape::Pill,
        FaceShape::Tall,
        FaceShape::Ghost,
        FaceShape::Blob,
        FaceShape::Hex,
        FaceShape::Drop,
    ];
    let finishes = [
        FaceFinish::Soft,
        FaceFinish::Flat,
        FaceFinish::Glossy,
        FaceFinish::Glow,
    ];
    let markings = [
        FaceMarking::None,
        FaceMarking::Freckles,
        FaceMarking::Spot,
        FaceMarking::Stripe,
        FaceMarking::Split,
        FaceMarking::Belly,
    ];
    let eyes = [
        FaceEyes::Dots,
        FaceEyes::Wide,
        FaceEyes::Sparkle,
        FaceEyes::Happy,
        FaceEyes::Line,
        FaceEyes::Sleepy,
        FaceEyes::Wink,
        FaceEyes::Angry,
        FaceEyes::Glasses,
        FaceEyes::Shades,
        FaceEyes::Visor,
        FaceEyes::Cyclops,
    ];
    let mouths = [
        FaceMouth::None,
        FaceMouth::Smile,
        FaceMouth::Grin,
        FaceMouth::Open,
        FaceMouth::Flat,
        FaceMouth::Cat,
        FaceMouth::Tongue,
        FaceMouth::Fangs,
    ];
    let hats = [
        FaceHat::None,
        FaceHat::Antenna,
        FaceHat::Ears,
        FaceHat::Bunny,
        FaceHat::Horns,
        FaceHat::Sprout,
        FaceHat::Tuft,
        FaceHat::Cap,
        FaceHat::Beanie,
        FaceHat::Crown,
        FaceHat::Halo,
        FaceHat::Party,
        FaceHat::Phones,
    ];
    let idles = [
        FaceIdle::Still,
        FaceIdle::Blink,
        FaceIdle::Glance,
        FaceIdle::Bob,
    ];
    ProfileLook {
        color,
        shape: pick(&mut next, &shapes),
        finish: if next() % 100 < 55 {
            FaceFinish::Soft
        } else {
            pick(&mut next, &finishes)
        },
        marking: if next() % 100 < 65 {
            FaceMarking::None
        } else {
            pick(&mut next, &markings[1..])
        },
        eyes: pick(&mut next, &eyes),
        mouth: if next() % 100 < 30 {
            FaceMouth::None
        } else {
            pick(&mut next, &mouths[1..])
        },
        cheeks: next() % 100 < 35,
        hat: if next() % 100 < 35 {
            FaceHat::None
        } else {
            pick(&mut next, &hats[1..])
        },
        accent: pick(&mut next, &hues),
        idle: pick(&mut next, &idles),
    }
}

impl AppState {
    fn settings_bots_live(&self) -> bool {
        self.conn == ConnState::Live && self.settings_live()
    }

    fn settings_bots_can_edit(&mut self) -> bool {
        if self.conn == ConnState::Demo {
            return true;
        }
        if !self.settings_bots_live() {
            return false;
        }
        if !self.settings.bots_loaded {
            self.settings.error = Some("Still loading bots — retrying from server".into());
            self.settings_get("bots", "/api/settings/bots");
            return false;
        }
        true
    }

    /// Apply a local bot change and queue the latest full-list save. Returns whether
    /// the bot changed.
    fn settings_bots_mutate(&mut self, bot_id: &str, apply: impl FnOnce(&mut Bot)) -> bool {
        if !self.settings_bots_can_edit() {
            return false;
        }
        let Some(index) = self.settings.bots.iter().position(|b| b.id == bot_id) else {
            return false;
        };
        let before = self.settings.bots[index].clone();
        apply(&mut self.settings.bots[index]);
        let after = self.settings.bots[index].clone();
        if before == after {
            return false;
        }
        let need = restart_need(&before, &after);
        let offer = if after.enabled {
            need.map(|need| (bot_id.to_owned(), need))
        } else {
            None
        };
        self.settings.error = None;
        self.settings_bots_queue_save(offer);
        true
    }

    fn settings_bots_queue_save(&mut self, offer: Option<(String, RestartNeed)>) {
        if self.conn == ConnState::Demo {
            if let Some((bot_id, need)) = offer {
                self.settings_bots_offer_demo(&bot_id, need);
            }
            return;
        }
        if !self.settings_bots_live() {
            return;
        }
        let ui = &mut self.settings.bots_ui;
        if let Some(offer) = offer {
            ui.save.pending_offers.push(offer);
        }
        if ui.save.in_flight {
            ui.save.pending = true;
            return;
        }
        self.settings_bots_send_save();
    }

    fn settings_bots_send_save(&mut self) {
        if !self.settings_bots_live() {
            return;
        }
        if !self.settings.bots_loaded {
            return;
        }
        let body = json!({
            "bots": self.settings.bots,
            "revision": self.settings.bots_revision,
            "userName": self.settings.bot_user_name,
        });
        let ui = &mut self.settings.bots_ui;
        ui.save.in_flight = true;
        ui.save.pending = false;
        ui.save.in_flight_offers = std::mem::take(&mut ui.save.pending_offers);
        self.settings_send(NetCommand::HttpPut {
            id: "settings:bots_save".into(),
            path: "/api/settings/bots".into(),
            body: Some(body),
        });
    }

    fn settings_bots_offer_demo(&mut self, bot_id: &str, need: RestartNeed) {
        let Some(bot) = self.settings.bots.iter().find(|b| b.id == bot_id) else {
            return;
        };
        if !bot.enabled {
            return;
        }
        let existing = self.settings.bots_ui.restarts.get(bot_id);
        let combined = if existing.is_some_and(|r| r.need == RestartNeed::Harness) {
            RestartNeed::Harness
        } else {
            need
        };
        let pin = self.settings.host.pin();
        self.settings.bots_ui.restarts.insert(
            bot_id.to_owned(),
            RestartOffer {
                process_id: format!("bot_proc_{bot_id}"),
                need: combined,
                busy: false,
                error: None,
                pin,
            },
        );
    }

    fn settings_bots_apply_saved(&mut self, saved: BotsResponse, authoritatively: bool) {
        if authoritatively {
            self.settings.bots = parse_bot_list(saved.bots);
            self.settings.bot_user_name = parse_optional_name(saved.user_name);
            let name = self.settings.bot_user_name.clone().unwrap_or_default();
            if !self.settings.bots_ui.user_name.focused {
                self.settings.bots_ui.user_name = TextEdit::new(name);
            }
        }
        if let Some(revision) = saved.revision {
            self.settings.bots_revision = Some(revision);
        }
        self.settings.bots_loaded = true;
        if authoritatively {
            self.settings_bots_validate_editor();
        }
    }

    fn settings_bots_validate_editor(&mut self) {
        if let Some(id) = self
            .settings
            .bot_editor
            .as_ref()
            .map(|ed| ed.bot_id.clone())
            && !self.settings.bots.iter().any(|b| b.id == id)
        {
            self.settings.bot_editor = None;
            self.settings_bots_cancel_editor_requests();
        }
    }

    fn settings_bots_reset_save_queue(&mut self) {
        let ui = &mut self.settings.bots_ui;
        ui.save = SaveQueue::default();
        ui.probes.clear();
        ui.refresh_discord_after_save.clear();
    }

    fn settings_bots_cancel_editor_requests(&mut self) {
        let ui = &mut self.settings.bots_ui;
        ui.discord_status_req = None;
        ui.discord_poll_at = None;
        ui.discord_poll_bot = None;
        ui.discord_token_req = None;
        ui.picture_req = None;
        ui.projects.clear();
        ui.projects_pin = None;
        ui.projects_seq = 0;
    }

    /// Drop every transient piece of the bot editor: a host change, sign-in change
    /// or leaving Settings must not leave a draft, token, open prompt or owed reply.
    fn settings_bots_reset_editor(&mut self) {
        self.settings.bot_editor = None;
        self.settings.bots_ui.add = None;
        self.settings.bots_ui.confirm = None;
        self.settings.bots_ui.restarts.clear();
        self.settings.bots_ui.refresh_discord_after_save.clear();
        self.settings_bots_cancel_editor_requests();
        if let Some(flow) = self.settings.bots_ui.restart_flow.as_mut() {
            flow.cancelled = true;
            // If control was already acquired and the socket is still connected,
            // release it below; never replay a restart.
            if self.conn != ConnState::Live {
                self.settings.bots_ui.restart_flow = None;
            }
        }
        if let Some(flow) = self.settings.bots_ui.restart_flow.clone()
            && flow.subscribed
            && self.conn == ConnState::Live
            && flow.stage != RestartStage::Restarting
        {
            self.settings_bots_send_unsubscribe(&flow);
        }
    }

    pub(super) fn settings_bots_leave_restart(&mut self) {
        if let Some(flow) = self.settings.bots_ui.restart_flow.take() {
            self.settings_bots_send_unsubscribe(&flow);
        }
    }

    fn settings_bots_send_unsubscribe(&self, flow: &RestartFlow) {
        if !self.settings_bots_live() || !self.settings.host.holds(&flow.pin) {
            return;
        }
        if let Some(net) = &self.net {
            net.send(NetCommand::Rpc {
                id: self
                    .settings
                    .host
                    .fence(&format!("settings:{}:unsub", flow.token)),
                tool: "patterm:terminal:subscribe".into(),
                arguments: json!({ "process_id": flow.process_id, "subscribed": false }),
            });
        }
    }

    pub fn settings_bot_user_name_edit(&mut self) -> &mut TextEdit {
        &mut self.settings.bots_ui.user_name
    }

    pub fn settings_bot_editor_mut(&mut self) -> Option<&mut BotEditor> {
        self.settings.bot_editor.as_mut()
    }

    // ── List / opening ─────────────────────────────────────────────────────

    pub fn settings_add_bot(&mut self) {
        let default_harness = self
            .settings
            .presets
            .default_preset_id_by_harness
            .claude
            .as_deref()
            .and_then(|id| {
                self.settings
                    .presets
                    .presets
                    .iter()
                    .find(|preset| preset.id == id)
                    .map(|preset| preset.harness)
            })
            .unwrap_or(HarnessId::Claude);
        self.settings.bots_ui.add = Some(AddBotDialog::new(default_harness));
    }

    pub fn settings_close_bot_add(&mut self) {
        self.settings.bots_ui.add = None;
    }

    pub fn settings_add_bot_choose_harness(&mut self, harness: HarnessId) {
        if let Some(add) = self.settings.bots_ui.add.as_mut() {
            add.harness = harness;
        }
    }

    pub fn settings_bot_create(&mut self) {
        if !self.settings_bots_can_edit() {
            return;
        }
        let Some(add) = self.settings.bots_ui.add.as_ref() else {
            return;
        };
        if add.creating {
            return;
        }
        let name = add.name.text.trim().to_owned();
        let harness = add.harness;
        if name.is_empty() {
            if let Some(add) = self.settings.bots_ui.add.as_mut() {
                add.error = Some("Give the bot a name.".into());
            }
            return;
        }
        if name.encode_utf16().count() > 40 {
            if let Some(add) = self.settings.bots_ui.add.as_mut() {
                add.error = Some("A bot name has at most 40 characters.".into());
            }
            return;
        }
        if self
            .settings
            .bots
            .iter()
            .any(|bot| bot.name.to_lowercase() == name.to_lowercase())
        {
            if let Some(add) = self.settings.bots_ui.add.as_mut() {
                add.error = Some(format!("A bot named '{name}' already exists."));
            }
            return;
        }
        if self.settings.bots.len() >= 21 {
            if let Some(add) = self.settings.bots_ui.add.as_mut() {
                add.error = Some("At most 21 bots are allowed.".into());
            }
            return;
        }
        let default_preset = self
            .settings
            .presets
            .default_preset_id_by_harness
            .get(harness)
            .and_then(|id| {
                self.settings
                    .presets
                    .presets
                    .iter()
                    .find(|preset| preset.id == id)
            });
        let (model, reasoning, service_tier) = match default_preset {
            Some(preset) => {
                let draft = ModelDraft {
                    harness,
                    model_choice: match preset.model.as_deref() {
                        None => DEFAULT_MODEL.to_owned(),
                        Some(id)
                            if self.settings.models_for(harness).iter().any(|m| m.id == id) =>
                        {
                            id.to_owned()
                        }
                        Some(_) => CUSTOM_MODEL.to_owned(),
                    },
                    custom_model: TextEdit::new(
                        if self
                            .settings
                            .models_for(harness)
                            .iter()
                            .any(|m| Some(m.id.as_str()) == preset.model.as_deref())
                        {
                            ""
                        } else {
                            preset.model.as_deref().unwrap_or("")
                        },
                    ),
                    reasoning: preset.reasoning.clone().unwrap_or_default(),
                    service_tier: preset.service_tier.clone().unwrap_or_default(),
                };
                match profile_from_draft(self, &draft) {
                    Ok(profile) => profile,
                    Err(error) => {
                        if let Some(add) = self.settings.bots_ui.add.as_mut() {
                            add.error = Some(error);
                        }
                        return;
                    }
                }
            }
            None => (None, None, None),
        };
        let id = format!("bot_{}", uuid::new_v4());
        let seed = id.bytes().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100000001b3)
        });
        let bot = Bot {
            id: id.clone(),
            name,
            host: None,
            harness,
            model,
            reasoning,
            service_tier,
            avatar: BotAvatar {
                kind: BotAvatarKind::Face,
                look: random_look(seed),
                emoji: None,
                picture: None,
            },
            purview: patterm_protocol::bots::BotPurview::None,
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
        };
        self.settings.bots.push(bot);
        self.settings.bots_ui.add = None;
        self.settings_bots_queue_save(None);
        self.settings_edit_bot(&id);
    }

    pub fn settings_toggle_bot(&mut self, id: &str) {
        let _ = self.settings_bots_mutate(id, |bot| bot.enabled = !bot.enabled);
    }

    pub fn settings_set_bot_enabled(&mut self, id: &str, enabled: bool) {
        let _ = self.settings_bots_mutate(id, |bot| bot.enabled = enabled);
    }

    pub fn settings_edit_bot(&mut self, id: &str) {
        let Some(bot) = self.settings.bots.iter().find(|bot| bot.id == id).cloned() else {
            return;
        };
        self.settings.bots_ui.confirm = None;
        let pin = self.settings.host.pin();
        let model = fields_from_bot(self, &bot);
        let custom_emoji = bot
            .avatar
            .emoji
            .as_deref()
            .filter(|emoji| !EMOJI.contains(emoji))
            .unwrap_or_default()
            .to_owned();
        let purview_kind = match bot.purview {
            patterm_protocol::bots::BotPurview::None => BotPurviewDraft::None,
            patterm_protocol::bots::BotPurview::All => BotPurviewDraft::All,
            patterm_protocol::bots::BotPurview::Projects { .. } => BotPurviewDraft::Named,
        };
        let project_ids = match &bot.purview {
            patterm_protocol::bots::BotPurview::Projects { project_ids } => project_ids.clone(),
            _ => Vec::new(),
        };
        let session = self.settings.bots_ui.next_editor_session();
        self.settings.bot_editor = Some(BotEditor {
            bot_id: id.to_owned(),
            session,
            pin: pin.clone(),
            name: TextEdit::new(bot.name.clone()),
            about: TextEdit::new(bot.instructions.clone()),
            name_error: None,
            avatar_kind: bot.avatar.kind,
            avatar_part: FacePart::Body,
            custom_emoji: TextEdit::new(custom_emoji),
            avatar_error: None,
            picture_busy: false,
            model,
            model_error: None,
            purview_kind,
            project_ids,
            token: TextEdit::new(""),
            discord_ids: TextEdit::new(bot.discord.allowed_user_ids.join(", ")),
            discord_status: None,
            discord_status_loading: false,
            discord_error: None,
            discord_token_busy: false,
            copy_select: SelectState::default(),
            model_select: SelectState::default(),
            reasoning_select: SelectState::default(),
            speed_select: SelectState::default(),
            memory_select: SelectState::default(),
            voice_select: SelectState::default(),
        });
        self.settings_bots_cancel_editor_requests();
        self.settings.bots_ui.projects_pin = Some(pin.clone());
        if pin.host.is_some() {
            self.settings_bots_fetch_host_projects(pin);
        } else {
            self.settings_bots_refresh_discord();
        }
    }

    pub fn settings_close_bot_editor(&mut self) {
        self.settings.bot_editor = None;
        self.settings_bots_cancel_editor_requests();
    }

    /// Flush debounced text drafts when leaving the page, as Vue's `onBeforeUnmount` does.
    pub fn settings_back_from_bot_page(&mut self) {
        self.settings_bots_flush_editor_drafts();
        self.settings_close_bot_editor();
    }

    fn settings_bots_flush_editor_drafts(&mut self) {
        if self.settings.bot_editor.is_none() {
            return;
        }
        self.settings_bot_save_name();
        self.settings_bot_save_about();
        if self.settings.bot_editor.as_ref().is_some_and(|ed| {
            ed.model.model_choice == CUSTOM_MODEL && !ed.model.custom_model.text.trim().is_empty()
        }) {
            self.settings_bot_save_custom_model();
        }
        self.settings_bot_save_discord_users();
        self.settings_bot_save_user_name();
    }

    pub(crate) fn settings_bots_on_catalog_loaded(&mut self) {
        let Some(bot_id) = self
            .settings
            .bot_editor
            .as_ref()
            .map(|ed| ed.bot_id.clone())
        else {
            return;
        };
        let Some(bot) = self.settings.bots.iter().find(|b| b.id == bot_id).cloned() else {
            return;
        };
        let model = fields_from_bot(self, &bot);
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.model = model;
        }
    }

    pub fn settings_bot_cancel_confirm(&mut self) {
        self.settings.bots_ui.confirm = None;
    }

    pub fn settings_bot_request_delete(&mut self, id: &str) {
        if id == ASSISTANT_BOT_ID {
            return;
        }
        let Some(bot) = self.settings.bots.iter().find(|b| b.id == id) else {
            return;
        };
        self.settings.bots_ui.confirm = Some(BotConfirm::DeleteBot {
            id: id.to_owned(),
            name: bot.name.clone(),
            pin: self.settings.host.pin(),
        });
    }

    pub fn settings_delete_bot(&mut self, id: &str) {
        self.settings_bot_request_delete(id);
    }

    pub fn settings_bot_run_confirm(&mut self) {
        let Some(confirm) = self.settings.bots_ui.confirm.take() else {
            return;
        };
        match confirm {
            BotConfirm::DeleteBot { id, pin, .. } => {
                if !self.settings_bots_pin_usable(&pin) {
                    return;
                }
                if id == ASSISTANT_BOT_ID {
                    return;
                }
                self.settings_bot_confirm_delete(&id);
            }
            BotConfirm::RemoveDiscordToken { id, pin, .. } => {
                if !self.settings_bots_pin_usable(&pin) {
                    return;
                }
                self.settings_bots_send_discord_token(&id, None, pin);
            }
        }
    }

    fn settings_bot_confirm_delete(&mut self, id: &str) {
        if !self.settings_bots_can_edit() {
            return;
        }
        self.settings.bots.retain(|bot| bot.id != id);
        self.settings.bots_ui.restarts.remove(id);
        if self
            .settings
            .bot_editor
            .as_ref()
            .is_some_and(|ed| ed.bot_id == id)
        {
            self.settings_close_bot_editor();
        }
        self.settings_bots_queue_save(None);
    }

    pub fn settings_bot_dismiss_restart(&mut self, id: &str) {
        if self
            .settings
            .bots_ui
            .restarts
            .get(id)
            .is_some_and(|offer| offer.busy)
        {
            return;
        }
        self.settings.bots_ui.restarts.remove(id);
    }

    // ── Profile / avatar ───────────────────────────────────────────────────

    pub fn settings_bot_save_user_name(&mut self) {
        let value = self.settings.bots_ui.user_name.text.trim().to_owned();
        let next = (!value.is_empty()).then_some(value);
        if next == self.settings.bot_user_name {
            return;
        }
        if !self.settings_bots_can_edit() {
            return;
        }
        self.settings.bot_user_name = next;
        self.settings.error = None;
        self.settings_bots_queue_save(None);
    }

    pub fn settings_bot_save_name(&mut self) {
        let Some(ed) = self.settings.bot_editor.as_ref() else {
            return;
        };
        let bot_id = ed.bot_id.clone();
        let value = ed.name.text.trim().to_owned();
        if value.is_empty() {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.name_error = Some("Give the bot a name.".into());
            }
            return;
        }
        if value.encode_utf16().count() > 40 {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.name_error = Some("A bot name has at most 40 characters.".into());
            }
            return;
        }
        let duplicate = self
            .settings
            .bots
            .iter()
            .any(|b| b.id != bot_id && b.name.to_lowercase() == value.to_lowercase());
        if duplicate {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.name_error = Some(format!("a bot named '{value}' already exists"));
            }
            return;
        }
        let unchanged = self
            .settings
            .bots
            .iter()
            .find(|b| b.id == bot_id)
            .is_some_and(|b| b.name == value);
        if unchanged {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.name_error = None;
            }
            return;
        }
        if self.settings_bots_mutate(&bot_id, |bot| bot.name = value)
            && let Some(ed) = self.settings.bot_editor.as_mut()
        {
            ed.name_error = None;
        }
    }

    pub fn settings_bot_save_about(&mut self) {
        let Some(ed) = self.settings.bot_editor.as_ref() else {
            return;
        };
        let bot_id = ed.bot_id.clone();
        let value = ed.about.text.trim().to_owned();
        if self
            .settings
            .bots
            .iter()
            .find(|b| b.id == bot_id)
            .is_some_and(|b| b.instructions == value)
        {
            return;
        }
        let _ = self.settings_bots_mutate(&bot_id, |bot| bot.instructions = value);
    }

    pub fn settings_bot_toggle_pinned(&mut self, bot_id: &str) {
        let _ = self.settings_bots_mutate(bot_id, |bot| bot.pinned = !bot.pinned);
    }

    fn settings_bots_set_avatar(
        &mut self,
        apply: impl FnOnce(&mut BotAvatar) -> Result<(), String>,
    ) -> bool {
        let Some(ed) = self.settings.bot_editor.as_ref() else {
            return false;
        };
        let bot_id = ed.bot_id.clone();
        let changed = self.settings_bots_mutate(&bot_id, |bot| {
            let _ = apply(&mut bot.avatar);
        });
        if changed && let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.avatar_error = None;
        }
        changed
    }

    pub fn settings_bot_choose_avatar_kind(&mut self, kind: BotAvatarKind) {
        let Some(ed) = self.settings.bot_editor.as_mut() else {
            return;
        };
        ed.avatar_kind = kind;
        let bot_id = ed.bot_id.clone();
        let Some(bot) = self.settings.bots.iter().find(|b| b.id == bot_id).cloned() else {
            return;
        };
        if kind == BotAvatarKind::Picture && bot.avatar.picture.is_none() {
            return;
        }
        let emoji = if kind == BotAvatarKind::Emoji && bot.avatar.emoji.is_none() {
            Some(EMOJI[0].to_owned())
        } else {
            bot.avatar.emoji.clone()
        };
        let _ = self.settings_bots_set_avatar(move |avatar| {
            avatar.kind = kind;
            if kind == BotAvatarKind::Emoji {
                avatar.emoji = emoji;
            }
            Ok(())
        });
    }

    pub fn settings_bot_shuffle_face(&mut self) {
        let seed = uuid::new_v4().bytes().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100000001b3)
        });
        let look = random_look(seed);
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.avatar_kind = BotAvatarKind::Face;
        }
        let _ = self.settings_bots_set_avatar(move |avatar| {
            avatar.kind = BotAvatarKind::Face;
            avatar.look = look;
            Ok(())
        });
    }

    pub fn settings_bot_pick_avatar_emoji(&mut self, emoji: &str) {
        let emoji = emoji.to_owned();
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.avatar_kind = BotAvatarKind::Emoji;
        }
        let _ = self.settings_bots_set_avatar(move |avatar| {
            avatar.kind = BotAvatarKind::Emoji;
            avatar.emoji = Some(emoji);
            Ok(())
        });
    }

    pub fn settings_bot_custom_emoji_changed(&mut self) {
        let Some(ed) = self.settings.bot_editor.as_ref() else {
            return;
        };
        let value = ed.custom_emoji.text.trim().to_owned();
        if !single_emoji(&value) {
            return;
        }
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.avatar_kind = BotAvatarKind::Emoji;
        }
        let _ = self.settings_bots_set_avatar(move |avatar| {
            avatar.kind = BotAvatarKind::Emoji;
            avatar.emoji = Some(value);
            Ok(())
        });
    }

    pub fn settings_bot_set_avatar_part(&mut self, part: FacePart) {
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.avatar_part = part;
        }
    }

    pub fn settings_bot_update_look(&mut self, change: impl FnOnce(&mut ProfileLook)) {
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.avatar_kind = BotAvatarKind::Face;
        }
        let _ = self.settings_bots_set_avatar(move |avatar| {
            avatar.kind = BotAvatarKind::Face;
            change(&mut avatar.look);
            Ok(())
        });
    }

    pub fn settings_bot_set_picture(&mut self, data_url: Option<String>) {
        let Some(ed) = self.settings.bot_editor.as_ref() else {
            return;
        };
        let bot_id = ed.bot_id.clone();
        let Some(data_url) = data_url else {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.avatar_error = Some("That picture could not be read.".into());
            }
            return;
        };
        if data_url.len() > MAX_PICTURE_DATA_URL || !valid_picture_url(&data_url) {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.avatar_error = Some("That picture could not be read.".into());
            }
            return;
        }
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.avatar_kind = BotAvatarKind::Picture;
        }
        let _ = self.settings_bots_mutate(&bot_id, |bot| {
            bot.avatar.kind = BotAvatarKind::Picture;
            bot.avatar.picture = Some(data_url);
        });
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.avatar_error = None;
        }
    }

    pub fn settings_bot_pick_picture(&mut self, tx: &mut Tx) {
        let Some(ed) = self.settings.bot_editor.as_ref() else {
            return;
        };
        if ed.picture_busy || self.settings.bots_ui.picture_req.is_some() {
            return;
        }
        let bot_id = ed.bot_id.clone();
        let session = ed.session;
        let pin = ed.pin.clone();
        let options = rune::FileDialogOptions {
            title: "Bot picture".into(),
            filters: vec![(
                "Images".into(),
                vec!["png".into(), "jpg".into(), "jpeg".into(), "webp".into()],
            )],
            ..rune::FileDialogOptions::default()
        };
        tx.pick_files(options, move |st: &mut AppState, result, _tx| {
            st.settings_bot_picture_picked(session, bot_id.clone(), pin.clone(), result);
        });
    }

    pub fn settings_bot_picture_picked(
        &mut self,
        session: u64,
        bot_id: String,
        pin: HostPin,
        result: Result<Option<Vec<FileHandle>>, FileDialogError>,
    ) {
        let current =
            self.settings.host.holds(&pin)
                && self.settings.bot_editor.as_ref().is_some_and(|ed| {
                    ed.bot_id == bot_id && ed.session == session && !ed.picture_busy
                })
                && self.settings.bots_ui.picture_req.is_none();
        if !current {
            return;
        }
        let file = match result {
            Ok(Some(files)) => match files.into_iter().next() {
                Some(file) => file,
                None => return,
            },
            Ok(None) => return,
            Err(_) => {
                if let Some(ed) = self.settings.bot_editor.as_mut() {
                    ed.avatar_error = Some("That picture could not be read.".into());
                }
                return;
            }
        };
        let Some(mime) = picture_mime(&file) else {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.avatar_error = Some("That picture could not be read.".into());
            }
            return;
        };
        let file = if file
            .mime()
            .is_some_and(|known| known.eq_ignore_ascii_case(mime))
        {
            file
        } else {
            file.with_mime(mime)
        };
        if file
            .size()
            .is_some_and(|size| size > MAX_PICTURE_SOURCE_BYTES)
        {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.avatar_error = Some("That picture could not be read.".into());
            }
            return;
        }
        if !self.settings_bots_live() {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.avatar_error = Some("No connection to the server.".into());
            }
            return;
        }
        let Some(net) = self.net.clone() else {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.avatar_error = Some("No connection to the server.".into());
            }
            return;
        };
        let seq = self.settings.bots_ui.next_token();
        let request_id = format!("{}{seq}", crate::net::BOT_PICTURE_ID_PREFIX);
        self.settings.bots_ui.picture_req = Some(PictureRequest {
            seq,
            bot_id,
            session,
            pin,
        });
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.picture_busy = true;
            ed.avatar_error = None;
        }
        #[cfg(target_arch = "wasm32")]
        net.prepare_logo(request_id, crate::net::LogoSource::Upload(file));
        #[cfg(not(target_arch = "wasm32"))]
        net.prepare_logo(request_id, file);
    }

    // ── Model ──────────────────────────────────────────────────────────────

    fn settings_bots_save_model(&mut self) {
        let Some(ed) = self.settings.bot_editor.as_ref() else {
            return;
        };
        let bot_id = ed.bot_id.clone();
        let draft = ed.model.clone();
        let Ok((model, reasoning, service_tier)) = profile_from_draft(self, &draft) else {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.model_error = Some("Enter a custom model ID.".into());
            }
            return;
        };
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.model_error = None;
        }
        let _ = self.settings_bots_mutate(&bot_id, |bot| {
            bot.harness = draft.harness;
            bot.model = model;
            bot.reasoning = reasoning;
            bot.service_tier = service_tier;
        });
    }

    pub fn settings_bot_choose_harness(&mut self, harness: HarnessId) {
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.model = ModelDraft {
                harness,
                model_choice: DEFAULT_MODEL.into(),
                custom_model: TextEdit::new(""),
                reasoning: String::new(),
                service_tier: String::new(),
            };
            ed.model_error = None;
        }
        self.settings_bots_save_model();
    }

    pub fn settings_bot_copy_profile(&mut self, preset_id: &str) {
        let Some(preset) = self
            .settings
            .presets
            .presets
            .iter()
            .find(|preset| preset.id == preset_id)
            .cloned()
        else {
            return;
        };
        let known = preset.model.as_deref().is_some_and(|id| {
            self.settings
                .models_for(preset.harness)
                .iter()
                .any(|m| m.id == id)
        });
        let (model_choice, custom) = match preset.model.as_deref() {
            None => (DEFAULT_MODEL.to_owned(), String::new()),
            Some(id) if known => (id.to_owned(), String::new()),
            Some(id) => (CUSTOM_MODEL.to_owned(), id.to_owned()),
        };
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.model = ModelDraft {
                harness: preset.harness,
                model_choice,
                custom_model: TextEdit::new(custom),
                reasoning: preset.reasoning.unwrap_or_default(),
                service_tier: preset.service_tier.unwrap_or_default(),
            };
            ed.model_error = None;
        }
        self.settings_bots_save_model();
    }

    pub fn settings_bot_choose_model(&mut self, value: &str) {
        let Some(ed) = self.settings.bot_editor.as_mut() else {
            return;
        };
        ed.model.model_choice = value.to_owned();
        ed.model_error = None;
        let harness = ed.model.harness;
        let custom = ed.model.custom_model.text.clone();
        let levels = reasoning_for(self, harness, value, &custom);
        let ed = self.settings.bot_editor.as_mut().expect("bot editor");
        if !ed.model.reasoning.is_empty() && !levels.contains(&ed.model.reasoning) {
            ed.model.reasoning.clear();
        }
        self.settings_bots_save_model();
    }

    pub fn settings_bot_save_custom_model(&mut self) {
        self.settings_bots_save_model();
    }

    pub fn settings_bot_choose_reasoning(&mut self, value: &str) {
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.model.reasoning = value.to_owned();
            ed.model_error = None;
        }
        self.settings_bots_save_model();
    }

    pub fn settings_bot_choose_speed(&mut self, value: &str) {
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.model.service_tier = value.to_owned();
            ed.model_error = None;
        }
        self.settings_bots_save_model();
    }

    // ── Projects ───────────────────────────────────────────────────────────

    fn settings_bots_save_purview(&mut self) {
        let Some(ed) = self.settings.bot_editor.as_ref() else {
            return;
        };
        if ed.bot_id == ASSISTANT_BOT_ID {
            return;
        }
        let bot_id = ed.bot_id.clone();
        let purview = match ed.purview_kind {
            BotPurviewDraft::None => patterm_protocol::bots::BotPurview::None,
            BotPurviewDraft::All => patterm_protocol::bots::BotPurview::All,
            BotPurviewDraft::Named => {
                if ed.project_ids.is_empty() {
                    return;
                }
                patterm_protocol::bots::BotPurview::Projects {
                    project_ids: ed.project_ids.clone(),
                }
            }
        };
        let _ = self.settings_bots_mutate(&bot_id, |bot| bot.purview = purview);
    }

    pub fn settings_bot_choose_purview(&mut self, kind: BotPurviewDraft) {
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.purview_kind = kind;
        }
        self.settings_bots_save_purview();
    }

    pub fn settings_bot_toggle_project(&mut self, project_id: &str, on: bool) {
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            if on {
                if !ed.project_ids.iter().any(|id| id == project_id) {
                    ed.project_ids.push(project_id.to_owned());
                }
            } else {
                ed.project_ids.retain(|id| id != project_id);
            }
        }
        self.settings_bots_save_purview();
    }

    pub fn settings_bot_project_choices(&self) -> Vec<BotProject> {
        let host = self
            .settings
            .bot_editor
            .as_ref()
            .and_then(|ed| ed.pin.host.as_deref());
        match host {
            Some(_) => {
                if self
                    .settings
                    .bots_ui
                    .projects_pin
                    .as_ref()
                    .is_some_and(|pin| pin.host.as_deref() == host)
                {
                    self.settings.bots_ui.projects.clone()
                } else {
                    Vec::new()
                }
            }
            None => self
                .projects
                .iter()
                .filter(|p| {
                    p.host.is_none()
                        && matches!(p.kind, ProjectKind::Workspace | ProjectKind::Personal)
                })
                .map(|p| BotProject {
                    id: p.id.clone(),
                    name: p.name.clone(),
                })
                .collect(),
        }
    }

    fn settings_bots_fetch_host_projects(&mut self, pin: HostPin) {
        if !self.settings_bots_pin_usable_read(&pin) {
            return;
        }
        let Some(path) = self.settings_bots_read_path(&pin, "/api/projects") else {
            return;
        };
        let seq = self.settings.bots_ui.next_token();
        self.settings.bots_ui.projects_pin = Some(pin.clone());
        self.settings.bots_ui.projects_seq = seq;
        if let Some(net) = &self.net {
            net.send(NetCommand::HttpGet {
                id: self
                    .settings
                    .host
                    .fence(&format!("settings:bots_projects:{seq}")),
                path,
            });
        }
    }

    // ── Behaviour / voice ─────────────────────────────────────────────────

    pub fn settings_bot_set_memory(&mut self, on: bool) {
        self.settings_bot_field(|bot| bot.memory = on);
    }

    pub fn settings_bot_set_memory_budget(&mut self, value: &str) {
        let Ok(budget) = value.parse::<u32>() else {
            return;
        };
        if !MEMORY_BUDGETS.contains(&budget) {
            return;
        }
        self.settings_bot_field(|bot| bot.memory_budget_tokens = budget);
    }

    pub fn settings_bot_set_digests(&mut self, on: bool) {
        self.settings_bot_field(|bot| bot.digests = on);
    }

    pub fn settings_bot_set_focus(&mut self, on: bool) {
        self.settings_bot_field(|bot| bot.focus = on);
    }

    pub fn settings_bot_set_requests(&mut self, on: bool) {
        self.settings_bot_field(|bot| bot.requests = on);
    }

    fn settings_bot_field(&mut self, apply: impl FnOnce(&mut Bot)) {
        let Some(bot_id) = self
            .settings
            .bot_editor
            .as_ref()
            .map(|ed| ed.bot_id.clone())
        else {
            return;
        };
        let _ = self.settings_bots_mutate(&bot_id, apply);
    }

    pub fn settings_bot_set_voice_enabled(&mut self, on: bool) {
        self.settings_bot_field(|bot| bot.voice.enabled = on);
    }

    pub fn settings_bot_choose_voice(&mut self, value: &str) {
        let voice = if value == "default" {
            None
        } else {
            match BotVoiceName::ALL
                .into_iter()
                .find(|voice| voice.as_str() == value)
            {
                Some(voice) => Some(voice),
                None => return,
            }
        };
        self.settings_bot_field(move |bot| bot.voice.voice = voice);
    }

    pub fn settings_bot_set_voice_profile(&mut self, profile: BotVoiceProfile) {
        self.settings_bot_field(move |bot| bot.voice.profile = profile);
    }

    pub fn settings_bot_set_voice_acknowledgements(&mut self, ack: BotVoiceAcknowledgements) {
        self.settings_bot_field(move |bot| bot.voice.acknowledgements = ack);
    }

    // ── Discord ────────────────────────────────────────────────────────────

    pub fn settings_bot_set_discord_enabled(&mut self, on: bool) {
        let Some(bot_id) = self
            .settings
            .bot_editor
            .as_ref()
            .map(|ed| ed.bot_id.clone())
        else {
            return;
        };
        if self.settings_bots_mutate(&bot_id, |bot| bot.discord.enabled = on) {
            self.settings
                .bots_ui
                .refresh_discord_after_save
                .insert(bot_id);
        }
    }

    pub fn settings_bot_save_discord_users(&mut self) {
        let Some(ed) = self.settings.bot_editor.as_ref() else {
            return;
        };
        let bot_id = ed.bot_id.clone();
        let parsed = match parse_discord_ids(&ed.discord_ids.text) {
            Ok(ids) => ids,
            Err(error) => {
                if let Some(ed) = self.settings.bot_editor.as_mut() {
                    ed.discord_error = Some(error);
                }
                return;
            }
        };
        let Some(bot) = self.settings.bots.iter().find(|b| b.id == bot_id) else {
            return;
        };
        if bot.discord.allowed_user_ids == parsed {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.discord_error = None;
            }
            return;
        }
        if self.settings_bots_mutate(&bot_id, |bot| bot.discord.allowed_user_ids = parsed)
            && let Some(ed) = self.settings.bot_editor.as_mut()
        {
            ed.discord_error = None;
        }
    }

    pub fn settings_bot_save_discord_token(&mut self) {
        let Some(ed) = self.settings.bot_editor.as_ref() else {
            return;
        };
        if ed.discord_token_busy {
            return;
        }
        let token = ed.token.text.trim().to_owned();
        if token.is_empty() {
            return;
        }
        let bot_id = ed.bot_id.clone();
        let pin = ed.pin.clone();
        if !self.settings_bots_pin_usable(&pin) {
            return;
        }
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.token = TextEdit::new("");
            ed.discord_token_busy = true;
            ed.discord_error = None;
        }
        self.settings_bots_send_discord_token(&bot_id, Some(token), pin);
    }

    pub fn settings_bot_request_remove_discord_token(&mut self) {
        let Some(ed) = self.settings.bot_editor.as_ref() else {
            return;
        };
        let bot_id = ed.bot_id.clone();
        let pin = ed.pin.clone();
        let name = self
            .settings
            .bots
            .iter()
            .find(|b| b.id == bot_id)
            .map(|b| b.name.clone())
            .unwrap_or_else(|| "this bot".into());
        self.settings.bots_ui.confirm = Some(BotConfirm::RemoveDiscordToken {
            id: bot_id,
            name,
            pin,
        });
    }

    /// The path for one bot's endpoint on the pinned host. A paired host's bot ID is bare
    /// in its settings list, while the relayed `/api/bots/{bot}/...` route needs it qualified
    /// with that host's name so the relay does not treat it as one of this host's bots.
    fn settings_bots_bot_path(&self, pin: &HostPin, bot_id: &str, endpoint: &str) -> String {
        bot_endpoint_path(pin.host.as_deref(), bot_id, endpoint)
    }

    fn settings_bots_send_discord_token(
        &mut self,
        bot_id: &str,
        token: Option<String>,
        pin: HostPin,
    ) {
        if self.conn == ConnState::Demo && pin.host.is_none() {
            if let Some(ed) = self
                .settings
                .bot_editor
                .as_mut()
                .filter(|ed| ed.bot_id == bot_id)
            {
                ed.discord_token_busy = false;
                ed.token = TextEdit::new("");
                ed.discord_error = None;
                let enabled = self
                    .settings
                    .bots
                    .iter()
                    .find(|b| b.id == bot_id)
                    .is_some_and(|b| b.discord.enabled);
                let saved = token.is_some();
                ed.discord_status = Some(DiscordBotStatus {
                    bot_id: bot_id.to_owned(),
                    enabled,
                    token_saved: saved,
                    state: DiscordState::Off,
                    reason: Some(if saved {
                        "Not connected".into()
                    } else {
                        "No bot token saved".into()
                    }),
                    user: None,
                    invite_url: None,
                    error: None,
                });
            }
            return;
        }
        let path = self.settings_bots_bot_path(&pin, bot_id, "discord/token");
        let Some(path) = self.settings_bots_write_path(&pin, &path) else {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.discord_token_busy = false;
            }
            return;
        };
        if self.settings.bots_ui.discord_token_req.is_some() {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.discord_token_busy = false;
            }
            return;
        }
        let Some(net) = &self.net else {
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.discord_token_busy = false;
            }
            return;
        };
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.discord_token_busy = true;
        }
        let seq = self.settings.bots_ui.next_token();
        self.settings.bots_ui.discord_token_req = Some(DiscordTokenRequest {
            seq,
            bot_id: bot_id.to_owned(),
            pin: pin.clone(),
        });
        net.send(NetCommand::HttpPut {
            id: self
                .settings
                .host
                .fence(&format!("settings:bot_discord_token:{seq}")),
            path,
            body: Some(json!({ "token": token })),
        });
    }

    pub fn settings_bots_refresh_discord(&mut self) {
        if !self.settings_bots_live() || self.net.is_none() {
            return;
        }
        let Some(ed) = self.settings.bot_editor.as_ref() else {
            return;
        };
        if ed.pin.host.is_some() {
            return;
        }
        let bot_id = ed.bot_id.clone();
        let pin = ed.pin.clone();
        if self.settings.bots_ui.discord_status_req.is_some() {
            return;
        }
        if !self.settings_bots_pin_usable_read(&pin) {
            return;
        }
        let path = bot_endpoint_path(pin.host.as_deref(), &bot_id, "discord");
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.discord_status_loading = true;
        }
        let seq = self.settings.bots_ui.next_token();
        self.settings.bots_ui.discord_status_req = Some(DiscordStatusRequest {
            seq,
            bot_id,
            pin: pin.clone(),
        });
        if let Some(net) = &self.net {
            net.send(NetCommand::HttpGet {
                id: self
                    .settings
                    .host
                    .fence(&format!("settings:bot_discord:{seq}")),
                path: self.settings.host.path(&path),
            });
        }
    }

    fn settings_bots_after_discord_status(&mut self, status: DiscordBotStatus) {
        let bot_id = self
            .settings
            .bot_editor
            .as_ref()
            .map(|ed| ed.bot_id.clone());
        if let Some(ed) = self.settings.bot_editor.as_mut() {
            ed.discord_status_loading = false;
            ed.discord_status = Some(status.clone());
        }
        let retry = status.state == DiscordState::Connecting
            || (status.state == DiscordState::Error
                && status
                    .error
                    .as_deref()
                    .is_some_and(|e| e.ends_with("retrying")));
        if retry {
            self.settings.bots_ui.discord_poll_bot = bot_id;
            self.settings.bots_ui.discord_poll_at = Some(f64::NAN);
        }
    }

    // ── Host-scoped bot reads/writes ──────────────────────────────────────

    fn settings_bots_pin_usable(&mut self, pin: &HostPin) -> bool {
        if !self.settings.host.holds(pin) {
            self.settings.error =
                Some("Settings moved to another host, so nothing was changed.".into());
            return false;
        }
        if self.conn == ConnState::Demo {
            return pin.host.is_none();
        }
        if !self.settings_bots_live() {
            self.settings.error = Some("Not connected, so nothing was changed.".into());
            return false;
        }
        if let Some(host) = pin.host.as_deref()
            && !self.host_connected(HostList::Connected, host)
        {
            self.settings.error = Some(format!("{host} isn't connected, so nothing was changed."));
            return false;
        }
        true
    }

    fn settings_bots_pin_usable_read(&mut self, pin: &HostPin) -> bool {
        if !self.settings.host.holds(pin) {
            return false;
        }
        if let Some(host) = pin.host.as_deref() {
            if !self.settings_bots_live() || !self.host_connected(HostList::Connected, host) {
                return false;
            }
        }
        true
    }

    fn settings_bots_read_path(&mut self, pin: &HostPin, path: &str) -> Option<String> {
        if !self.settings_bots_pin_usable_read(pin) {
            return None;
        }
        Some(self.settings.host.path(path))
    }

    fn settings_bots_write_path(&mut self, pin: &HostPin, path: &str) -> Option<String> {
        let remote_down = pin.host.is_some() && !self.settings_bots_live();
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

    // ── Restart probe and flow ────────────────────────────────────────────

    fn settings_bots_request_probe(&mut self, bot_id: &str, need: RestartNeed) {
        if !self.settings_bots_live() {
            return;
        }
        let pin = self.settings.host.pin();
        if pin.host.is_some()
            && !self.host_connected(HostList::Connected, pin.host.as_deref().unwrap_or(""))
        {
            return;
        }
        let seq = self.settings.bots_ui.next_token();
        let path = self.settings_bots_bot_path(&pin, bot_id, "state");
        self.settings.bots_ui.probes.insert(
            seq,
            RestartProbe {
                bot_id: bot_id.to_owned(),
                need,
                pin: pin.clone(),
            },
        );
        if let Some(net) = &self.net {
            net.send(NetCommand::HttpGet {
                id: self
                    .settings
                    .host
                    .fence(&format!("settings:bot_state:{seq}")),
                path: self.settings.host.path(&path),
            });
        } else {
            self.settings.bots_ui.probes.remove(&seq);
        }
    }

    fn settings_bots_after_save_success(&mut self, final_save: bool) {
        let offers = std::mem::take(&mut self.settings.bots_ui.save.in_flight_offers);
        // Combine repeated offers for one bot, harness winning as in Vue's reactive map.
        let mut combined: Vec<(String, RestartNeed)> = Vec::new();
        for (bot_id, need) in offers {
            if let Some((_, existing)) = combined.iter_mut().find(|(id, _)| id == &bot_id) {
                if *existing != RestartNeed::Harness {
                    *existing = need;
                }
            } else {
                combined.push((bot_id, need));
            }
        }
        for (bot_id, need) in combined {
            if self.conn == ConnState::Demo {
                self.settings_bots_offer_demo(&bot_id, need);
            } else {
                self.settings_bots_request_probe(&bot_id, need);
            }
        }
        if !final_save {
            return;
        }
        let refresh: Vec<String> = self
            .settings
            .bots_ui
            .refresh_discord_after_save
            .drain()
            .collect();
        if !refresh.is_empty()
            && self.settings.bot_editor.as_ref().is_some_and(|ed| {
                refresh.iter().any(|id| id == &ed.bot_id) && ed.pin.host.is_none()
            })
            && self.conn == ConnState::Live
        {
            self.settings_bots_refresh_discord();
        }
    }

    fn settings_bots_handle_probe_reply(&mut self, seq: u64, ok: bool, result: Option<Value>) {
        let Some(probe) = self.settings.bots_ui.probes.remove(&seq) else {
            return;
        };
        if !ok || !self.settings.host.holds(&probe.pin) {
            return;
        }
        let Some(state) = result.as_ref().and_then(parse_bot_state) else {
            return;
        };
        let Some(process_id) = state
            .process_id
            .filter(|id| !id.trim().is_empty())
            .map(|id| {
                if let Some(host) = probe.pin.host.as_deref()
                    && !id.contains(':')
                {
                    format!("{host}:{id}")
                } else {
                    id
                }
            })
        else {
            return;
        };
        let combined = if self
            .settings
            .bots_ui
            .restarts
            .get(&probe.bot_id)
            .is_some_and(|offer| offer.need == RestartNeed::Harness)
        {
            RestartNeed::Harness
        } else {
            probe.need
        };
        self.settings.bots_ui.restarts.insert(
            probe.bot_id,
            RestartOffer {
                process_id,
                need: combined,
                busy: false,
                error: None,
                pin: probe.pin,
            },
        );
    }

    pub fn settings_bot_restart_now(&mut self, bot_id: &str, fresh: bool) {
        let Some(offer) = self.settings.bots_ui.restarts.get(bot_id).cloned() else {
            return;
        };
        if offer.busy {
            return;
        }
        if self.conn == ConnState::Demo && offer.pin.host.is_none() {
            self.settings.bots_ui.restarts.remove(bot_id);
            return;
        }
        if !self.settings_bots_pin_usable(&offer.pin) {
            return;
        }
        let Some(net) = &self.net else {
            return;
        };
        let Some(offer) = self.settings.bots_ui.restarts.get_mut(bot_id) else {
            return;
        };
        offer.busy = true;
        offer.error = None;
        let process_id = offer.process_id.clone();
        let pin = offer.pin.clone();
        let seq = self.settings.bots_ui.next_token();
        let token = format!("bot_restart:{seq}");
        self.settings.bots_ui.restart_flow = Some(RestartFlow {
            token: token.clone(),
            bot_id: bot_id.to_owned(),
            process_id: process_id.clone(),
            fresh,
            pin,
            stage: RestartStage::Subscribing,
            subscribed: false,
            cancelled: false,
        });
        let mut args = json!({
            "process_id": process_id,
            "subscribed": true,
        });
        if process_id.contains(':') {
            args["take_control"] = Value::Bool(true);
        }
        net.send(NetCommand::Rpc {
            id: self.settings.host.fence(&format!("settings:{token}:sub")),
            tool: "patterm:terminal:subscribe".into(),
            arguments: args,
        });
    }

    fn settings_bots_flow_finish(&mut self, flow_token: &str, error: Option<String>) {
        let Some(flow) = self.settings.bots_ui.restart_flow.take() else {
            return;
        };
        if flow.token != flow_token {
            self.settings.bots_ui.restart_flow = Some(flow);
            return;
        }
        self.settings_bots_send_unsubscribe(&flow);
        if flow.cancelled {
            return;
        }
        if let Some(offer) = self.settings.bots_ui.restarts.get_mut(&flow.bot_id) {
            offer.busy = false;
            if let Some(error) = error {
                offer.error = Some(error);
            } else {
                self.settings.bots_ui.restarts.remove(&flow.bot_id);
            }
        }
    }

    fn settings_bots_handle_restart_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some(flow) = self.settings.bots_ui.restart_flow.as_ref() else {
            return;
        };
        let token = flow.token.clone();
        let expected = match flow.stage {
            RestartStage::Subscribing => "sub",
            RestartStage::TakingControl => "claim",
            RestartStage::Restarting => "go",
        };
        if !self.settings_bots_live()
            || !self.settings.host.holds(&flow.pin)
            || id != format!("{token}:{expected}")
        {
            return;
        }
        match flow.stage {
            RestartStage::Subscribing => {
                let controlling = result
                    .as_ref()
                    .filter(|_| ok)
                    .and_then(|v| v.get("controlling"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let Some(flow) = self.settings.bots_ui.restart_flow.as_mut() else {
                    return;
                };
                if !ok {
                    if let Some(flow) = self.settings.bots_ui.restart_flow.take() {
                        let msg = error
                            .unwrap_or_else(|| "Could not subscribe to the bot process.".into());
                        if !flow.cancelled
                            && let Some(offer) =
                                self.settings.bots_ui.restarts.get_mut(&flow.bot_id)
                        {
                            offer.busy = false;
                            offer.error = Some(msg);
                        }
                    }
                    return;
                }
                flow.subscribed = true;
                if flow.cancelled {
                    self.settings_bots_flow_finish(&token, None);
                    return;
                }
                if controlling {
                    flow.stage = RestartStage::Restarting;
                    self.settings_bots_send_restart(&token);
                } else {
                    flow.stage = RestartStage::TakingControl;
                    let process_id = flow.process_id.clone();
                    if let Some(net) = &self.net {
                        let id = self.settings.host.fence(&format!("settings:{token}:claim"));
                        net.send(NetCommand::Rpc {
                            id,
                            tool: "patterm:terminal:take-control".into(),
                            arguments: json!({ "process_id": process_id }),
                        });
                    }
                }
            }
            RestartStage::TakingControl => {
                if !ok {
                    let msg = error.unwrap_or_else(|| "Could not take control of the bot.".into());
                    self.settings_bots_flow_finish(&token, Some(msg));
                    return;
                }
                let Some(flow) = self.settings.bots_ui.restart_flow.as_mut() else {
                    return;
                };
                if flow.cancelled {
                    self.settings_bots_flow_finish(&token, None);
                    return;
                }
                flow.stage = RestartStage::Restarting;
                self.settings_bots_send_restart(&token);
            }
            RestartStage::Restarting => {
                let error = if ok {
                    None
                } else {
                    Some(error.unwrap_or_else(|| "The bot could not restart.".into()))
                };
                self.settings_bots_flow_finish(&token, error);
            }
        }
    }

    fn settings_bots_send_restart(&mut self, token: &str) {
        let Some(flow) = self.settings.bots_ui.restart_flow.as_ref() else {
            return;
        };
        if !self.settings_bots_live()
            || !self.settings.host.holds(&flow.pin)
            || flow.cancelled
            || flow.token != token
            || flow.stage != RestartStage::Restarting
        {
            return;
        }
        let process_id = flow.process_id.clone();
        let fresh = flow.fresh;
        if let Some(net) = &self.net {
            net.send(NetCommand::Rpc {
                id: self.settings.host.fence(&format!("settings:{token}:go")),
                tool: "patterm:bot:restart".into(),
                arguments: json!({ "process_id": process_id, "fresh": fresh }),
            });
        }
    }

    // ── Lifecycle hooks ────────────────────────────────────────────────────

    pub(crate) fn settings_bots_on_net_reply(
        &mut self,
        kind: &str,
        ok: bool,
        result: Option<&Value>,
        error: Option<&str>,
    ) -> bool {
        let error = error.map(str::to_owned);
        if kind == "bots" {
            if ok {
                let Some(mut parsed) = result.and_then(parse_bots_response) else {
                    self.settings.error = Some("Could not read the bot list.".into());
                    return true;
                };
                let voices = voices_from(std::mem::take(&mut parsed.voices));
                let remote = parse_bot_list(std::mem::take(&mut parsed.remote));
                let busy = {
                    let q = &self.settings.bots_ui.save;
                    q.in_flight || q.pending
                };
                self.settings.bots_ui.voices = voices;
                if !busy {
                    self.settings.bots_loaded = true;
                    self.settings.remote_bots = remote;
                    self.settings_bots_apply_saved(parsed, true);
                }
            } else {
                self.settings.error =
                    Some(error.unwrap_or_else(|| "Could not read the bot list.".into()));
                self.settings.loaded = false;
                self.settings.bots_loaded = false;
            }
            return true;
        }
        if kind == "bots_save" {
            if !ok {
                self.settings.error =
                    Some(error.unwrap_or_else(|| "Settings request failed.".into()));
                let had_in_flight = self.settings.bots_ui.save.in_flight;
                self.settings_bots_reset_save_queue();
                if had_in_flight {
                    self.settings_get("bots", "/api/settings/bots");
                }
                return true;
            }
            if !self.settings.bots_ui.save.in_flight {
                return true;
            }
            let Some(parsed) = result.and_then(parse_bots_response) else {
                self.settings.error = Some("Could not save bot settings.".into());
                self.settings_bots_reset_save_queue();
                self.settings_get("bots", "/api/settings/bots");
                return true;
            };
            let pending = self.settings.bots_ui.save.pending;
            self.settings.bots_ui.save.in_flight = false;
            self.settings_bots_apply_saved(parsed, !pending);
            if self.tab == Tab::Settings {
                self.shell.feedback = Some((super::super::shell::Feedback::Saved, None));
            }
            self.settings_bots_after_save_success(!pending);
            if pending {
                self.settings_bots_send_save();
            }
            return true;
        }
        if let Some(rest) = kind.strip_prefix("bots_projects:") {
            let Ok(seq) = rest.parse::<u64>() else {
                return true;
            };
            if seq != self.settings.bots_ui.projects_seq {
                return true;
            }
            if let Some(pin) = self.settings.bots_ui.projects_pin.clone() {
                if !self.settings.host.holds(&pin) {
                    return true;
                }
                if ok {
                    let projects = result
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(parse_host_project)
                        .collect();
                    self.settings.bots_ui.projects = projects;
                } else {
                    self.settings.bots_ui.projects.clear();
                }
                self.settings.bots_ui.projects_seq = 0;
            }
            return true;
        }
        if let Some(rest) = kind.strip_prefix("bot_picture:") {
            let Ok(seq) = rest.parse::<u64>() else {
                return true;
            };
            if self
                .settings
                .bots_ui
                .picture_req
                .as_ref()
                .is_none_or(|req| req.seq != seq)
            {
                return true;
            }
            let Some(req) = self.settings.bots_ui.picture_req.take() else {
                return true;
            };
            let same_editor = self.settings.host.holds(&req.pin)
                && self
                    .settings
                    .bot_editor
                    .as_ref()
                    .is_some_and(|ed| ed.bot_id == req.bot_id && ed.session == req.session);
            if !same_editor {
                return true;
            }
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.picture_busy = false;
            }
            if ok && let Some(Value::String(data)) = result.cloned() {
                self.settings_bot_set_picture(Some(data));
            } else if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.avatar_error = Some("That picture could not be read.".into());
            }
            return true;
        }
        if let Some(rest) = kind.strip_prefix("bot_discord:") {
            let Ok(seq) = rest.parse::<u64>() else {
                return true;
            };
            if self
                .settings
                .bots_ui
                .discord_status_req
                .as_ref()
                .is_none_or(|req| req.seq != seq)
            {
                return true;
            }
            let Some(req) = self.settings.bots_ui.discord_status_req.take() else {
                return true;
            };
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.discord_status_loading = false;
            }
            if !self.settings.host.holds(&req.pin) {
                return true;
            }
            if ok
                && let Some(status) = result.and_then(parse_discord_status)
                && self
                    .settings
                    .bot_editor
                    .as_ref()
                    .is_some_and(|ed| ed.bot_id == req.bot_id)
            {
                self.settings_bots_after_discord_status(status);
            } else {
                self.settings.bots_ui.discord_poll_at = None;
            }
            return true;
        }
        if let Some(rest) = kind.strip_prefix("bot_discord_token:") {
            let Ok(seq) = rest.parse::<u64>() else {
                return true;
            };
            if self
                .settings
                .bots_ui
                .discord_token_req
                .as_ref()
                .is_none_or(|req| req.seq != seq)
            {
                return true;
            }
            let Some(req) = self.settings.bots_ui.discord_token_req.take() else {
                return true;
            };
            if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.discord_token_busy = false;
            }
            if !self.settings.host.holds(&req.pin) {
                return true;
            }
            if ok {
                if let Some(status) = result.and_then(parse_discord_status)
                    && self
                        .settings
                        .bot_editor
                        .as_ref()
                        .is_some_and(|ed| ed.bot_id == req.bot_id)
                {
                    if let Some(ed) = self.settings.bot_editor.as_mut() {
                        ed.discord_status = Some(status.clone());
                        ed.discord_error = None;
                    }
                    self.settings_bots_after_discord_status(status);
                }
            } else if let Some(ed) = self.settings.bot_editor.as_mut() {
                ed.discord_error =
                    Some(error.unwrap_or_else(|| "The Discord token could not be saved.".into()));
            }
            return true;
        }
        if let Some(seq) = kind.strip_prefix("bot_state:") {
            if let Ok(seq) = seq.parse::<u64>() {
                self.settings_bots_handle_probe_reply(seq, ok, result.cloned());
            }
            return true;
        }
        if kind.starts_with("bot_restart:") {
            self.settings_bots_handle_restart_reply(kind, ok, result.cloned(), error);
            return true;
        }
        false
    }

    pub(crate) fn settings_bots_poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        let Some(at) = self.settings.bots_ui.discord_poll_at else {
            return false;
        };
        let at = if at.is_nan() { now + 2.0 } else { at };
        if now < at {
            self.settings.bots_ui.discord_poll_at = Some(at);
            tx.wake_at(at);
            return false;
        }
        self.settings.bots_ui.discord_poll_at = None;
        let bot_id = self.settings.bots_ui.discord_poll_bot.take();
        let still_here = self
            .settings
            .bot_editor
            .as_ref()
            .is_some_and(|ed| Some(&ed.bot_id) == bot_id.as_ref() && ed.pin.host.is_none());
        if still_here && self.conn == ConnState::Live {
            self.settings_bots_refresh_discord();
        }
        false
    }

    /// Sign-out or a dropped connection: forget pending writes and secrets; no replay.
    pub(crate) fn settings_bots_on_disconnect(&mut self) {
        self.settings_bots_reset_save_queue();
        self.settings.bots_ui.restart_flow = None;
        self.settings_bots_reset_editor();
        self.settings.bots_ui.discord_token_busy_clear();
    }

    /// A new connection: old requests are void. Drafts were cleared by disconnect; nothing resends.
    pub(crate) fn settings_bots_on_connected(&mut self) {
        self.settings_bots_reset_save_queue();
        self.settings_bots_cancel_editor_requests();
        self.settings.bots_ui.restarts.clear();
    }

    /// A host switch: drop the previous host's bots, drafts, prompts and pending requests.
    pub(crate) fn settings_bots_drop_host_data(&mut self) {
        self.settings_bots_reset_save_queue();
        self.settings_bots_reset_editor();
        self.settings.bots.clear();
        self.settings.remote_bots.clear();
        self.settings.bot_user_name = None;
        self.settings.bots_revision = None;
        self.settings.bots_loaded = false;
        let ui = &mut self.settings.bots_ui;
        *ui = BotsUi {
            seq: ui.seq,
            editor_seq: ui.editor_seq,
            ..BotsUi::live()
        };
    }

    /// Leaving Settings: close drafts and prompts, forget transient state, retain nothing secret.
    pub(crate) fn settings_bots_on_leave(&mut self) {
        self.settings_bots_leave_restart();
        self.settings_bot_save_user_name();
        self.settings_bots_reset_editor();
        self.settings.bots_ui.confirm = None;
    }

    /// Opening another settings page closes the Bots sub-page and its dialogs.
    pub(crate) fn settings_bots_on_select_section(&mut self, section: SettingsSection) {
        self.settings_bot_save_user_name();
        if self.settings.bot_editor.is_some() {
            self.settings_bots_flush_editor_drafts();
            self.settings_close_bot_editor();
        }
        if section != SettingsSection::Bots {
            self.settings.bots_ui.add = None;
            self.settings.bots_ui.confirm = None;
        }
    }
}

impl BotsUi {
    fn discord_token_busy_clear(&mut self) {
        // Token request state belongs to the dropped connection; the editor is gone.
        self.discord_token_req = None;
        self.discord_poll_at = None;
        self.discord_poll_bot = None;
    }
}

/// A bot endpoint's owner path ID and suffix. A paired host's settings list carries bare
/// bot IDs, while its relayed route needs the qualified ID (as Vue's `botsApi.state` sends).
fn bot_endpoint_path(host: Option<&str>, bot_id: &str, endpoint: &str) -> String {
    let owner_id = match host {
        Some(host) if !bot_id.contains(':') => format!("{host}:{bot_id}"),
        _ => bot_id.to_owned(),
    };
    format!("/api/bots/{}/{}", url_encode_component(&owner_id), endpoint)
}

fn parse_host_project(value: &Value) -> Option<BotProject> {
    let object = value.as_object()?;
    let id = object.get("id")?.as_str()?.to_owned();
    let name = object.get("name")?.as_str()?.to_owned();
    let kind = object.get("kind").and_then(Value::as_str);
    if matches!(kind, None | Some("workspace") | Some("personal")) {
        return Some(BotProject { id, name });
    }
    None
}

fn picture_mime(file: &FileHandle) -> Option<&'static str> {
    match file.mime().map(str::to_ascii_lowercase).as_deref() {
        Some("image/png") => return Some("image/png"),
        Some("image/jpeg") => return Some("image/jpeg"),
        Some("image/webp") => return Some("image/webp"),
        _ => {}
    }
    match file.extension().map(str::to_ascii_lowercase).as_deref() {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("webp") => Some("image/webp"),
        _ => None,
    }
}

fn valid_picture_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("data:image/") else {
        return false;
    };
    let Some((mime, payload)) = rest.split_once(";base64,") else {
        return false;
    };
    if !matches!(mime, "png" | "jpeg" | "webp") {
        return false;
    }
    let unpadded = payload.trim_end_matches('=');
    let padding = payload.len() - unpadded.len();
    !unpadded.is_empty()
        && padding <= 2
        && unpadded
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

/// Used by view formulas: Vue's `purviewLabel` for the editor summary is the
/// existing helper; this one only covers draft labels in the form.
pub fn purview_label_for_draft(kind: BotPurviewDraft, project_count: usize) -> &'static str {
    match kind {
        BotPurviewDraft::None => "No projects",
        BotPurviewDraft::All => "All projects",
        BotPurviewDraft::Named => match project_count {
            1 => "1 project",
            _ => "projects",
        },
    }
}

impl BotEditor {
    pub fn text_focused(&self) -> bool {
        self.name.focused
            || self.about.focused
            || self.custom_emoji.focused
            || self.model.custom_model.focused
            || self.token.focused
            || self.discord_ids.focused
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bot_endpoint_paths_qualify_remote_owner_ids_for_state_and_discord() {
        assert_eq!(
            bot_endpoint_path(None, "bot_scout", "state"),
            "/api/bots/bot_scout/state"
        );
        assert_eq!(
            bot_endpoint_path(None, "bot_scout", "discord"),
            "/api/bots/bot_scout/discord"
        );
        assert_eq!(
            bot_endpoint_path(None, "bot_scout", "discord/token"),
            "/api/bots/bot_scout/discord/token"
        );
        assert_eq!(
            bot_endpoint_path(Some("mac-studio"), "bot_scout", "state"),
            "/api/bots/mac-studio%3Abot_scout/state"
        );
        assert_eq!(
            bot_endpoint_path(Some("mac-studio"), "bot_scout", "discord"),
            "/api/bots/mac-studio%3Abot_scout/discord"
        );
        assert_eq!(
            bot_endpoint_path(Some("mac-studio"), "bot_scout", "discord/token"),
            "/api/bots/mac-studio%3Abot_scout/discord/token"
        );
        assert_eq!(
            bot_endpoint_path(Some("mac-studio"), "mac-studio:bot_scout", "state"),
            "/api/bots/mac-studio%3Abot_scout/state",
            "an already qualified owner id is not prefixed twice"
        );
    }

    #[test]
    fn changing_a_running_paired_bot_offers_its_qualified_restart_process() {
        let demo = AppState::demo();
        let mut s = AppState::live();
        s.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        s.conn = ConnState::Live;
        s.tab = Tab::Settings;
        s.settings.hosts = demo.settings.hosts.clone();
        s.settings.host.select(Some("mac-studio".into()));
        s.settings.section = SettingsSection::Bots;
        s.settings.bots_loaded = true;
        s.settings.presets = demo.settings.presets.clone();
        s.settings.catalog = demo.settings.catalog.clone();
        s.settings.harnesses = demo.settings.harnesses.clone();
        s.settings.bots = demo.settings.bots.clone();
        s.settings.bots_revision = Some("r1".into());
        s.settings_edit_bot("bot_scout");
        assert_eq!(
            s.settings.bot_editor.as_ref().unwrap().pin.host.as_deref(),
            Some("mac-studio")
        );
        s.settings.bot_editor.as_mut().unwrap().about = TextEdit::new("Watches CI.");
        s.settings_bot_save_about();

        let saved = s.settings.bots.clone();
        let save_id = s.settings.host.fence("settings:bots_save");
        s.settings_on_net_reply(
            &save_id,
            true,
            Some(json!({ "bots": saved, "revision": "r2", "userName": null })),
            None,
        );
        let seq = *s
            .settings
            .bots_ui
            .probes
            .keys()
            .next()
            .expect("the paired save probes the owner for the bot's live process");
        let probe_id = s.settings.host.fence(&format!("settings:bot_state:{seq}"));
        s.settings_on_net_reply(
            &probe_id,
            true,
            Some(json!({
                "bot_id": "mac-studio:bot_scout",
                "process_id": "mac-studio:process_scout",
                "session_id": "mac-studio:session_scout"
            })),
            None,
        );
        let offer = s
            .settings
            .bots_ui
            .restart("bot_scout")
            .expect("paired bot restart offer");
        assert_eq!(offer.process_id, "mac-studio:process_scout");
        assert_eq!(offer.need, RestartNeed::Settings);
        assert_eq!(offer.pin.host.as_deref(), Some("mac-studio"));
    }
}
