//! Automatic summaries: the `auto_summaries.v1` setting, its status, and the
//! recap a workbench session shows. Field names and defaults are the
//! TypeScript `AutoSummarySettings`'s, so stored values carry over.

use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

/// The harness CLI that writes summaries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "autoSummaries.ts")]
pub enum SummaryProvider {
    #[default]
    Claude,
    Codex,
    Opencode,
}

impl SummaryProvider {
    pub const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Opencode];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
        }
    }

    /// The name people know the CLI by.
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Opencode => "OpenCode",
        }
    }
}

/// The model each provider summarises with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "autoSummaries.ts")]
pub struct SummaryModels {
    pub claude: String,
    pub codex: String,
    pub opencode: String,
}

impl Default for SummaryModels {
    fn default() -> Self {
        Self {
            claude: "haiku".to_owned(),
            codex: "gpt-5.6-luna".to_owned(),
            opencode: "gpt-5.6-luna".to_owned(),
        }
    }
}

impl SummaryModels {
    pub fn of(&self, provider: SummaryProvider) -> &str {
        match provider {
            SummaryProvider::Claude => &self.claude,
            SummaryProvider::Codex => &self.codex,
            SummaryProvider::Opencode => &self.opencode,
        }
    }
}

/// The reasoning level each provider asks for; null keeps the model's own.
/// OpenCode's stateless endpoint takes none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "autoSummaries.ts")]
pub struct SummaryReasoning {
    pub claude: Option<String>,
    pub codex: Option<String>,
}

impl Default for SummaryReasoning {
    fn default() -> Self {
        Self {
            claude: None,
            codex: Some("low".to_owned()),
        }
    }
}

/// The `auto_summaries.v1` setting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default, rename_all = "camelCase")]
#[ts(export_to = "autoSummaries.ts")]
pub struct AutoSummarySettings {
    pub enabled: bool,
    pub provider: SummaryProvider,
    pub models: SummaryModels,
    pub reasoning: SummaryReasoning,
    /// 15, 30 or 60.
    pub interval_seconds: u16,
    /// Name agents nobody has named, from the same request as their summary.
    pub titles: bool,
}

impl Default for AutoSummarySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: SummaryProvider::Claude,
            models: SummaryModels::default(),
            reasoning: SummaryReasoning::default(),
            interval_seconds: 30,
            titles: true,
        }
    }
}

pub const SUMMARY_INTERVALS: [u16; 3] = [15, 30, 60];
const MAX_MODEL_CHARS: usize = 120;
const MAX_REASONING_CHARS: usize = 60;

impl AutoSummarySettings {
    /// Checks every field as the TypeScript schema did, trimming model IDs
    /// and reasoning levels on the way.
    pub fn validated(mut self) -> Result<Self, String> {
        if !SUMMARY_INTERVALS.contains(&self.interval_seconds) {
            return Err("The summary interval must be 15, 30 or 60 seconds".to_owned());
        }
        for provider in SummaryProvider::ALL {
            let model = match provider {
                SummaryProvider::Claude => &mut self.models.claude,
                SummaryProvider::Codex => &mut self.models.codex,
                SummaryProvider::Opencode => &mut self.models.opencode,
            };
            *model = model.trim().to_owned();
            if model.is_empty() || model.chars().count() > MAX_MODEL_CHARS {
                return Err(format!(
                    "The {} summary model must be 1 to {MAX_MODEL_CHARS} characters",
                    provider.label()
                ));
            }
        }
        for text in [&mut self.reasoning.claude, &mut self.reasoning.codex]
            .into_iter()
            .flatten()
        {
            *text = text.trim().to_owned();
            if !reasoning_level(text) {
                return Err(
                    "A reasoning level is a letter or digit, then up to 59 letters, digits, - or _"
                        .to_owned(),
                );
            }
        }
        Ok(self)
    }

    /// Applies the fields `patch` names, keeping the rest.
    pub fn merge(mut self, patch: AutoSummarySettingsPatch) -> Self {
        if let Some(enabled) = patch.enabled {
            self.enabled = enabled;
        }
        if let Some(provider) = patch.provider {
            self.provider = provider;
        }
        if let Some(models) = patch.models {
            if let Some(model) = models.claude {
                self.models.claude = model;
            }
            if let Some(model) = models.codex {
                self.models.codex = model;
            }
            if let Some(model) = models.opencode {
                self.models.opencode = model;
            }
        }
        if let Some(reasoning) = patch.reasoning {
            if let Some(level) = reasoning.claude {
                self.reasoning.claude = level;
            }
            if let Some(level) = reasoning.codex {
                self.reasoning.codex = level;
            }
        }
        if let Some(interval) = patch.interval_seconds {
            self.interval_seconds = interval;
        }
        if let Some(titles) = patch.titles {
            self.titles = titles;
        }
        self
    }
}

/// Levels become CLI arguments, so they must not look like flags.
fn reasoning_level(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && text.chars().count() <= MAX_REASONING_CHARS
        && chars.all(|char| char.is_ascii_alphanumeric() || char == '-' || char == '_')
}

/// A change to `auto_summaries.v1`: only the fields given change. Clients
/// send the whole [`AutoSummarySettings`], which reads as a patch too.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoSummarySettingsPatch {
    pub enabled: Option<bool>,
    pub provider: Option<SummaryProvider>,
    pub models: Option<SummaryModelsPatch>,
    pub reasoning: Option<SummaryReasoningPatch>,
    pub interval_seconds: Option<u16>,
    pub titles: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SummaryModelsPatch {
    pub claude: Option<String>,
    pub codex: Option<String>,
    pub opencode: Option<String>,
}

/// A level given as null goes back to the model's own; one left out stays.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct SummaryReasoningPatch {
    #[serde(default, deserialize_with = "present")]
    pub claude: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub codex: Option<Option<String>>,
}

/// Tells a field given as null from one left out.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

/// Whether a provider's CLI was discovered, and why not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "autoSummaries.ts")]
pub struct SummaryProviderStatus {
    pub provider: SummaryProvider,
    pub available: bool,
    pub reason: Option<String>,
}

/// The setting with each provider's availability, and the summariser's
/// state on this host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "autoSummaries.ts")]
pub struct AutoSummaryStatus {
    pub settings: AutoSummarySettings,
    pub providers: Vec<SummaryProviderStatus>,
    /// Summaries being written now.
    pub in_flight: u32,
    pub last_error: Option<String>,
    pub last_error_at: Option<String>,
}

/// A session's latest recap, as the workbench shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "autoSummaries.ts")]
pub struct AutoSummaryDto {
    /// `complete`, `partial` or `catching_up`; null before coverage was kept.
    pub coverage: Option<String>,
    pub text: String,
    /// One line on what the agent is doing.
    pub status: Option<String>,
    pub generated_at: String,
    pub provider: String,
    pub model: String,
}
