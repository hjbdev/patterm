//! Bots: persistent, single-instance agents with a face. Each runs an agent
//! CLI with its own model settings, keeps one conversation that resumes
//! after a restart, and works in the projects its purview names. The
//! assistant is the built-in bot: it is always there and reaches every
//! project.
//!
//! The settings are stored as `bots.v1` in the shape the TypeScript server
//! wrote. These types read that shape; the server checks the values.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::harnesses::{
    FaceColor, FaceEyes, FaceFinish, FaceHat, FaceIdle, FaceMarking, FaceMouth, FaceShape,
    HarnessId, ProfileLook,
};

/// The built-in bot. Its sessions keep the `assistant` role, which reaches
/// every project and manages projects.
pub const ASSISTANT_BOT_ID: &str = "assistant";

/// What stands for a bot: its face, an emoji, a small picture, or
/// Patterm's sparkle mark. The face is kept while another kind is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "bots.ts")]
pub enum BotAvatarKind {
    #[default]
    Face,
    Emoji,
    Picture,
    Mark,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct BotAvatar {
    #[serde(default)]
    pub kind: BotAvatarKind,
    pub look: ProfileLook,
    /// One emoji, such as 🦊.
    #[serde(default)]
    pub emoji: Option<String>,
    /// A small square PNG, JPEG or WebP data URL.
    #[serde(default)]
    pub picture: Option<String>,
}

/// Which user projects a bot works in: none, the ones named, or all.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
#[ts(export_to = "bots.ts")]
pub enum BotPurview {
    #[default]
    None,
    All,
    Projects {
        #[serde(rename = "projectIds")]
        project_ids: Vec<String>,
    },
}

impl BotPurview {
    pub fn allows(&self, project_id: &str) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Projects { project_ids } => project_ids.iter().any(|id| id == project_id),
        }
    }
}

/// GPT-Live (realtime v3) voices, as `thread/realtime/listVoices` lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "bots.ts")]
pub enum BotVoiceName {
    Cove,
    Juniper,
    Maple,
    Spruce,
    Ember,
    Vale,
    Breeze,
    Arbor,
    Sol,
}

impl BotVoiceName {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cove => "cove",
            Self::Juniper => "juniper",
            Self::Maple => "maple",
            Self::Spruce => "spruce",
            Self::Ember => "ember",
            Self::Vale => "vale",
            Self::Breeze => "breeze",
            Self::Arbor => "arbor",
            Self::Sol => "sol",
        }
    }

    pub const ALL: [Self; 9] = [
        Self::Cove,
        Self::Juniper,
        Self::Maple,
        Self::Spruce,
        Self::Ember,
        Self::Vale,
        Self::Breeze,
        Self::Arbor,
        Self::Sol,
    ];
}

/// How a voice call starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "bots.ts")]
pub enum BotVoiceProfile {
    #[default]
    Codex,
    Patterm,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "bots.ts")]
pub enum BotVoiceAcknowledgements {
    #[default]
    Default,
    On,
    Off,
}

/// Voice calls on the bot's thread. Only Codex bots have voice.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "bots.ts")]
pub struct BotVoice {
    pub enabled: bool,
    /// Null keeps Codex's default voice.
    pub voice: Option<BotVoiceName>,
    pub profile: BotVoiceProfile,
    pub acknowledgements: BotVoiceAcknowledgements,
}

/// Discord mentions and DMs the bot answers, from the users listed. The
/// bot token is saved separately and never part of these settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default, rename_all = "camelCase")]
#[ts(export_to = "bots.ts")]
pub struct BotDiscord {
    pub enabled: bool,
    pub allowed_user_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "bots.ts")]
pub struct Bot {
    pub id: String,
    pub name: String,
    /// The paired host that owns it; absent for this host's own bots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub host: Option<String>,
    /// The CLI the bot runs and its model settings, its own copy of a
    /// profile's. Null keeps the CLI's own configuration.
    #[serde(default = "codex")]
    pub harness: HarnessId,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning: Option<String>,
    #[serde(default)]
    pub service_tier: Option<String>,
    pub avatar: BotAvatar,
    #[serde(default)]
    pub purview: BotPurview,
    /// Added to the bot's system context.
    #[serde(default)]
    pub instructions: String,
    /// Off stops the bot and hides it until it is turned back on.
    #[serde(default = "on")]
    pub enabled: bool,
    /// Saved notes the bot keeps across conversations.
    #[serde(default = "on")]
    pub memory: bool,
    #[serde(default = "memory_budget")]
    #[ts(type = "2000 | 4000 | 8000")]
    pub memory_budget_tokens: u32,
    #[serde(default)]
    pub voice: BotVoice,
    /// Notifications raised for the user are summarised to the bot.
    #[serde(default)]
    pub digests: bool,
    /// The bot may turn on Focus mode.
    #[serde(default)]
    pub focus: bool,
    /// The bot may answer agents' requests waiting for the user.
    #[serde(default)]
    pub requests: bool,
    #[serde(default)]
    pub discord: BotDiscord,
    /// Keep a direct shortcut to this bot on the desktop left rail.
    #[serde(default)]
    pub pinned: bool,
}

fn codex() -> HarnessId {
    HarnessId::Codex
}

fn on() -> bool {
    true
}

fn memory_budget() -> u32 {
    4000
}

/// The assistant's face before the user changes it.
pub fn default_assistant_look() -> ProfileLook {
    ProfileLook {
        color: FaceColor::Graphite,
        shape: FaceShape::Circle,
        finish: FaceFinish::Soft,
        marking: FaceMarking::None,
        eyes: FaceEyes::Sparkle,
        mouth: FaceMouth::Smile,
        cheeks: false,
        hat: FaceHat::None,
        accent: FaceColor::Violet,
        idle: FaceIdle::Blink,
    }
}

/// Every bot, the assistant first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "bots.ts")]
pub struct BotSettings {
    #[serde(default)]
    pub bots: Vec<Bot>,
    /// What voices call the user; null leaves the name out.
    #[serde(default)]
    pub user_name: Option<String>,
}

impl BotSettings {
    pub fn bot(&self, bot_id: &str) -> Option<&Bot> {
        self.bots.iter().find(|bot| bot.id == bot_id)
    }
}

/// Settings › Bots: the bots, which run, and the voices to pick from.
#[derive(Clone, Debug, Serialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct BotsOverview {
    #[serde(flatten)]
    pub settings: BotSettings,
    pub states: Vec<BotState>,
    pub voices: Vec<BotVoiceName>,
    /// Paired hosts' bots, listed here but saved there.
    pub remote: Vec<Bot>,
    /// Identifies the stored settings; a save that replaces the list sends
    /// it back, and is refused if they changed since.
    pub revision: String,
}

/// The bots as saved, with the revision the next save sends.
#[derive(Clone, Debug, Serialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct SavedBots {
    #[serde(flatten)]
    pub settings: BotSettings,
    pub revision: String,
}

/// A bot's live session, if it runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct BotState {
    pub bot_id: String,
    pub process_id: Option<String>,
    pub session_id: Option<String>,
}

/// A bot's session, voice call and Focus mode, as the client shows them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct BotRelayState {
    pub bot_id: String,
    pub enabled: bool,
    pub process_id: Option<String>,
    pub voice: BotVoiceState,
    pub focus: BotFocusState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct BotVoiceState {
    /// Voice is on and the bot can take a call.
    pub available: bool,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct BotFocusState {
    pub enabled: bool,
    pub since: Option<String>,
    /// Items held for the next digest.
    #[ts(type = "number")]
    pub pending: i64,
    /// Whether the bot may use Focus mode at all.
    pub allowed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct BotStates {
    pub bots: Vec<BotRelayState>,
    /// Each listed bot's live typing presence as the server holds it now,
    /// so a client that missed presence events (a dropped or backgrounded
    /// socket) can put its chat right after reconnecting.
    #[serde(default)]
    pub presences: Vec<BotPresence>,
}

/// Starts a bot that isn't running: on its latest conversation, or a new
/// one when `fresh`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "bots.ts")]
pub struct BotStart {
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub fresh: bool,
}

/// Restarts the bot running in `process_id`, on its conversation or a new
/// one when `fresh`. A stale process ID, from before another restart, is
/// refused.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct BotRestart {
    pub process_id: String,
    #[serde(default)]
    #[ts(optional, as = "Option<bool>")]
    pub fresh: bool,
}

/// A bot's Discord connection, as Settings › Bots shows it. The token is
/// never part of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct DiscordBotStatus {
    pub bot_id: String,
    pub enabled: bool,
    pub token_saved: bool,
    pub state: DiscordState,
    /// Why Discord is off, while it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The bot's Discord account, once connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<DiscordUserStatus>,
    /// Adds the bot to a server, once connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "bots.ts")]
pub enum DiscordState {
    Off,
    Connecting,
    Connected,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct DiscordUserStatus {
    pub id: String,
    pub username: String,
}

/// Saves a Discord bot token, or removes it when null.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "bots.ts")]
pub struct DiscordTokenUpdate {
    pub token: Option<String>,
}

/// Turns a bot's Focus mode on or off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct BotFocusUpdate {
    pub enabled: bool,
}

/// A change to a bot that clients show live.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export_to = "bots.ts")]
pub enum BotEvent {
    State {
        state: BotRelayState,
    },
    Realtime {
        bot_id: String,
        method: String,
        #[ts(type = "Record<string, unknown>")]
        params: serde_json::Map<String, serde_json::Value>,
    },
    Message {
        message: BotMessage,
    },
    MessageUpdated {
        message: BotMessage,
    },
    Presence {
        presence: BotPresence,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "bots.ts")]
pub enum BotMessageRole {
    User,
    Bot,
    Event,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "bots.ts")]
pub enum BotMessageChannel {
    Patterm,
    Discord,
    Voice,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "bots.ts")]
pub struct BotMessage {
    pub id: String,
    pub bot_id: String,
    pub role: BotMessageRole,
    pub channel: BotMessageChannel,
    pub text: String,
    #[ts(type = "Record<string, unknown>")]
    pub metadata: serde_json::Map<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub turn_started_at: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct BotMessagesQuery {
    #[serde(default)]
    #[ts(optional)]
    pub before: Option<String>,
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub limit: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "bots.ts")]
pub struct BotMessagesPage {
    pub messages: Vec<BotMessage>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_before: Option<String>,
}

/// Sends a message to a bot from the user's chat composer (`patterm:bot:send`).
#[derive(Clone, Debug, Deserialize, TS)]
#[ts(export_to = "bots.ts")]
pub struct BotSendRequest {
    pub bot_id: String,
    pub text: String,
    #[serde(default)]
    #[ts(optional, as = "Option<Vec<crate::agents::AgentAttachment>>")]
    pub attachments: Vec<crate::agents::AgentAttachment>,
    #[serde(default)]
    #[ts(optional)]
    pub process_id: Option<String>,
    /// The client's own ID for this message, a UUID, kept in its metadata as
    /// `clientMessageId` and used as the prompt's message ID. Sending again
    /// with the same ID returns the stored message instead of delivering it
    /// twice, so a send whose reply was lost can be retried safely.
    #[serde(default)]
    #[ts(optional)]
    pub client_message_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export_to = "bots.ts")]
pub enum BotPresenceCategory {
    Thinking,
    Memory,
    Lookup,
    Helpers,
    Browser,
    Tools,
    Visual,
    Replying,
}

/// Ephemeral WhatsApp-style typing & activity state for direct user turns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "bots.ts")]
pub struct BotPresence {
    pub bot_id: String,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub category: Option<BotPresenceCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub emoji: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub label: Option<String>,
}
