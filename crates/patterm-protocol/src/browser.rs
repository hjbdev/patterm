//! An agent's browser, as the client sees it: whether it runs, its tabs, the
//! frames it shows, and the user's input. Field names are camelCase, as the
//! TypeScript server sent them.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "browser.ts")]
pub struct BrowserTab {
    pub target_id: String,
    pub url: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "browser.ts")]
pub struct BrowserHelpRequest {
    pub reason: String,
    pub requested_at: String,
}

/// Chrome for Testing on this machine: Patterm downloads it on first use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
#[ts(export_to = "browser.ts")]
pub enum ChromeInstallState {
    Absent,
    #[serde(rename_all = "camelCase")]
    Downloading {
        version: String,
        #[ts(type = "number")]
        received_bytes: u64,
        #[ts(type = "number")]
        total_bytes: u64,
    },
    Extracting {
        version: String,
    },
    Installed {
        version: String,
    },
    Error {
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "browser.ts")]
pub struct BrowserState {
    pub running: bool,
    /// On its own virtual display, rather than headless.
    pub headed: bool,
    pub version: Option<String>,
    pub install: ChromeInstallState,
    pub tabs: Vec<BrowserTab>,
    pub active_target_id: Option<String>,
    pub help: Option<BrowserHelpRequest>,
}

/// The newest screencast frame, or `data: null` when none came in time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "browser.ts")]
pub struct BrowserFrame {
    #[ts(type = "number")]
    pub seq: u64,
    /// A JPEG, base64-encoded.
    pub data: Option<String>,
    /// The page area the frame shows, in CSS pixels, for mapping input.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target_id: Option<String>,
}

/// `GET /api/browser/{process_id}/frame`: the first frame after `after`
/// (default 0), waiting up to `wait_ms` (default 20 s, at most 25 s).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "browser.ts")]
pub struct BrowserFrameQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub after: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub wait_ms: Option<u64>,
}

impl BrowserFrameQuery {
    pub const DEFAULT_WAIT_MS: u64 = 20_000;
    pub const MAX_WAIT_MS: u64 = 25_000;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "browser.ts")]
pub enum MouseEventType {
    #[serde(rename = "mousePressed")]
    Pressed,
    #[serde(rename = "mouseReleased")]
    Released,
    #[serde(rename = "mouseMoved")]
    Moved,
    #[serde(rename = "mouseWheel")]
    Wheel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export_to = "browser.ts")]
pub enum MouseButton {
    None,
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "browser.ts")]
pub enum KeyEventType {
    #[serde(rename = "keyDown")]
    Down,
    #[serde(rename = "keyUp")]
    Up,
    #[serde(rename = "rawKeyDown")]
    RawDown,
    #[serde(rename = "char")]
    Char,
}

/// The user's input, passed to the watched tab as CDP input events.
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
#[ts(export_to = "browser.ts")]
pub enum BrowserInput {
    #[serde(rename_all = "camelCase")]
    Mouse {
        #[serde(rename = "type")]
        event: MouseEventType,
        x: f64,
        y: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        button: Option<MouseButton>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        click_count: Option<u8>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        delta_x: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        delta_y: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        modifiers: Option<u8>,
    },
    #[serde(rename_all = "camelCase")]
    Key {
        #[serde(rename = "type")]
        event: KeyEventType,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        key: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        code: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        text: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        windows_virtual_key_code: Option<u8>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        modifiers: Option<u8>,
    },
    Text {
        text: String,
    },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum UncheckedInput {
    #[serde(rename_all = "camelCase")]
    Mouse {
        #[serde(rename = "type")]
        event: MouseEventType,
        x: f64,
        y: f64,
        #[serde(default, deserialize_with = "present")]
        button: Option<MouseButton>,
        #[serde(default, deserialize_with = "present")]
        click_count: Option<u8>,
        #[serde(default, deserialize_with = "present")]
        delta_x: Option<f64>,
        #[serde(default, deserialize_with = "present")]
        delta_y: Option<f64>,
        #[serde(default, deserialize_with = "present")]
        modifiers: Option<u8>,
    },
    #[serde(rename_all = "camelCase")]
    Key {
        #[serde(rename = "type")]
        event: KeyEventType,
        #[serde(default, deserialize_with = "present")]
        key: Option<String>,
        #[serde(default, deserialize_with = "present")]
        code: Option<String>,
        #[serde(default, deserialize_with = "present")]
        text: Option<String>,
        #[serde(default, deserialize_with = "present")]
        windows_virtual_key_code: Option<u8>,
        #[serde(default, deserialize_with = "present")]
        modifiers: Option<u8>,
    },
    Text {
        text: String,
    },
}

/// A field that may be left out but not sent as null, as Zod read it.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// Characters as JavaScript counts them: UTF-16 units.
fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

impl<'de> Deserialize<'de> for BrowserInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let coordinate = |name: &str, value: f64| {
            if value.is_finite() && (-10_000.0..=100_000.0).contains(&value) {
                Ok(value)
            } else {
                Err(D::Error::custom(format!(
                    "{name} must be between -10000 and 100000"
                )))
            }
        };
        let delta = |name: &str, value: Option<f64>| match value {
            Some(value) if !value.is_finite() || !(-10_000.0..=10_000.0).contains(&value) => Err(
                D::Error::custom(format!("{name} must be between -10000 and 10000")),
            ),
            value => Ok(value),
        };
        let modifiers = |value: Option<u8>| match value {
            Some(value) if value > 15 => Err(D::Error::custom("modifiers must be at most 15")),
            value => Ok(value),
        };
        let at_most = |name: &str, value: Option<String>, max: usize| match value {
            Some(value) if units(&value) > max => Err(D::Error::custom(format!(
                "{name} must be at most {max} characters"
            ))),
            value => Ok(value),
        };
        Ok(match UncheckedInput::deserialize(deserializer)? {
            UncheckedInput::Mouse {
                event,
                x,
                y,
                button,
                click_count,
                delta_x,
                delta_y,
                modifiers: bits,
            } => {
                if click_count.is_some_and(|count| count > 3) {
                    return Err(D::Error::custom("clickCount must be at most 3"));
                }
                Self::Mouse {
                    event,
                    x: coordinate("x", x)?,
                    y: coordinate("y", y)?,
                    button,
                    click_count,
                    delta_x: delta("deltaX", delta_x)?,
                    delta_y: delta("deltaY", delta_y)?,
                    modifiers: modifiers(bits)?,
                }
            }
            UncheckedInput::Key {
                event,
                key,
                code,
                text,
                windows_virtual_key_code,
                modifiers: bits,
            } => Self::Key {
                event,
                key: at_most("key", key, 32)?,
                code: at_most("code", code, 32)?,
                text: at_most("text", text, 8)?,
                windows_virtual_key_code,
                modifiers: modifiers(bits)?,
            },
            UncheckedInput::Text { text } => {
                if !(1..=10_000).contains(&units(&text)) {
                    return Err(D::Error::custom("text must be 1 to 10000 characters"));
                }
                Self::Text { text }
            }
        })
    }
}

/// A browser control request names the agent's process, which the socket's
/// control gate checks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "browser.ts")]
pub struct BrowserInputRequest {
    pub process_id: String,
    pub input: BrowserInput,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "browser.ts")]
pub struct BrowserNavigate {
    pub process_id: String,
    pub url: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UncheckedNavigate {
    process_id: String,
    url: String,
}

impl<'de> Deserialize<'de> for BrowserNavigate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = UncheckedNavigate::deserialize(deserializer)?;
        let web = raw
            .url
            .get(..8)
            .is_some_and(|start| start.to_ascii_lowercase().starts_with("https://"))
            || raw
                .url
                .get(..7)
                .is_some_and(|start| start.eq_ignore_ascii_case("http://"));
        // The server also checks that it parses as a URL.
        if units(&raw.url) > 4096 || !web {
            return Err(D::Error::custom(
                "Only http and https pages open in the browser",
            ));
        }
        Ok(Self {
            process_id: raw.process_id,
            url: raw.url,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "browser.ts")]
pub struct BrowserSelectTab {
    pub process_id: String,
    pub target_id: String,
}

/// The user finished, or declined, what the agent asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "browser.ts")]
pub struct BrowserHelpReply {
    pub process_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UncheckedHelpReply {
    process_id: String,
    #[serde(default, deserialize_with = "present")]
    note: Option<String>,
}

impl<'de> Deserialize<'de> for BrowserHelpReply {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = UncheckedHelpReply::deserialize(deserializer)?;
        let note = raw.note.map(|note| js_trim(&note).to_owned());
        if note.as_deref().is_some_and(|note| units(note) > 1000) {
            return Err(D::Error::custom("note must be at most 1000 characters"));
        }
        Ok(Self {
            process_id: raw.process_id,
            note: note.filter(|note| !note.is_empty()),
        })
    }
}

/// Trims as JavaScript's `String.prototype.trim` does (excludes U+0085, includes U+FEFF).
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

/// Whether the user's browser request started the agent's browser, which
/// may first need Chrome downloaded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "browser.ts")]
pub struct BrowserNavigated {
    pub ok: bool,
    pub starting: bool,
}
