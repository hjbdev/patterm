//! Terminal requests on the `/api/events` socket, as `patterm:terminal:<op>`.
//! Each names the terminal by its `ptyProcessId`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

/// `patterm:terminal:subscribe`. A subscriber that controls the terminal
/// may send its pane size; it applies before the first snapshot.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "terminals.ts")]
pub struct TerminalSubscribe {
    pub process_id: String,
    pub subscribed: bool,
    #[serde(flatten)]
    #[ts(skip)]
    pub size: Option<TerminalSize>,
}

/// A pane's size: `cols` and `rows` with the cell size in pixels, and the
/// client's resize sequence, which only grows.
#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "terminals.ts")]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    #[ts(optional)]
    pub cell_width: Option<u16>,
    #[serde(default)]
    #[ts(optional)]
    pub cell_height: Option<u16>,
    #[serde(default)]
    #[ts(optional)]
    pub resize_seq: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "terminals.ts")]
pub struct TerminalSubscribed {
    pub ok: bool,
    pub process_id: String,
    pub controlling: bool,
    pub resized: bool,
    /// The size the terminal took when `resized`: smaller than asked when
    /// the request was over the cell limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cols: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rows: Option<u16>,
}

/// `patterm:terminal:resize`.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "terminals.ts")]
pub struct TerminalResize {
    pub process_id: String,
    #[serde(flatten)]
    pub size: TerminalSize,
}

/// `patterm:terminal:configure`: how often the terminal sends frames.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "terminals.ts")]
pub struct TerminalConfigure {
    pub process_id: String,
    /// Up to 1000.
    pub target_frame_interval_ms: f64,
}

/// Any other `patterm:terminal:<op>`. The parameters pass to the terminal
/// host as sent; it validates them.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "terminals.ts")]
pub struct TerminalRequest {
    pub process_id: String,
    #[serde(flatten)]
    #[ts(skip)]
    pub params: Map<String, Value>,
}
