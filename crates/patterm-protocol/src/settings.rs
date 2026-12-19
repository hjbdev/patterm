//! Owner settings for how the client looks and lays itself out.
//!
//! A missing field takes its default. A stored value that no longer reads,
//! such as one from an older version, reads as the defaults for the whole
//! setting; a client sending one is refused.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

use crate::Bounded;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(default, rename_all = "camelCase")]
#[ts(export_to = "settings.ts")]
pub struct AppearanceSettings {
    pub ui_font: UiFont,
    pub terminal_font: TerminalFont,
    #[ts(type = "number")]
    pub terminal_font_size_px: Bounded<10, 24>,
    #[ts(type = "number")]
    pub mobile_terminal_font_size_px: Bounded<10, 24>,
    pub terminal_container: bool,
    #[ts(type = "number")]
    pub conversation_font_size_px: Bounded<12, 22>,
    #[ts(type = "number")]
    pub mobile_conversation_font_size_px: Bounded<12, 22>,
    pub conversation_width: ConversationWidth,
    pub conversation_breakout: ConversationBreakout,
    /// Whether a collapsed tool group names its skills and MCP tools, as in
    /// "MCP (list_issues)".
    pub conversation_tool_names: bool,
    /// Whether a conversation shows the messages and reports other agents
    /// sent it. Delivery is the same either way.
    pub conversation_agent_messages: bool,
    pub history_import_toasts: bool,
    pub diff_viewer: DiffViewer,
    /// Whether the Personal project is listed. Hidden, it still lists while
    /// an agent or process runs there.
    pub personal_project: bool,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            ui_font: UiFont::default(),
            terminal_font: TerminalFont::default(),
            terminal_font_size_px: Bounded::new(14),
            mobile_terminal_font_size_px: Bounded::new(12),
            terminal_container: true,
            conversation_font_size_px: Bounded::new(14),
            mobile_conversation_font_size_px: Bounded::new(14),
            conversation_width: ConversationWidth::default(),
            conversation_breakout: ConversationBreakout::default(),
            conversation_tool_names: false,
            conversation_agent_messages: false,
            history_import_toasts: true,
            diff_viewer: DiffViewer::default(),
            personal_project: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(default, rename_all = "camelCase")]
#[ts(export_to = "settings.ts")]
pub struct UiFont {
    pub preset: UiFontPreset,
    #[ts(type = "string")]
    pub custom_family: FontFamily,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "settings.ts")]
pub enum UiFontPreset {
    #[default]
    Inter,
    Geist,
    FiraSans,
    IbmPlexSans,
    System,
    Custom,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(default, rename_all = "camelCase")]
#[ts(export_to = "settings.ts")]
pub struct TerminalFont {
    pub preset: TerminalFontPreset,
    #[ts(type = "string")]
    pub custom_family: FontFamily,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "settings.ts")]
pub enum TerminalFontPreset {
    #[default]
    JetbrainsNerd,
    JetbrainsMono,
    GeistMono,
    FiraCode,
    Iosevka,
    IbmPlexMono,
    SourceCodePro,
    ComicMono,
    SystemMono,
    Custom,
}

/// A CSS font family the owner typed, trimmed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct FontFamily(String);

impl FontFamily {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for FontFamily {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let family = String::deserialize(deserializer)?.trim().to_owned();
        // The TypeScript server counted UTF-16 code units.
        if family.encode_utf16().count() > 240 {
            return Err(D::Error::custom("a font family has at most 240 characters"));
        }
        Ok(Self(family))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "settings.ts")]
pub enum ConversationWidth {
    Narrow,
    #[default]
    Default,
    Wide,
    Full,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "settings.ts")]
pub enum ConversationBreakout {
    #[default]
    Off,
    Wider,
    Full,
}

/// How the worktree diff viewer lays out a review.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export_to = "settings.ts")]
pub enum DiffViewer {
    /// A file tree.
    #[default]
    Drawer,
    /// A review deck.
    Deck,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(default, rename_all = "camelCase")]
#[ts(export_to = "settings.ts")]
pub struct WorkspaceLayout {
    #[ts(type = "number")]
    pub terminal_width_percent: Bounded<30, 100>,
}

impl Default for WorkspaceLayout {
    fn default() -> Self {
        Self {
            terminal_width_percent: Bounded::new(100),
        }
    }
}

/// Which sidebar projects and sections are expanded.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default, rename_all = "camelCase")]
#[ts(export_to = "settings.ts")]
pub struct SidebarState {
    pub projects: Vec<String>,
    pub sections: Vec<String>,
    pub known_projects: Vec<String>,
    pub known_sections: Vec<String>,
}

/// Which harnesses' idle agents compact just before their prompt cache
/// expires. A missing harness is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export_to = "settings.ts")]
pub struct IdleCompactionSettings {
    pub claude: bool,
    pub codex: bool,
    pub opencode: bool,
}

impl Default for IdleCompactionSettings {
    fn default() -> Self {
        Self {
            claude: true,
            codex: true,
            opencode: true,
        }
    }
}

/// The settings, and how many minutes each harness's agents idle before
/// they compact.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "settings.ts")]
pub struct IdleCompaction {
    pub settings: IdleCompactionSettings,
    pub after_minutes: IdleCompactionMinutes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "settings.ts")]
pub struct IdleCompactionMinutes {
    pub claude: u32,
    pub codex: u32,
    pub opencode: u32,
}
