//! `bots.v1`: every bot's settings, read and saved as the TypeScript
//! `SettingsService.bots` and `updateBots` did (`app/Bots/BotSettings.ts`).
//!
//! Each saved bot reads on its own, so one this version can't read is left
//! out instead of hiding every bot, and stays in the saved value. The
//! assistant is always there, first, reaching every project; until its entry
//! is saved it comes from the assistant's settings from before it was a bot.
//! A saved bot that still names a profile gets a copy of that profile's
//! settings, and the copy is saved, so later edits to the profile leave the
//! bot as it is.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use axum::http::StatusCode;
use patterm_protocol::bots::{
    ASSISTANT_BOT_ID, Bot, BotAvatar, BotAvatarKind, BotPurview, BotSettings, BotVoice,
    BotVoiceAcknowledgements, BotVoiceName, BotVoiceProfile, default_assistant_look,
};
use patterm_protocol::changes::ChangeTopic;
use patterm_protocol::harnesses::{AgentCapabilities, HarnessId, HarnessPresetSettings};
use regex::Regex;
use serde_json::{Map, Value};
use sqlx::SqliteConnection;
use unicode_segmentation::UnicodeSegmentation;

use sha2::{Digest, Sha256};

use crate::app::App;
use crate::database::Database;
use crate::error::{AppError, AppResult};
use crate::events::{self, DataChanged};
use crate::harnesses::presets;
use crate::settings;
use crate::util::js_trim;

pub const KEY: &str = "bots.v1";
/// The assistant's settings from before it became a bot. They seed its
/// entry until that is saved; nothing writes them any more.
const LEGACY_KEY: &str = "assistant.settings.v1";

const MAX_BOTS: usize = 21;
/// Pictures ride along with every bot, so they stay as small as logos.
const MAX_PICTURE_BYTES: usize = 64 * 1024;
const MEMORY_BUDGETS: [u32; 3] = [2000, 4000, 8000];

static PICTURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^data:image/(?:png|jpeg|webp);base64,[A-Za-z0-9+/]+={0,2}$")
        .expect("picture pattern")
});
static PICTOGRAPHIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\p{Extended_Pictographic}|\p{Regional_Indicator}").expect("emoji pattern")
});
static SNOWFLAKE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d{15,22}$").expect("Discord ID pattern"));

/// What's wrong with saved or submitted settings, and where.
#[derive(Debug)]
pub struct Invalid {
    pub path: String,
    pub message: String,
}

impl Invalid {
    fn at(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }

    fn within(mut self, prefix: &str) -> Self {
        self.path = if self.path.is_empty() {
            prefix.to_owned()
        } else {
            format!("{prefix}.{}", self.path)
        };
        self
    }

    pub fn into_error(self) -> AppError {
        let message = if self.path.is_empty() {
            self.message
        } else {
            format!("{}: {}", self.path, self.message)
        };
        AppError::http(StatusCode::UNPROCESSABLE_ENTITY, message)
    }
}

/// Every bot, the assistant first.
pub async fn read(db: &Database) -> AppResult<BotSettings> {
    Ok(snapshot(db).await?.0)
}

/// Bot names by ID for display, resolved through the same legacy and
/// assistant handling as [`read`], without migrating the stored value.
pub async fn names(db: &Database) -> AppResult<HashMap<String, String>> {
    let stored = Stored::read(db).await?;
    Ok(load(&stored)
        .settings
        .bots
        .into_iter()
        .map(|bot| (bot.id, bot.name))
        .collect())
}

/// The decoded settings and the revision of the same stored value.
pub async fn snapshot(db: &Database) -> AppResult<(BotSettings, String)> {
    let stored = Stored::read(db).await?;
    let loaded = load(&stored);
    if !loaded.stale {
        return Ok((loaded.settings, revision_of(stored.bots.as_deref())));
    }
    // Decide in the writer transaction so migration can't replace a concurrent save.
    let mut tx = db.begin().await?;
    let mut stored = Stored::read_in(&mut tx).await?;
    let loaded = load(&stored);
    if loaded.stale {
        let json = serde_json::to_string(&loaded.settings)?;
        settings::write_raw_in(&mut tx, KEY, &json).await?;
        stored.bots = Some(json);
    }
    tx.commit().await?;
    Ok((loaded.settings, revision_of(stored.bots.as_deref())))
}

/// One bot's settings, if it is configured.
pub async fn bot(db: &Database, bot_id: &str) -> AppResult<Option<Bot>> {
    Ok(read(db).await?.bot(bot_id).cloned())
}

/// The bot as stored now, read on the writer transaction that decides
/// whether a Focus item may be admitted.
pub(crate) async fn bot_in(tx: &mut SqliteConnection, bot_id: &str) -> AppResult<Option<Bot>> {
    let stored = Stored::read_in(tx).await?;
    Ok(load(&stored).settings.bot(bot_id).cloned())
}

fn revision_of(stored: Option<&str>) -> String {
    let digest = Sha256::digest(stored.unwrap_or_default().as_bytes());
    hex::encode(&digest[..8])
}

/// A save, as stored.
pub struct Saved {
    pub settings: BotSettings,
    pub revision: String,
    /// Whether it changed anything.
    pub changed: bool,
}

/// Saves what the owner submits over what's stored: `bots` replaces the
/// list and `userName` the name, and either one left out keeps what's
/// there. Leaving the assistant out of the list keeps the saved one, so it
/// can't be deleted. A `revision` from an earlier read refuses the save if
/// the settings changed since. Read, merge, check and write happen in one
/// writer transaction; clients hear of it only when something changed.
pub async fn update(app: &App, input: &Value) -> AppResult<Saved> {
    let record = input
        .as_object()
        .ok_or_else(|| Invalid::at("", "expected an object").into_error())?;
    let expected = match record.get("revision") {
        None | Some(Value::Null) => None,
        Some(Value::String(revision)) => Some(revision.clone()),
        Some(_) => return Err(Invalid::at("revision", "expected a string").into_error()),
    };
    let mut tx = app.db.begin().await?;
    let stored = Stored::read_in(&mut tx).await?;
    let latest = revision_of(stored.bots.as_deref());
    if expected
        .as_ref()
        .is_some_and(|expected| *expected != latest)
    {
        return Err(AppError::http(
            StatusCode::CONFLICT,
            format!(
                "Revision conflict: latest revision is {latest}; reload and preserve your draft before retrying"
            ),
        ));
    }
    let presets = presets::parse(stored.presets.clone());
    let loaded = load(&stored);
    let settings = merged(record, loaded.settings, &presets).map_err(Invalid::into_error)?;
    let json = with_unreadable(&settings, loaded.unreadable)?;
    let changed = settings::write_raw_in(&mut tx, KEY, &json).await?;
    tx.commit().await?;
    let saved = Saved {
        settings,
        revision: revision_of(Some(&json)),
        changed,
    };
    if saved.changed {
        events::dispatch(
            app,
            DataChanged {
                topics: vec![ChangeTopic::Settings],
            },
        )
        .await;
    }
    Ok(saved)
}

/// The stored values bots read from.
struct Stored {
    bots: Option<String>,
    legacy: Option<String>,
    presets: Option<String>,
}

impl Stored {
    async fn read(db: &Database) -> AppResult<Self> {
        Ok(Self {
            bots: settings::read_raw(db, KEY).await?,
            legacy: settings::read_raw(db, LEGACY_KEY).await?,
            presets: settings::read_raw(db, presets::KEY).await?,
        })
    }

    async fn read_in(tx: &mut SqliteConnection) -> AppResult<Self> {
        Ok(Self {
            bots: settings::read_raw_in(tx, KEY).await?,
            legacy: settings::read_raw_in(tx, LEGACY_KEY).await?,
            presets: settings::read_raw_in(tx, presets::KEY).await?,
        })
    }
}

struct Loaded {
    settings: BotSettings,
    /// Whether the stored value should be replaced by what was read.
    stale: bool,
    /// Saved bots this version can't read, as they were saved.
    unreadable: Vec<Value>,
}

/// Settings to store, with the bots that couldn't be read after the rest. A
/// listed bot replaces an unreadable one with its ID.
fn with_unreadable(settings: &BotSettings, unreadable: Vec<Value>) -> AppResult<String> {
    let mut kept = unreadable
        .into_iter()
        .filter(|saved| {
            let id = saved.get("id").and_then(Value::as_str);
            !settings.bots.iter().any(|bot| Some(bot.id.as_str()) == id)
        })
        .peekable();
    if kept.peek().is_none() {
        return Ok(serde_json::to_string(settings)?);
    }
    let mut value = serde_json::to_value(settings)?;
    if let Some(bots) = value["bots"].as_array_mut() {
        bots.extend(kept);
    }
    Ok(value.to_string())
}

fn load(stored: &Stored) -> Loaded {
    let saved: Value = stored
        .bots
        .as_deref()
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or(Value::Null);
    let empty = Map::new();
    let record = saved.as_object().unwrap_or(&empty);
    let listed: &[Value] = record
        .get("bots")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);
    let migrated = record.contains_key("userName")
        && listed
            .iter()
            .any(|bot| bot.get("id").and_then(Value::as_str) == Some(ASSISTANT_BOT_ID));
    let presets = presets::parse(stored.presets.clone());
    let legacy = (!migrated).then(|| legacy(stored.legacy.as_deref(), &presets));
    let mut readable = Vec::new();
    let mut unreadable = Vec::new();
    for bot in listed {
        match checked_bot(&with_own_profile(bot, &presets)) {
            Ok(read) => readable.push(read),
            Err(_) => unreadable.push(bot.clone()),
        }
    }
    let user_name = match record.get("userName") {
        Some(user_name) => user_name.clone(),
        None => legacy
            .as_ref()
            .and_then(|legacy| legacy.user_name.clone())
            .map_or(Value::Null, Value::String),
    };
    let settings = checked_settings(readable, &user_name);
    // Only a value that was read in full is ever replaced without a save.
    let complete =
        settings.is_ok() && unreadable.is_empty() && (stored.bots.is_none() || saved.is_object());
    let fallback = default_assistant(legacy.as_ref(), &presets);
    Loaded {
        settings: with_assistant(settings.unwrap_or_default(), fallback),
        stale: complete && (!migrated || listed.iter().any(names_profile)),
        unreadable,
    }
}

/// `record`'s fields over `current`, checked as a whole, the kept
/// assistant included.
fn merged(
    record: &Map<String, Value>,
    current: BotSettings,
    presets: &HarnessPresetSettings,
) -> Result<BotSettings, Invalid> {
    let assistant = current
        .bot(ASSISTANT_BOT_ID)
        .cloned()
        .unwrap_or_else(|| default_assistant(None, presets));
    let bots = match record.get("bots") {
        None => current.bots,
        Some(Value::Array(bots)) => {
            let bots = bots
                .iter()
                .enumerate()
                .map(|(index, bot)| {
                    checked_bot(&with_own_profile(bot, presets))
                        .map_err(|invalid| invalid.within(&format!("bots[{index}]")))
                })
                .collect::<Result<Vec<_>, _>>()?;
            // Checked as submitted first, so a problem names the bot's
            // place in what was sent.
            checked_settings(bots, &Value::Null)?.bots
        }
        Some(_) => return Err(Invalid::at("bots", "expected an array")),
    };
    let user_name = match record.get("userName") {
        None => current.user_name.map_or(Value::Null, Value::String),
        Some(user_name) => user_name.clone(),
    };
    let settings = with_assistant(
        BotSettings {
            bots,
            user_name: None,
        },
        assistant,
    );
    checked_settings(settings.bots, &user_name)
}

/// The assistant always reaches every project and leads the list.
fn with_assistant(mut settings: BotSettings, current: Bot) -> BotSettings {
    let mut assistant = settings
        .bots
        .iter()
        .find(|bot| bot.id == ASSISTANT_BOT_ID)
        .cloned()
        .unwrap_or(current);
    assistant.purview = BotPurview::All;
    settings.bots.retain(|bot| bot.id != ASSISTANT_BOT_ID);
    settings.bots.insert(0, assistant);
    settings
}

/// Whether a saved bot still names a profile instead of keeping its own
/// settings.
fn names_profile(saved: &Value) -> bool {
    saved
        .as_object()
        .is_some_and(|bot| !bot.contains_key("harness"))
}

/// A bot that still names a profile, with a copy of that profile's settings.
fn with_own_profile(bot: &Value, presets: &HarnessPresetSettings) -> Value {
    let Some(fields) = bot.as_object().filter(|_| names_profile(bot)) else {
        return bot.clone();
    };
    let mut fields = fields.clone();
    let profile = profile_from(fields.get("presetId").and_then(Value::as_str), presets);
    fields.insert("harness".to_owned(), Value::from(profile.harness.as_str()));
    fields.insert("model".to_owned(), profile.model.into());
    fields.insert("reasoning".to_owned(), profile.reasoning.into());
    fields.insert("serviceTier".to_owned(), profile.service_tier.into());
    Value::Object(fields)
}

struct Profile {
    harness: HarnessId,
    model: Option<String>,
    reasoning: Option<String>,
    service_tier: Option<String>,
}

/// A profile's settings; a profile that's gone, or none, runs Codex with
/// its own configuration.
fn profile_from(preset_id: Option<&str>, presets: &HarnessPresetSettings) -> Profile {
    match preset_id.and_then(|id| presets.presets.iter().find(|preset| preset.id == id)) {
        Some(preset) => Profile {
            harness: preset.harness,
            model: preset.model.clone(),
            reasoning: preset.reasoning.clone(),
            service_tier: preset.service_tier.clone(),
        },
        None => Profile {
            harness: HarnessId::Codex,
            model: None,
            reasoning: None,
            service_tier: None,
        },
    }
}

/// What the assistant was configured with before it became a bot.
struct Legacy {
    enabled: bool,
    voice: Option<BotVoiceName>,
    preset_id: Option<String>,
    forward_notifications: bool,
    voice_profile: BotVoiceProfile,
    voice_acknowledgements: BotVoiceAcknowledgements,
    user_name: Option<String>,
    memory_enabled: bool,
    memory_budget_tokens: u32,
}

impl Default for Legacy {
    fn default() -> Self {
        Self {
            enabled: true,
            voice: None,
            preset_id: None,
            forward_notifications: true,
            voice_profile: BotVoiceProfile::Codex,
            voice_acknowledgements: BotVoiceAcknowledgements::Default,
            user_name: None,
            memory_enabled: true,
            memory_budget_tokens: 4000,
        }
    }
}

/// The legacy settings, read as their zod schema did: a switch that isn't a
/// boolean voids them all, other fields fall back on their own. A Codex
/// profile replaces a preset that isn't one.
fn legacy(saved: Option<&str>, presets: &HarnessPresetSettings) -> Legacy {
    let saved: Value = saved
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or(Value::Null);
    let mut legacy = read_legacy(&saved).unwrap_or_default();
    let codex: Vec<&str> = presets
        .presets
        .iter()
        .filter(|preset| preset.harness == HarnessId::Codex)
        .map(|preset| preset.id.as_str())
        .collect();
    if !legacy
        .preset_id
        .as_deref()
        .is_some_and(|id| codex.contains(&id))
    {
        legacy.preset_id = presets
            .default_preset_id_by_harness
            .codex
            .clone()
            .or_else(|| codex.first().map(|id| (*id).to_owned()));
    }
    legacy
}

fn read_legacy(saved: &Value) -> Option<Legacy> {
    let fields = saved.as_object()?;
    let switch = |name: &str| match fields.get(name) {
        None => Some(true),
        Some(value) => value.as_bool(),
    };
    let caught = |name: &str| fields.get(name).cloned().unwrap_or(Value::Null);
    Some(Legacy {
        enabled: switch("enabled")?,
        forward_notifications: switch("forwardNotifications")?,
        memory_enabled: switch("memoryEnabled")?,
        voice: serde_json::from_value(caught("voice")).unwrap_or(None),
        preset_id: fields
            .get("presetId")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|id| (1..=160).contains(&utf16_len(id)))
            .map(str::to_owned),
        voice_profile: serde_json::from_value(caught("voiceProfile")).unwrap_or_default(),
        voice_acknowledgements: serde_json::from_value(caught("voiceAcknowledgements"))
            .unwrap_or_default(),
        user_name: fields
            .get("userName")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|name| !name.is_empty() && utf16_len(name) <= 60)
            .map(str::to_owned),
        memory_budget_tokens: fields
            .get("memoryBudgetTokens")
            .and_then(Value::as_u64)
            .and_then(|budget| u32::try_from(budget).ok())
            .filter(|budget| MEMORY_BUDGETS.contains(budget))
            .unwrap_or(4000),
    })
}

/// The assistant before the owner saves it.
fn default_assistant(legacy: Option<&Legacy>, presets: &HarnessPresetSettings) -> Bot {
    let defaults = Legacy::default();
    let legacy = legacy.unwrap_or(&defaults);
    let profile = profile_from(legacy.preset_id.as_deref(), presets);
    Bot {
        id: ASSISTANT_BOT_ID.to_owned(),
        name: "Assistant".to_owned(),
        host: None,
        harness: profile.harness,
        model: profile.model,
        reasoning: profile.reasoning,
        service_tier: profile.service_tier,
        avatar: BotAvatar {
            kind: BotAvatarKind::Mark,
            look: default_assistant_look(),
            emoji: None,
            picture: None,
        },
        purview: BotPurview::All,
        instructions: String::new(),
        enabled: legacy.enabled,
        memory: legacy.memory_enabled,
        memory_budget_tokens: legacy.memory_budget_tokens,
        voice: BotVoice {
            enabled: true,
            voice: legacy.voice,
            profile: legacy.voice_profile,
            acknowledgements: legacy.voice_acknowledgements,
        },
        digests: legacy.forward_notifications,
        focus: true,
        requests: false,
        discord: Default::default(),
        pinned: false,
    }
}

/// The settings around checked bots: at most 21, unique IDs and names.
fn checked_settings(bots: Vec<Bot>, user_name: &Value) -> Result<BotSettings, Invalid> {
    if bots.len() > MAX_BOTS {
        return Err(Invalid::at(
            "bots",
            format!("at most {MAX_BOTS} bots are allowed"),
        ));
    }
    let user_name = match user_name {
        Value::Null => None,
        Value::String(name) => {
            let name = js_trim(name);
            if utf16_len(name) > 60 {
                return Err(Invalid::at("userName", "must be at most 60 characters"));
            }
            (!name.is_empty()).then(|| name.to_owned())
        }
        _ => return Err(Invalid::at("userName", "expected a string or null")),
    };
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    for (index, bot) in bots.iter().enumerate() {
        if !ids.insert(bot.id.as_str()) {
            return Err(Invalid::at(
                format!("bots[{index}].id"),
                format!("duplicate bot id: {}", bot.id),
            ));
        }
        if !names.insert(bot.name.to_lowercase()) {
            return Err(Invalid::at(
                format!("bots[{index}].name"),
                format!("a bot named '{}' already exists", bot.name),
            ));
        }
    }
    Ok(BotSettings { bots, user_name })
}

/// One bot, its text trimmed and every value checked.
fn checked_bot(saved: &Value) -> Result<Bot, Invalid> {
    let mut bot: Bot = serde_json::from_value(saved.clone())
        .map_err(|error| Invalid::at("", error.to_string()))?;
    bot.id = text(&bot.id, "id", 1, 80)?;
    bot.name = text(&bot.name, "name", 1, 40)?;
    bot.model = optional_text(bot.model.as_deref(), "model", 160)?;
    bot.reasoning = optional_text(bot.reasoning.as_deref(), "reasoning", 60)?;
    bot.service_tier = optional_text(bot.service_tier.as_deref(), "serviceTier", 60)?;
    bot.avatar = checked_avatar(bot.avatar).map_err(|invalid| invalid.within("avatar"))?;
    if let BotPurview::Projects { project_ids } = &mut bot.purview {
        if !(1..=50).contains(&project_ids.len()) {
            return Err(Invalid::at(
                "purview.projectIds",
                "must name 1 to 50 projects",
            ));
        }
        for (index, id) in project_ids.iter_mut().enumerate() {
            *id = text(id, &format!("purview.projectIds[{index}]"), 1, 200)?;
        }
    }
    bot.instructions = js_trim(&bot.instructions).to_owned();
    if utf16_len(&bot.instructions) > 2000 {
        return Err(Invalid::at(
            "instructions",
            "must be at most 2000 characters",
        ));
    }
    if !MEMORY_BUDGETS.contains(&bot.memory_budget_tokens) {
        return Err(Invalid::at(
            "memoryBudgetTokens",
            "must be 2000, 4000 or 8000",
        ));
    }
    let ids = &mut bot.discord.allowed_user_ids;
    if ids.len() > 20 {
        return Err(Invalid::at(
            "discord.allowedUserIds",
            "must list at most 20 users",
        ));
    }
    let mut seen = HashSet::new();
    let mut unique = Vec::with_capacity(ids.len());
    for (index, id) in ids.iter().enumerate() {
        let id = js_trim(id);
        if !SNOWFLAKE.is_match(id) {
            return Err(Invalid::at(
                format!("discord.allowedUserIds[{index}]"),
                "use a Discord user ID",
            ));
        }
        if seen.insert(id.to_owned()) {
            unique.push(id.to_owned());
        }
    }
    *ids = unique;
    if bot.model.is_none() && bot.reasoning.is_some() {
        return Err(Invalid::at("reasoning", "reasoning requires a model"));
    }
    if bot.service_tier.is_some() && !AgentCapabilities::of(bot.harness).features.service_tier {
        return Err(Invalid::at(
            "serviceTier",
            "only Codex bots select a service tier",
        ));
    }
    Ok(bot)
}

fn checked_avatar(mut avatar: BotAvatar) -> Result<BotAvatar, Invalid> {
    if let Some(emoji) = &avatar.emoji {
        let emoji = js_trim(emoji);
        if !single_emoji(emoji) {
            return Err(Invalid::at("emoji", "use one emoji"));
        }
        avatar.emoji = Some(emoji.to_owned());
    }
    if let Some(picture) = &avatar.picture {
        let max = (MAX_PICTURE_BYTES * 4).div_ceil(3) + 64;
        if picture.len() > max || !PICTURE.is_match(picture) {
            return Err(Invalid::at(
                "picture",
                "use a PNG, JPEG or WebP picture of at most 64 KiB",
            ));
        }
    }
    match avatar.kind {
        BotAvatarKind::Emoji if avatar.emoji.is_none() => {
            Err(Invalid::at("emoji", "choose an emoji"))
        }
        BotAvatarKind::Picture if avatar.picture.is_none() => {
            Err(Invalid::at("picture", "choose a picture"))
        }
        _ => Ok(avatar),
    }
}

/// One user-perceived character that is an emoji, so a name or a sentence
/// can't stand in for an avatar.
fn single_emoji(text: &str) -> bool {
    !text.is_empty()
        && utf16_len(text) <= 32
        && text.graphemes(true).count() == 1
        && PICTOGRAPHIC.is_match(text)
}

/// Trimmed text of `min` to `max` UTF-16 units, as zod counts them.
fn text(value: &str, field: &str, min: usize, max: usize) -> Result<String, Invalid> {
    let trimmed = js_trim(value);
    if (min..=max).contains(&utf16_len(trimmed)) {
        Ok(trimmed.to_owned())
    } else {
        Err(Invalid::at(
            field,
            format!("must be {min} to {max} characters"),
        ))
    }
}

fn optional_text(value: Option<&str>, field: &str, max: usize) -> Result<Option<String>, Invalid> {
    value.map(|value| text(value, field, 1, max)).transpose()
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}
