//! Whether agents may show figures, HTML figures (`html_render` and saved
//! HTML templates), and sandboxed MCP Apps.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `GET` and `PUT /api/settings/figures`: whether agents may show figures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FigureSettings {
    pub enabled: bool,
}

/// A page as its `html_render` call sent it: the agent's own HTML, or a
/// saved template and the data it draws.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FigurePage {
    Html {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        title: String,
        html: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<i64>,
    },
    Template {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        title: String,
        template: String,
        data: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<i64>,
    },
}

/// The template version a figure drew.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FigureTemplateRef {
    pub name: String,
    pub version: u32,
}

/// `GET /api/figures/{sha256}`: a validated page Patterm stored when an
/// agent rendered it, with the stored copies of its local images and
/// videos by the path the page names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredFigure {
    pub page: FigurePage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<FigureTemplateRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<HashMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub videos: Option<HashMap<String, String>>,
}

/// `GET /api/figure-templates/page?name=&version=`.
#[derive(Clone, Debug, Deserialize)]
pub struct TemplatePageQuery {
    pub name: String,
    pub version: u32,
}

/// The page of one saved template version, which only Patterm's renderer
/// reads.
#[derive(Clone, Debug, Serialize)]
pub struct TemplatePage {
    pub html: String,
    pub sha256: String,
}

/// Who published a template version, as Patterm recorded the caller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplatePublisher {
    pub role: String,
    pub name: Option<String>,
}

/// One published template version, without its page, schema or example.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateVersion {
    pub name: String,
    pub version: u32,
    pub description: String,
    pub sha256: String,
    pub published_by: TemplatePublisher,
    pub published_at: String,
}

/// `GET /api/settings/figure-templates`: every version, newest first within
/// each name.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TemplateHistory {
    pub versions: Vec<TemplateVersion>,
}

/// `GET /api/figures/{sha256}/document`: a stored HTML figure assembled with
/// Patterm's theme, fonts, bootstrap bridge, and inline data-URL images, ready
/// for the sandboxed `/figure-frame` iframe.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderedHtmlFigure {
    pub sha256: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    /// Fully assembled HTML document (with theme, fonts, bootstrap, and inline images).
    pub html: String,
    /// Original author HTML (or template HTML) for the Source inspector.
    pub source_html: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<FigureTemplateRef>,
    /// Placeholder -> stored video SHA-256 map for `/api/figure-video/{sha256}`.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub videos: HashMap<String, String>,
}

/// `GET /api/figure-templates/example?name=&version=`: one saved HTML template
/// version's example data with the assembled document, for Settings preview.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateExample {
    pub name: String,
    pub version: u32,
    pub html: String,
    pub source_html: String,
    pub sha256: String,
    pub data: Value,
}

/// Content Security Policy domain allowlists declared by an MCP App resource.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppCsp {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connect_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frame_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base_uri_domains: Vec<String>,
}

/// Device/browser permissions requested by an MCP App resource.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppPermissions {
    #[serde(default)]
    pub camera: bool,
    #[serde(default)]
    pub microphone: bool,
    #[serde(default)]
    pub geolocation: bool,
    #[serde(default)]
    pub clipboard_write: bool,
}

/// `GET /api/mcp-apps/{sha256}`: a stored MCP App figure snapshot captured when
/// an external MCP tool with `_meta.ui.resourceUri` ran.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredMcpAppFigure {
    pub sha256: String,
    pub server_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_revision: Option<String>,
    pub server_name: String,
    pub tool_name: String,
    #[serde(default)]
    pub tool_description: String,
    pub title: String,
    pub resource_uri: String,
    pub tool_input: Value,
    /// Full MCP `CallToolResult` (`content`, optional `structuredContent`, `isError`, `_meta`).
    pub tool_result: Value,
    pub html: String,
    #[serde(default)]
    pub csp: McpAppCsp,
    #[serde(default)]
    pub permissions: McpAppPermissions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefers_border: Option<bool>,
    pub created_at: String,
}

/// `POST /api/mcp-apps/{sha256}/tools/call`: a tool invocation initiated by an
/// interactive MCP App view, strictly pinned to that app's originating server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpAppToolCallRequest {
    pub name: String,
    #[serde(default)]
    pub arguments: serde_json::Map<String, Value>,
    /// Set only after explicit owner confirmation in the host UI for tools whose
    /// policy is `ask`.
    #[serde(default)]
    pub confirmed: bool,
}

/// Reply to `POST /api/mcp-apps/{sha256}/tools/call`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum McpAppToolCallResponse {
    Ok {
        result: Value,
    },
    ConfirmationRequired {
        server_name: String,
        tool_name: String,
        description: String,
        hint: String,
        arguments: Value,
    },
}

/// `POST /api/mcp-apps/{sha256}/resources/read`: a resource read initiated by
/// an interactive MCP App view, pinned to that app's originating server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpAppResourceReadRequest {
    pub uri: String,
}

/// Reply to `POST /api/mcp-apps/{sha256}/resources/read`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppResourceReadResponse {
    pub contents: Vec<Value>,
}

/// Mouse button identifiers forwarded to the desktop CEF OSR sidecar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpAppMouseButton {
    Left,
    Middle,
    Right,
}

/// Keyboard event phases forwarded to the desktop CEF OSR sidecar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpAppKeyKind {
    KeyDown,
    KeyUp,
    Char,
}

/// Line-delimited JSON commands sent over stdin from `patterm-ui` (desktop) to
/// the lazy out-of-process `patterm-browser-engine` CEF OSR sidecar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum McpAppEngineCommand {
    Open {
        slot_key: String,
        url: String,
        host_origin: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cookie: Option<String>,
        shm_path: String,
        width: u32,
        height: u32,
        scale_factor: f32,
    },
    Resize {
        slot_key: String,
        width: u32,
        height: u32,
        scale_factor: f32,
    },
    MouseMove {
        slot_key: String,
        x: i32,
        y: i32,
        leave: bool,
        modifiers: u32,
    },
    MouseButton {
        slot_key: String,
        x: i32,
        y: i32,
        button: McpAppMouseButton,
        up: bool,
        click_count: i32,
        modifiers: u32,
    },
    Wheel {
        slot_key: String,
        x: i32,
        y: i32,
        delta_x: i32,
        delta_y: i32,
        modifiers: u32,
    },
    Key {
        slot_key: String,
        kind: McpAppKeyKind,
        windows_key_code: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        character: Option<char>,
        modifiers: u32,
    },
    Text {
        slot_key: String,
        text: String,
    },
    Focus {
        slot_key: String,
        focused: bool,
    },
    SetDisplayMode {
        slot_key: String,
        fullscreen: bool,
    },
    SetFigureState {
        slot_key: String,
        answers: std::collections::HashMap<String, String>,
        can_answer: bool,
    },
    ResolveMessage {
        slot_key: String,
        token: u32,
        accepted: bool,
    },
    Close {
        slot_key: String,
    },
    Shutdown,
}

/// Line-delimited JSON events emitted over stdout by `patterm-browser-engine`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum McpAppEngineEvent {
    Ready {
        version: String,
    },
    /// Tightly-packed RGBA8 pixels have been written to the slot's shared-memory file.
    Frame {
        slot_key: String,
        width: u32,
        height: u32,
        seq: u64,
        byte_len: usize,
    },
    SizeChanged {
        slot_key: String,
        height: f32,
    },
    DisplayModeChanged {
        slot_key: String,
        fullscreen: bool,
    },
    Message {
        slot_key: String,
        text: String,
        token: u32,
    },
    OpenLink {
        slot_key: String,
        url: String,
    },
    Closed {
        slot_key: String,
    },
    Error {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slot_key: Option<String>,
        message: String,
    },
}
