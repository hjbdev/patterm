//! An agent's managed browser, watched and steered from the conversation
//! (`PeekBrowser.vue`, `lib/browser.ts`).
//!
//! The peek belongs to one agent process. Its state comes from
//! `GET /api/browser/{process_id}/state`, read again on every `browser` change
//! topic. Frames are long-polled one at a time from `/frame?after=seq`, so a slow
//! connection gets fewer frames rather than a backlog. Only the newest decoded
//! frame is kept; nothing is written to disk.
//!
//! Acting in the browser changes what every viewer sees, so it goes over the
//! socket as the agent's controller (`patterm:browser:*`), one call at a time, and
//! only on the user's own gesture. Closing the peek, switching agents, losing
//! the socket or any failed call drops what has not been sent rather than
//! sending it late. Nothing here acts in the browser on its own: an agent's
//! request for help only opens the peek.

use std::collections::{HashSet, VecDeque};

use base64::Engine as _;
use patterm_protocol::browser::{
    BrowserFrame, BrowserInput, BrowserState, BrowserTab, ChromeInstallState,
};
use rune::{Image, ImageLimits, TextEdit};
use rune_kit::SelectState;
use serde_json::{Value, json};

use super::{AppState, ConnState, Tab, url_encode_component};
use crate::net::NetCommand;

/// Calls that may wait to be sent; pointer moves and scrolling give way first.
const MAX_PENDING: usize = 24;
const MAX_DROPPABLE: usize = 6;
/// A frame larger than this is refused before decoding.
const MAX_FRAME_BASE64: usize = (8 * 1024 * 1024 / 3) * 4;
/// The largest side a screencast frame may have, in pixels, checked from its header
/// before any decoding and again by the decoder.
const MAX_FRAME_SIDE: u32 = 4096;
/// The page area a frame may claim, in CSS pixels, for mapping input.
const MAX_PAGE_SIDE: u32 = 8192;
/// Decoder bounds for a frame: no mips, and at most 64 MiB of pixels.
const FRAME_LIMITS: ImageLimits = ImageLimits::new()
    .with_max_side(MAX_FRAME_SIDE)
    .with_max_pixels(MAX_FRAME_SIDE as u64 * MAX_FRAME_SIDE as u64)
    .with_max_alloc(64 * 1024 * 1024)
    .with_mips(false);

/// A baseline or progressive JPEG's size from its start-of-frame header, or `None` for
/// anything that is not a well-formed JPEG up to that header. Nothing is decoded.
pub fn jpeg_size(bytes: &[u8]) -> Option<[u32; 2]> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut at = 2;
    loop {
        if *bytes.get(at)? != 0xff {
            return None;
        }
        // Markers may be padded with any number of 0xff fill bytes.
        while *bytes.get(at + 1)? == 0xff {
            at += 1;
        }
        let marker = *bytes.get(at + 1)?;
        at += 2;
        match marker {
            0x01 | 0xd0..=0xd7 => continue,
            // End of image or start of scan before a frame header: malformed.
            0xd9 | 0xda | 0x00 => return None,
            _ => {}
        }
        let len = u16::from_be_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]) as usize;
        if len < 2 {
            return None;
        }
        let sof = matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc);
        if sof {
            let header = bytes.get(at + 2..at + 7)?;
            let height = u16::from_be_bytes([header[1], header[2]]) as u32;
            let width = u16::from_be_bytes([header[3], header[4]]) as u32;
            return Some([width, height]);
        }
        at = at.checked_add(len)?;
    }
}

/// Whether a frame's header is within the bounds the peek decodes.
fn frame_fits([width, height]: [u32; 2]) -> bool {
    (1..=MAX_FRAME_SIDE).contains(&width) && (1..=MAX_FRAME_SIDE).contains(&height)
}
/// Pause before reading again after a failed read of a running browser.
const RETRY_S: f64 = 1.0;
/// Pause after an empty read of a running browser. The server holds a read until a
/// frame arrives, so this only bounds the rate if it answers at once, such as while the
/// state still says running after Chrome went away.
const EMPTY_GAP_S: f64 = 0.25;
/// Text pasted into the page at once, in UTF-16 units as the server counts.
const MAX_PASTE_UNITS: usize = 10_000;

/// The socket channels for acting in the browser (`CONTROL_CHANNELS` in `lib/browser.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Input,
    Navigate,
    SelectTab,
    HelpDone,
    HelpDecline,
}

impl Control {
    pub fn channel(self) -> &'static str {
        match self {
            Self::Input => "patterm:browser:input",
            Self::Navigate => "patterm:browser:navigate",
            Self::SelectTab => "patterm:browser:select-tab",
            Self::HelpDone => "patterm:browser:help-done",
            Self::HelpDecline => "patterm:browser:help-decline",
        }
    }
}

struct Queued {
    control: Control,
    arguments: Value,
    droppable: bool,
}

/// The peek's state. `process` names the agent it shows; every request carries
/// the epoch it was made in, and a reply from an older epoch or another
/// process is dropped.
#[derive(Default)]
pub struct BrowserPeek {
    /// The agent process whose browser the peek shows, while open.
    pub process: Option<String>,
    /// The agent process the state below belongs to, open or not, for the chip.
    pub watched: Option<String>,
    pub state: Option<BrowserState>,
    /// A page to open once the peek is showing, such as a server's preview.
    pub open_url: Option<String>,
    pub address: TextEdit,
    /// The address last copied from the active tab, so typing is not overwritten.
    synced_address: String,
    pub tabs_select: SelectState,
    pub error: Option<String>,
    pub finishing: bool,
    /// The decoded frame on screen and its page size in CSS pixels.
    pub frame: Option<Image>,
    pub frame_size: [u32; 2],
    /// A frame still decoding; it replaces `frame` once ready.
    incoming: Option<(Image, [u32; 2])>,
    pub frame_error: Option<String>,
    seq: u64,
    epoch: u64,
    state_reads: u64,
    state_in_flight: bool,
    state_dirty: bool,
    frame_in_flight: bool,
    frame_retry_at: Option<f64>,
    frame_retry_after: Option<f64>,
    queue: VecDeque<Queued>,
    pub(crate) sending: Option<u64>,
    sent: u64,
    /// Help requests that already opened the peek, as `process:requestedAt`.
    shown_help: HashSet<String>,
    /// The touch drag in progress scrolls rather than clicks.
    pub touch_scrolling: bool,
    pub last_drag: [f32; 2],
    /// The area the frame fits into, in layout points.
    pub stage: [f32; 2],
    /// A peek asked for before its agent was showing, such as a server's page opened
    /// from the phone's server card: the agent's session and the page (`queuePeek`).
    queued: Option<(String, String)>,
    /// The phone's server card for the selected server terminal.
    pub card: Option<ServerCard>,
    card_reads: u64,
    /// Every control call the client would send, for inline tests without a socket.
    #[cfg(test)]
    pub sent_log: Vec<(Control, Value)>,
}

/// A server opened on a phone (`PhoneServerCard.vue`): the agent that started it and,
/// once its preview link is read, the page that opens in that agent's browser.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerCard {
    pub pty: String,
    pub owner_session: String,
    pub owner_label: String,
    /// The server's port, which pairs it with the owner's preview link.
    pub port: Option<String>,
    /// The owner can show the page in its own browser.
    pub browser: bool,
    pub url: Option<String>,
}

/// A process's port, from its name (`site :8885`) or its command line (`processPort` in
/// `lib/servers.ts`, whose three patterns this follows in order).
pub fn process_port(name: &str, command: &str) -> Option<String> {
    let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    // `/:(\d{2,5})\s*$/` on the name.
    if let Some((_, tail)) = name.trim_end().rsplit_once(':')
        && (2..=5).contains(&tail.len())
        && digits(tail) == tail.len()
    {
        return Some(tail.to_owned());
    }
    // `/(?:--port[= ]|-p |PORT=|:)(\d{2,5})\b/`: the leftmost marker followed by two to
    // five digits that end at a word boundary.
    for at in 0..command.len() {
        let rest = &command.as_bytes()[at..];
        for marker in ["--port=", "--port ", "-p ", "PORT=", ":"] {
            let Some(after) = rest.strip_prefix(marker.as_bytes()) else {
                continue;
            };
            let run = after.iter().take_while(|b| b.is_ascii_digit()).count();
            let boundary = after
                .get(run)
                .is_none_or(|b| !(b.is_ascii_alphanumeric() || *b == b'_'));
            if (2..=5).contains(&run) && boundary {
                return std::str::from_utf8(&after[..run]).ok().map(str::to_owned);
            }
        }
    }
    // `/(?:^|\s)(\d{4,5})(?=\s|$)/`: a bare four- or five-digit word.
    command
        .split_whitespace()
        .find(|word| (4..=5).contains(&word.len()) && digits(word) == word.len())
        .map(str::to_owned)
}

/// A URL's explicit port, as `new URL(url).port` gives it (`linkPort`).
pub fn link_port(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (host, port) = authority.rsplit_once(':')?;
    (!host.is_empty()
        && !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
        && !port.contains(']'))
    .then_some(port)
}

/// Agents on a paired host keep their browsers there (`hasBrowser`).
pub fn has_browser(process_id: &str) -> bool {
    !process_id.is_empty() && !process_id.contains(':')
}

/// What the user typed, as the page to open: an address without a scheme opens over
/// https, or http for loopback (`go()` in `PeekBrowser.vue`).
pub fn normalise_address(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let scheme = value.split_once("://").is_some_and(|(scheme, _)| {
        let mut chars = scheme.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    });
    if scheme {
        return Some(value.to_owned());
    }
    let local =
        value.starts_with("localhost") || value.starts_with("127.") || value.starts_with("[::1]");
    Some(format!(
        "{}://{value}",
        if local { "http" } else { "https" }
    ))
}

/// A tab's address without its scheme or trailing slash (`shortUrl`).
pub fn short_url(url: &str) -> &str {
    let url = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    url.strip_suffix('/').unwrap_or(url)
}

/// The line shown in place of a frame (`placeholder` in `PeekBrowser.vue`).
pub fn placeholder(state: Option<&BrowserState>) -> String {
    let running = state.is_some_and(|s| s.running);
    match state.map(|s| &s.install) {
        Some(ChromeInstallState::Downloading { version, received_bytes, total_bytes }) => {
            let percent = if *total_bytes > 0 { received_bytes.saturating_mul(100) / total_bytes } else { 0 };
            format!("Downloading Chrome {version}… {percent}%")
        }
        Some(ChromeInstallState::Extracting { version }) => format!("Installing Chrome {version}…"),
        Some(ChromeInstallState::Error { error }) if !running => {
            format!("Chrome could not be installed: {error}")
        }
        _ if running => "Waiting for the page…".into(),
        _ => "This agent has no browser open. Enter an address to open one, or the agent opens it with browser_open.".into(),
    }
}

impl BrowserPeek {
    pub fn is_open(&self) -> bool {
        self.process.is_some()
    }

    pub fn active_tab(&self) -> Option<&BrowserTab> {
        let state = self.state.as_ref()?;
        let active = state.active_target_id.as_deref()?;
        state.tabs.iter().find(|tab| tab.target_id == active)
    }

    /// The active tab's address when it is a web page, for opening elsewhere.
    pub fn page_url(&self) -> Option<&str> {
        let url = self.active_tab()?.url.as_str();
        (url.starts_with("http://") || url.starts_with("https://")).then_some(url)
    }

    /// Whether a frame is on screen.
    pub fn showing(&self) -> bool {
        self.frame.is_some()
    }

    /// Drop everything tied to the current agent or epoch.
    fn reset_stream(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.queue.clear();
        self.sending = None;
        self.frame = None;
        self.incoming = None;
        self.frame_error = None;
        self.frame_size = [1, 1];
        self.seq = 0;
        self.frame_in_flight = false;
        self.frame_retry_at = None;
        self.frame_retry_after = None;
        self.finishing = false;
        self.touch_scrolling = false;
    }

    /// Copy the active tab's address into the field unless the user has typed in it.
    fn sync_address(&mut self) {
        let url = self
            .active_tab()
            .map(|tab| tab.url.clone())
            .filter(|url| url != "about:blank")
            .unwrap_or_default();
        if url == self.synced_address {
            return;
        }
        if self.address.text == self.synced_address {
            self.address = TextEdit::new(url.clone());
        }
        self.synced_address = url;
    }
}

impl AppState {
    /// The process whose browser the page can show: the selected local agent in a
    /// conversation, or the selected bot with its chat open (`BotPage.vue`).
    pub fn browser_owner(&self) -> Option<String> {
        let process = match self.tab {
            Tab::Conversation => self.active_agent_process_id(),
            // A phone shows the bot picker in place of the chat while it is open.
            Tab::Bots if !(self.bots.picker_open && self.startup.phone.get() == Some(true)) => self
                .bots
                .selected()
                .and_then(|bot| bot.process_id.as_deref()),
            _ => None,
        };
        process.filter(|id| has_browser(id)).map(str::to_owned)
    }

    /// Whether the user can open the shown agent's browser by hand, running or not: a
    /// local agent whose process is alive. Opening only reads its state and frames;
    /// Chrome starts when the user opens a page, and only as the agent's controller.
    pub fn browser_openable(&self) -> bool {
        self.browser_owner().is_some()
            && self
                .active_session()
                .is_some_and(|s| !super::conversation::session_ended(&s.status))
    }

    /// The shown agent's or bot's browser state, for its chip.
    pub fn browser_state(&self) -> Option<&BrowserState> {
        let owner = self.browser_owner()?;
        (self.browser.watched.as_deref() == Some(owner.as_str()))
            .then_some(self.browser.state.as_ref())
            .flatten()
    }

    /// Open the peek on the selected agent's browser, optionally on `url`
    /// (a server's page, from the user's own click).
    pub fn open_browser_peek(&mut self, url: Option<String>) {
        let Some(owner) = self.browser_owner() else {
            return;
        };
        if self.browser.process.as_deref() != Some(&owner) {
            self.browser.reset_stream();
            self.browser.error = None;
            self.browser.process = Some(owner);
        }
        self.browser.open_url = url;
        self.browser_watch();
        self.frames_start();
        self.flush_browser_open_url();
    }

    /// Close the peek. Input not yet sent is dropped; the stream stops.
    pub fn close_browser_peek(&mut self) {
        if self.browser.process.take().is_some() {
            self.browser.reset_stream();
            self.browser.error = None;
            self.browser.open_url = None;
        }
    }

    /// Follow the selected agent: a switch closes the peek and reads the new
    /// agent's state for its chip. Returns whether anything changed.
    pub(crate) fn browser_follow(&mut self) -> bool {
        let owner = self.browser_owner();
        let mut changed = false;
        // The peek lives beside its agent or bot; leaving them stops the stream.
        if self.browser.process.is_some() && self.browser.process != owner {
            self.close_browser_peek();
            changed = true;
        }
        if self.browser.watched != owner {
            self.browser.watched = owner.clone();
            self.browser.state = None;
            self.browser.state_dirty = false;
            self.browser.state_reads = self.browser.state_reads.wrapping_add(1);
            self.browser.state_in_flight = false;
            self.browser.address = TextEdit::new("");
            self.browser.synced_address.clear();
            self.browser_watch();
            changed = true;
        }
        // A peek queued for an agent opens when that agent's conversation shows,
        // and is forgotten if another agent shows first.
        if self.tab == Tab::Conversation
            && let Some(selected) = self.selected_session_id.clone()
            && let Some((session, url)) = self.browser.queued.take()
            && session == selected
            && owner.is_some()
        {
            self.open_browser_peek(Some(url));
            changed = true;
        }
        changed
    }

    /// The phone server card's page: open it beside the agent that started the server
    /// (`openPage` in `PhoneServerCard.vue`). Only the user's tap calls this.
    pub fn open_server_card_page(&mut self) {
        let Some(card) = self.browser.card.clone() else {
            return;
        };
        let Some(url) = card.url.filter(|_| card.browser) else {
            return;
        };
        self.browser.queued = Some((card.owner_session.clone(), url));
        self.select_session(&card.owner_session);
    }

    /// Follow the selected server terminal on a phone and read its owner's preview
    /// links once. Returns whether the card changed.
    fn browser_card_sync(&mut self) -> bool {
        let phone = self.startup.phone.get() == Some(true);
        let next = phone
            .then_some(())
            .filter(|_| self.tab == Tab::Terminal)
            .and_then(|_| self.selected_pty_id.as_deref())
            .and_then(|pty| {
                let process = self.processes.iter().find(|p| p.pty_process_id == pty)?;
                let owner = process.owner_process_id.as_deref()?;
                let session = self
                    .sessions
                    .iter()
                    .find(|s| s.process_id == owner && s.project_id == process.project_id)?;
                Some(ServerCard {
                    pty: pty.to_owned(),
                    owner_session: session.id.clone(),
                    owner_label: if session.title.is_empty() {
                        session.harness.clone()
                    } else {
                        session.title.clone()
                    },
                    port: process_port(&process.name, &process.command),
                    browser: has_browser(owner),
                    url: None,
                })
            });
        let same = match (&self.browser.card, &next) {
            (Some(a), Some(b)) => a.pty == b.pty && a.owner_session == b.owner_session,
            (None, None) => true,
            _ => false,
        };
        if same {
            return false;
        }
        self.browser.card_reads = self.browser.card_reads.wrapping_add(1);
        self.browser.card = next;
        self.read_server_card();
        true
    }

    fn read_server_card(&mut self) {
        let Some(card) = &self.browser.card else {
            return;
        };
        if self.conn != ConnState::Live || !card.browser || card.port.is_none() {
            return;
        }
        let Some(project) = self
            .sessions
            .iter()
            .find(|s| s.id == card.owner_session)
            .map(|s| s.project_id.clone())
        else {
            return;
        };
        let Some(net) = &self.net else {
            return;
        };
        net.send(NetCommand::HttpPost {
            id: format!("browser:card:{}:{}", self.browser.card_reads, card.pty),
            path: format!(
                "/api/projects/{}/context/session_context",
                url_encode_component(&project)
            ),
            body: Some(json!({ "session_id": card.owner_session, "limit": 100 })),
        });
    }

    fn browser_card_reply(&mut self, serial: u64, pty: &str, ok: bool, result: Option<Value>) {
        if serial != self.browser.card_reads {
            return;
        }
        let Some(card) = self.browser.card.as_mut().filter(|card| card.pty == pty) else {
            return;
        };
        let context = result.filter(|_| ok).and_then(|value| {
            serde_json::from_value::<patterm_protocol::context::SessionContext>(value).ok()
        });
        let Some(context) = context.filter(|c| c.session_id == card.owner_session) else {
            return;
        };
        card.url = context
            .references
            .items
            .iter()
            .filter(|link| link.resource_type == "preview")
            .find(|link| link_port(&link.url) == card.port.as_deref())
            .map(|link| link.url.clone());
    }

    /// Read the watched agent's browser state, coalescing reads already in flight.
    fn browser_watch(&mut self) {
        if self.conn != ConnState::Live {
            return;
        }
        let Some(process) = self.browser.watched.clone() else {
            return;
        };
        let Some(net) = &self.net else { return };
        if self.browser.state_in_flight {
            self.browser.state_dirty = true;
            return;
        }
        self.browser.state_reads = self.browser.state_reads.wrapping_add(1);
        self.browser.state_in_flight = true;
        self.browser.state_dirty = false;
        net.send(NetCommand::HttpGet {
            id: format!("browser:state:{}:{process}", self.browser.state_reads),
            path: format!("/api/browser/{}/state", url_encode_component(&process)),
        });
    }

    /// Ask for the next frame while the peek is open and none is outstanding.
    fn request_browser_frame(&mut self) {
        if self.conn != ConnState::Live
            || self.browser.frame_in_flight
            || self.browser.frame_retry_at.is_some()
            || self.browser.frame_retry_after.is_some()
            || self.browser.frame_error.is_some()
        {
            return;
        }
        let Some(process) = self.browser.process.clone() else {
            return;
        };
        let Some(net) = &self.net else { return };
        self.browser.frame_in_flight = true;
        net.send(NetCommand::HttpGet {
            id: format!("browser:frame:{}:{process}", self.browser.epoch),
            path: format!(
                "/api/browser/{}/frame?after={}",
                url_encode_component(&process),
                self.browser.seq
            ),
        });
    }

    /// Open the page the peek was asked to show, once.
    fn flush_browser_open_url(&mut self) {
        if self.conn != ConnState::Live {
            return;
        }
        if let Some(url) = self.browser.open_url.take() {
            self.browser_send(Control::Navigate, json!({ "url": url }), false);
        }
    }

    /// `data-changed` with the `browser` topic reads the state again.
    pub(crate) fn browser_on_data_changed(&mut self, payload: &Value) {
        let browser = payload
            .get("topics")
            .and_then(Value::as_array)
            .is_some_and(|topics| topics.iter().any(|t| t == "browser"));
        if browser {
            self.browser_watch();
        }
    }

    /// The socket closed: every request in flight is gone and nothing queued is sent.
    pub(crate) fn browser_on_disconnect(&mut self) {
        let open = self.browser.process.clone();
        self.browser.reset_stream();
        self.browser.state_in_flight = false;
        self.browser.state_dirty = false;
        self.browser.process = open;
    }

    /// The socket is back: read the state and resume the stream.
    pub(crate) fn browser_on_connected(&mut self) {
        self.browser_watch();
        self.frames_start();
    }

    /// Timers and decoded frames. Returns whether the view needs a new frame.
    pub(crate) fn browser_poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let mut changed = self.browser_follow();
        changed |= self.browser_card_sync();
        if let Some(delay) = self.browser.frame_retry_after.take() {
            self.browser.frame_retry_at = Some(now + delay);
        }
        if let Some(at) = self.browser.frame_retry_at {
            if now >= at {
                self.browser.frame_retry_at = None;
                self.request_browser_frame();
            } else {
                tx.wake_after(std::time::Duration::from_secs_f64((at - now).max(0.05)));
            }
        }
        if let Some((image, _)) = &self.browser.incoming {
            if let Some(error) = image.error() {
                // A frame the decoder refused: stop streaming rather than retry it.
                self.browser.frame_error = Some(format!(
                    "Patterm cannot show this browser's frames ({error})."
                ));
                self.browser.incoming = None;
                changed = true;
            } else if image.is_ready() {
                let (image, size) = self.browser.incoming.take().expect("checked above");
                self.browser.frame = Some(image);
                self.browser.frame_size = size;
                self.request_browser_frame();
                changed = true;
            }
        }
        changed
    }

    /// Route a reply whose id starts with `browser:`.
    pub(crate) fn browser_on_net_reply(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<String>,
    ) {
        let Some(rest) = id.strip_prefix("browser:") else {
            return;
        };
        let Some((kind, rest)) = rest.split_once(':') else {
            return;
        };
        let Some((serial, process)) = rest.split_once(':') else {
            return;
        };
        let Ok(serial) = serial.parse::<u64>() else {
            return;
        };
        match kind {
            "state" => self.browser_state_reply(serial, process, ok, result),
            "frame" => self.browser_frame_reply(serial, process, ok, result),
            "control" => self.browser_control_reply(serial, process, ok, error),
            "card" => self.browser_card_reply(serial, process, ok, result),
            _ => {}
        }
    }

    fn browser_state_reply(&mut self, serial: u64, process: &str, ok: bool, result: Option<Value>) {
        if serial != self.browser.state_reads || self.browser.watched.as_deref() != Some(process) {
            return;
        }
        self.browser.state_in_flight = false;
        let state = result
            .filter(|_| ok)
            .and_then(|value| serde_json::from_value::<BrowserState>(value).ok());
        self.browser.state = state;
        self.browser.sync_address();
        // An agent asking for the user opens its browser once per request, so
        // closing it sticks (`TerminalPage.vue`). Opening only shows it.
        if let Some(help) = self.browser.state.as_ref().and_then(|s| s.help.as_ref()) {
            let key = format!("{process}:{}", help.requested_at);
            if self.browser.shown_help.insert(key) && self.browser.process.is_none() {
                self.open_browser_peek(None);
            }
        }
        self.frames_resume();
        if self.browser.state_dirty {
            self.browser_watch();
        }
    }

    /// Whether the open peek's browser runs, by its last state.
    fn browser_running(&self) -> bool {
        self.browser.process.is_some()
            && self.browser.watched == self.browser.process
            && self.browser.state.as_ref().is_some_and(|s| s.running)
    }

    /// Read a first frame unless the last state says the browser is stopped; its next
    /// state resumes the stream if it runs.
    fn frames_start(&mut self) {
        let stopped = self.browser.watched == self.browser.process
            && self.browser.state.as_ref().is_some_and(|s| !s.running);
        if !stopped {
            self.request_browser_frame();
        }
    }

    /// Start reading frames again once the open peek's browser runs, unless a read or
    /// its pause is already pending.
    fn frames_resume(&mut self) {
        if self.browser_running() {
            self.request_browser_frame();
        }
    }

    fn browser_frame_reply(&mut self, epoch: u64, process: &str, ok: bool, result: Option<Value>) {
        if epoch != self.browser.epoch || self.browser.process.as_deref() != Some(process) {
            return;
        }
        self.browser.frame_in_flight = false;
        let frame = result
            .filter(|_| ok)
            .and_then(|value| serde_json::from_value::<BrowserFrame>(value).ok());
        let Some(frame) = frame else {
            // A stopped browser waits for its state to say it runs (`frames_resume`).
            if self.browser_running() {
                self.browser.frame_retry_after = Some(RETRY_S);
            }
            return;
        };
        if frame
            .data
            .as_ref()
            .is_some_and(|data| data.len() > MAX_FRAME_BASE64)
        {
            self.browser_frame_refused("too large");
            return;
        }
        let Some(data) = frame.data else {
            // Without Chrome the server answers at once: read nothing more until the
            // state says it runs, after the user opens a page or the agent starts it.
            if self.browser_running() {
                self.browser.frame_retry_after = Some(EMPTY_GAP_S);
            } else {
                self.browser.frame = None;
            }
            return;
        };
        // A frame no newer than the one shown is a stale or repeated reply.
        if frame.seq <= self.browser.seq {
            self.request_browser_frame();
            return;
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.as_bytes()) else {
            self.browser_frame_refused("not base64");
            return;
        };
        // Only a JPEG whose header is in bounds reaches the decoder, which checks again.
        let Some(pixels) = jpeg_size(&bytes) else {
            self.browser_frame_refused("not a JPEG");
            return;
        };
        if !frame_fits(pixels) {
            self.browser_frame_refused("too large");
            return;
        }
        self.browser.seq = frame.seq;
        let size = [
            frame.width.unwrap_or(pixels[0]).clamp(1, MAX_PAGE_SIDE),
            frame.height.unwrap_or(pixels[1]).clamp(1, MAX_PAGE_SIDE),
        ];
        let image = self.images.load_with_limits(bytes, FRAME_LIMITS);
        // The next read waits until this frame decodes (`browser_poll`).
        self.browser.incoming = Some((image, size));
    }

    /// A frame the peek will not decode stops the stream until the peek opens again.
    fn browser_frame_refused(&mut self, why: &str) {
        self.browser.incoming = None;
        self.browser.frame_error = Some(format!(
            "Patterm cannot show this browser's frames ({why})."
        ));
    }

    fn browser_control_reply(
        &mut self,
        serial: u64,
        process: &str,
        ok: bool,
        error: Option<String>,
    ) {
        if self.browser.sending != Some(serial) || self.browser.process.as_deref() != Some(process)
        {
            return;
        }
        self.browser.sending = None;
        self.browser.finishing = false;
        if ok {
            self.browser.error = None;
            // A page opened in a running browser shows without waiting for the state.
            self.frames_resume();
            self.browser_send_next();
            return;
        }
        // A failed call drops everything queued behind it.
        self.browser.queue.clear();
        let message = error.unwrap_or_else(|| "The browser did not respond".into());
        self.browser.error = Some(if message.contains("Take control") {
            "Take control of this agent to use its browser.".into()
        } else {
            message
        });
    }

    /// Queue one control call for the open peek's agent. Returns whether it was queued.
    pub fn browser_send(&mut self, control: Control, arguments: Value, droppable: bool) -> bool {
        if self.conn != ConnState::Live || self.browser.process.is_none() {
            return false;
        }
        let pending = self.browser.queue.len() + usize::from(self.browser.sending.is_some());
        if pending
            >= if droppable {
                MAX_DROPPABLE
            } else {
                MAX_PENDING
            }
        {
            if !droppable {
                self.browser.error =
                    Some("The browser is slow to respond; that input was not sent.".into());
            }
            return false;
        }
        // A newer pointer move replaces one still waiting.
        if droppable
            && let Some(last) = self.browser.queue.back_mut()
            && last.droppable
            && is_move(&last.arguments)
            && is_move(&arguments)
        {
            last.arguments = arguments;
            return true;
        }
        self.browser.queue.push_back(Queued {
            control,
            arguments,
            droppable,
        });
        if self.browser.sending.is_none() {
            self.browser_send_next();
        }
        true
    }

    fn browser_send_next(&mut self) {
        let Some(process) = self.browser.process.clone() else {
            return;
        };
        let Some(next) = self.browser.queue.pop_front() else {
            return;
        };
        let mut arguments = next.arguments;
        if let Some(object) = arguments.as_object_mut() {
            object.insert("process_id".into(), Value::String(process.clone()));
        }
        #[cfg(test)]
        self.browser
            .sent_log
            .push((next.control, arguments.clone()));
        let Some(net) = &self.net else {
            self.browser.queue.clear();
            return;
        };
        // Each call has its own serial, never reused, so a late reply cannot settle a newer one.
        self.browser.sent = self.browser.sent.wrapping_add(1);
        let serial = self.browser.sent;
        self.browser.sending = Some(serial);
        net.send(NetCommand::Rpc {
            id: format!("browser:control:{serial}:{process}"),
            tool: next.control.channel().into(),
            arguments,
        });
    }

    /// Submit the address field (`go()`).
    pub fn browser_go(&mut self) {
        let Some(url) = normalise_address(&self.browser.address.text) else {
            return;
        };
        self.browser_send(Control::Navigate, json!({ "url": url }), false);
    }

    pub fn browser_select_tab(&mut self, target_id: &str) {
        self.browser_send(Control::SelectTab, json!({ "target_id": target_id }), false);
    }

    /// Done or Decline on the agent's request for help.
    pub fn browser_finish_help(&mut self, done: bool) {
        let control = if done {
            Control::HelpDone
        } else {
            Control::HelpDecline
        };
        if self.browser_send(control, json!({}), false) {
            self.browser.finishing = true;
        }
    }

    /// One input event for the watched tab.
    /// Input goes only to a page the user can see: never before a frame is on screen.
    pub fn browser_input(&mut self, input: BrowserInput, droppable: bool) -> bool {
        if self.browser.frame.is_none() {
            return false;
        }
        let Ok(input) = serde_json::to_value(input) else {
            return false;
        };
        self.browser_send(Control::Input, json!({ "input": input }), droppable)
    }

    /// Pasted text, bounded as the server bounds it.
    pub fn browser_paste(&mut self, text: &str) {
        let mut units = 0;
        let cut: String = text
            .chars()
            .take_while(|c| {
                units += c.len_utf16();
                units <= MAX_PASTE_UNITS
            })
            .collect();
        if !cut.is_empty() {
            self.browser_input(BrowserInput::Text { text: cut }, false);
        }
    }

    /// A point on the shown frame, from layout points in a `w`×`h` box, in page CSS pixels.
    pub fn browser_point(&self, x: f32, y: f32, w: f32, h: f32) -> (f64, f64) {
        let [fw, fh] = self.browser.frame_size;
        let px = (x / w.max(1.0) * fw as f32).round().clamp(0.0, fw as f32);
        let py = (y / h.max(1.0) * fh as f32).round().clamp(0.0, fh as f32);
        (px as f64, py as f64)
    }
}

fn is_move(arguments: &Value) -> bool {
    arguments.pointer("/input/type").and_then(Value::as_str) == Some("mouseMoved")
}

#[cfg(test)]
mod tests {
    use super::*;
    use patterm_protocol::browser::BrowserHelpRequest;

    #[test]
    fn addresses_open_like_the_vue_peek() {
        assert_eq!(
            normalise_address("  example.com "),
            Some("https://example.com".into())
        );
        assert_eq!(
            normalise_address("localhost:5173"),
            Some("http://localhost:5173".into())
        );
        assert_eq!(
            normalise_address("127.0.0.1:8080/x"),
            Some("http://127.0.0.1:8080/x".into())
        );
        assert_eq!(
            normalise_address("http://a.test"),
            Some("http://a.test".into())
        );
        assert_eq!(normalise_address("   "), None);
        assert_eq!(short_url("https://a.test/"), "a.test");
        assert!(has_browser("proc_1"));
        assert!(!has_browser("workstation:proc_1"));
    }

    #[test]
    fn placeholder_reports_install_progress_then_the_page() {
        let mut state = BrowserState {
            running: false,
            headed: false,
            version: None,
            install: ChromeInstallState::Downloading {
                version: "140".into(),
                received_bytes: 50,
                total_bytes: 200,
            },
            tabs: vec![],
            active_target_id: None,
            help: None,
        };
        assert_eq!(placeholder(Some(&state)), "Downloading Chrome 140… 25%");
        state.install = ChromeInstallState::Installed {
            version: "140".into(),
        };
        assert!(placeholder(Some(&state)).starts_with("This agent has no browser open"));
        state.running = true;
        assert_eq!(placeholder(Some(&state)), "Waiting for the page…");
        state.help = Some(BrowserHelpRequest {
            reason: "Sign in".into(),
            requested_at: "t".into(),
        });
        assert_eq!(placeholder(Some(&state)), "Waiting for the page…");
    }

    /// The parity fixture's synthetic 16 × 12 JPEG.
    const FIXTURE_JPEG: &str = "/9j/4AAQSkZJRgABAgAAAQABAAD//gAPTGF2YzYzLjEuMTAyAP/bAEMACBQUFxQXGxsbGxsbIB4gISEhICAgICEhISQkJCoqKiQkJCEhJCQoKCoqLi8uKysqKy8vMjIyPDw5OUZGSFZWZ//EAEwAAQEAAAAAAAAAAAAAAAAAAAAGAQEBAAAAAAAAAAAAAAAAAAAFBhABAAAAAAAAAAAAAAAAAAAAABEBAAAAAAAAAAAAAAAAAAAAAP/AABEIAAwAEAMBIgACEQADEQD/2gAMAwEAAhEDEQA/AJsBRAX/2Q==";

    fn fixture_bytes() -> Vec<u8> {
        base64::engine::general_purpose::STANDARD
            .decode(FIXTURE_JPEG)
            .unwrap()
    }

    /// The fixture with its start-of-frame header claiming `width` × `height`.
    fn resized(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = fixture_bytes();
        let sof = bytes
            .windows(2)
            .position(|w| w == [0xff, 0xc0])
            .expect("SOF0");
        bytes[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
        bytes[sof + 7..sof + 9].copy_from_slice(&width.to_be_bytes());
        bytes
    }

    #[test]
    fn frame_headers_are_read_and_bounded_before_decoding() {
        assert_eq!(jpeg_size(&fixture_bytes()), Some([16, 12]));
        assert!(frame_fits([16, 12]));
        assert_eq!(jpeg_size(&resized(5000, 10)), Some([5000, 10]));
        assert!(!frame_fits([5000, 10]));
        assert!(!frame_fits([0, 10]));
        // Not a JPEG, truncated, or a scan before any frame header.
        assert_eq!(jpeg_size(b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(jpeg_size(&fixture_bytes()[..40]), None);
        assert_eq!(jpeg_size(&[0xff, 0xd8, 0xff, 0xda, 0x00, 0x02]), None);
        assert_eq!(jpeg_size(&[0xff, 0xd8, 0xff, 0xe0, 0x00, 0x00]), None);
        assert_eq!(jpeg_size(&[]), None);
    }

    /// Native builds decode the screencast's JPEGs within the frame limits; the decoder
    /// refuses a header past them even if one got through.
    #[test]
    fn native_frames_decode_within_limits() {
        let app = AppState::demo();
        let image = app.images.load_with_limits(fixture_bytes(), FRAME_LIMITS);
        assert_eq!(image.wait().ok(), Some([16, 12]));
        let oversized = app.images.load_with_limits(resized(5000, 10), FRAME_LIMITS);
        assert!(oversized.wait().is_err(), "the decoder bounds the side too");
    }

    /// Malformed, oversized and non-JPEG frames stop the stream with a message
    /// instead of reaching the decoder or retrying in a loop.
    #[test]
    fn refused_frames_stop_the_stream() {
        let engine = base64::engine::general_purpose::STANDARD;
        let cases = [
            ("not base64", json!("%%%")),
            (
                "not a JPEG",
                json!(engine.encode(b"<svg xmlns='http://www.w3.org/2000/svg'/>")),
            ),
            ("too large", json!(engine.encode(resized(4097, 12)))),
            ("too large", json!("A".repeat(MAX_FRAME_BASE64 + 4))),
        ];
        for (why, data) in cases {
            let mut app = AppState::demo();
            app.tab = Tab::Conversation;
            let process = app
                .active_agent_process_id()
                .expect("demo agent")
                .to_owned();
            app.open_browser_peek(None);
            let epoch = app.browser.epoch;
            app.browser_on_net_reply(
                &format!("browser:frame:{epoch}:{process}"),
                true,
                Some(json!({ "seq": 1, "data": data })),
                None,
            );
            assert!(app.browser.incoming.is_none(), "{why}");
            assert_eq!(app.browser.seq, 0, "{why}");
            assert!(
                app.browser
                    .frame_error
                    .as_deref()
                    .is_some_and(|e| e.contains(why)),
                "{why}"
            );
            assert!(
                app.browser.frame_retry_after.is_none(),
                "{why}: no retry loop"
            );
        }
    }

    fn state_json(help_at: Option<&str>) -> Value {
        json!({
            "running": true, "headed": false, "version": "140",
            "install": { "status": "installed", "version": "140" },
            "tabs": [{ "targetId": "t1", "url": "https://example.test/", "title": "Example" }],
            "activeTargetId": "t1",
            "help": help_at.map(|at| json!({ "reason": "Sign in", "requestedAt": at })),
        })
    }

    /// Replies for another agent, an older read or an older stream are dropped; an
    /// agent's request for help opens the peek once, and closing it sticks.
    #[test]
    fn stale_browser_replies_are_dropped_and_help_opens_once() {
        let mut app = AppState::demo();
        app.tab = Tab::Conversation;
        let process = app
            .active_agent_process_id()
            .expect("demo agent")
            .to_owned();
        app.browser.watched = Some(process.clone());
        app.browser.state_reads = 5;
        app.browser.state_in_flight = true;

        app.browser_on_net_reply(
            &format!("browser:state:4:{process}"),
            true,
            Some(state_json(None)),
            None,
        );
        assert!(app.browser.state.is_none(), "older read");
        app.browser_on_net_reply(
            "browser:state:5:agent_other",
            true,
            Some(state_json(None)),
            None,
        );
        assert!(app.browser.state.is_none(), "another agent");
        app.browser_on_net_reply(
            &format!("browser:state:5:{process}"),
            true,
            Some(state_json(Some("a"))),
            None,
        );
        assert!(app.browser.state.is_some());
        assert_eq!(
            app.browser.address.text, "https://example.test/",
            "address follows the tab"
        );
        assert_eq!(
            app.browser.process.as_deref(),
            Some(process.as_str()),
            "help opens the peek"
        );

        app.close_browser_peek();
        app.browser.state_reads = 6;
        app.browser_on_net_reply(
            &format!("browser:state:6:{process}"),
            true,
            Some(state_json(Some("a"))),
            None,
        );
        assert!(
            app.browser.process.is_none(),
            "the same request does not reopen it"
        );
        app.browser.state_reads = 7;
        app.browser_on_net_reply(
            &format!("browser:state:7:{process}"),
            true,
            Some(state_json(Some("b"))),
            None,
        );
        assert!(app.browser.process.is_some(), "a new request does");

        // Frames from an older stream epoch, or no newer than the one shown, are dropped.
        let epoch = app.browser.epoch;
        app.browser.seq = 9;
        let frame =
            |seq: u64| json!({ "seq": seq, "data": FIXTURE_JPEG, "width": 800, "height": 600 });
        app.browser_on_net_reply(
            &format!("browser:frame:{}:{process}", epoch.wrapping_sub(1)),
            true,
            Some(frame(10)),
            None,
        );
        assert_eq!(app.browser.seq, 9);
        app.browser_on_net_reply(
            &format!("browser:frame:{epoch}:{process}"),
            true,
            Some(frame(8)),
            None,
        );
        assert_eq!(app.browser.seq, 9);
        assert!(app.browser.incoming.is_none());
        app.browser_on_net_reply(
            &format!("browser:frame:{epoch}:{process}"),
            true,
            Some(frame(10)),
            None,
        );
        assert_eq!(app.browser.seq, 10);
        assert_eq!(
            app.browser.incoming.as_ref().map(|(_, size)| *size),
            Some([800, 600])
        );

        // Closing drops the stream; a late frame for it changes nothing.
        app.close_browser_peek();
        app.browser_on_net_reply(
            &format!("browser:frame:{epoch}:{process}"),
            true,
            Some(frame(11)),
            None,
        );
        assert!(app.browser.incoming.is_none() && app.browser.seq == 0);

        // Without a live socket nothing is queued or sent.
        app.open_browser_peek(None);
        assert!(!app.browser_send(Control::Navigate, json!({ "url": "https://a.test" }), false));
        assert!(app.browser.queue.is_empty());
    }

    /// A stopped browser answers frame reads at once with nothing: the peek stops
    /// reading rather than polling, and a running one pauses briefly between empty
    /// reads so a stale running state cannot spin. Failed reads of a stopped browser
    /// wait for its state too.
    #[test]
    fn stopped_browsers_are_not_polled_for_frames() {
        let mut app = AppState::demo();
        app.tab = Tab::Conversation;
        let process = app.active_agent_process_id().expect("demo agent").to_owned();
        app.browser.watched = Some(process.clone());
        let mut stopped = state_json(None);
        stopped["running"] = json!(false);
        app.browser.state = serde_json::from_value(stopped).ok();
        app.open_browser_peek(None);
        let epoch = app.browser.epoch;
        let empty = |app: &mut AppState, ok: bool| {
            app.browser.frame_in_flight = true;
            app.browser_on_net_reply(
                &format!("browser:frame:{epoch}:{process}"),
                ok,
                ok.then(|| json!({ "seq": 0, "data": null })),
                None,
            );
        };
        for ok in [true, false] {
            empty(&mut app, ok);
            assert!(!app.browser.frame_in_flight);
            assert_eq!(app.browser.frame_retry_after, None, "stopped, ok={ok}: no poll");
            assert_eq!(app.browser.frame_retry_at, None);
        }

        app.browser.state = serde_json::from_value(state_json(None)).ok();
        empty(&mut app, true);
        assert_eq!(app.browser.frame_retry_after, Some(EMPTY_GAP_S), "running: a short pause");
        app.browser.frame_retry_after = None;
        empty(&mut app, false);
        assert_eq!(app.browser.frame_retry_after, Some(RETRY_S), "running, failed: back off");
    }

    #[test]
    fn link_ports_match_url_port() {
        assert_eq!(link_port("http://localhost:5173/app"), Some("5173"));
        assert_eq!(link_port("http://[::1]:8080"), Some("8080"));
        assert_eq!(link_port("https://example.test/"), None);
        assert_eq!(link_port("http://[::1]"), None);
        assert_eq!(link_port("not a url"), None);
        // `processPort`: the name's `:port`, then the command's markers, then a bare port.
        assert_eq!(
            process_port("Vite :5173", "pnpm dev").as_deref(),
            Some("5173")
        );
        assert_eq!(
            process_port("Vite :5173  ", "x --port 9000").as_deref(),
            Some("5173")
        );
        assert_eq!(
            process_port("web", "pnpm dev --port=4000").as_deref(),
            Some("4000")
        );
        assert_eq!(
            process_port("web", "PORT=3000 node server.js").as_deref(),
            Some("3000")
        );
        assert_eq!(
            process_port("web", "serve -p 8080").as_deref(),
            Some("8080")
        );
        assert_eq!(
            process_port("web", "python -m http.server 8000").as_deref(),
            Some("8000")
        );
        assert_eq!(process_port("web", "serve :123456"), None);
        assert_eq!(process_port("db", "pnpm dev"), None);
    }

    /// The selected bot's chat owns its browser; other pages own none, which closes the peek.
    #[test]
    fn bots_own_their_browser_and_other_pages_close_it() {
        let mut app = AppState::demo();
        app.tab = Tab::Bots;
        let bot = app
            .bots
            .selected()
            .and_then(|bot| bot.process_id.clone())
            .filter(|id| has_browser(id));
        assert_eq!(app.browser_owner(), bot);
        app.tab = Tab::Conversation;
        let agent = app.browser_owner().expect("demo agent");
        app.open_browser_peek(None);
        assert_eq!(app.browser.process.as_deref(), Some(agent.as_str()));
        app.tab = Tab::Terminal;
        assert!(app.browser_owner().is_none());
        app.browser_follow();
        assert!(
            app.browser.process.is_none(),
            "leaving the agent closes the peek"
        );
    }

    /// A phone's server card pairs the server with its owner's preview link by port, and
    /// its tap opens that page beside the owner, once that agent shows.
    #[test]
    fn phone_server_card_opens_the_page_beside_its_agent() {
        let mut app = AppState::demo();
        app.startup.phone.set(Some(true));
        let owner = app
            .processes
            .iter()
            .find(|p| p.pty_process_id == "pty_1")
            .and_then(|p| p.owner_process_id.clone())
            .expect("demo server owner");
        let session = app
            .sessions
            .iter()
            .find(|s| s.process_id == owner)
            .map(|s| s.id.clone())
            .expect("owner session");
        for process in &mut app.processes {
            if process.pty_process_id == "pty_1" {
                // The port is only in the name (`processPort`), as Vite servers are often named.
                process.name = "Vite :5173".into();
                process.command = "pnpm dev".into();
            }
        }
        app.tab = Tab::Terminal;
        app.selected_pty_id = Some("pty_1".into());
        assert!(app.browser_card_sync());
        let card = app.browser.card.clone().expect("card");
        assert_eq!(card.owner_session, session);
        assert_eq!(card.port.as_deref(), Some("5173"));
        assert!(card.browser && card.url.is_none());
        let link = |url: &str, kind: &str| {
            json!({ "id": url, "project_id": "p", "url": url, "provider": "generic", "resource_type": kind,
                "external_id": null, "identifier": null, "title": null, "revision": 1,
                "created_at": "t", "updated_at": "t" })
        };
        let empty = json!({ "items": [], "total": 0 });
        let context = json!({
            "session_id": session, "todos": empty, "scratchpads": empty, "worktrees": empty,
            "references": { "items": [link("https://docs.test/", "generic"), link("http://localhost:9999/", "preview"),
                link("http://localhost:5173/", "preview")], "total": 3 },
        });
        let reads = app.browser.card_reads;
        app.browser_on_net_reply(
            &format!("browser:card:{}:pty_1", reads.wrapping_sub(1)),
            true,
            Some(context.clone()),
            None,
        );
        assert!(
            app.browser.card.as_ref().unwrap().url.is_none(),
            "an older read is dropped"
        );
        app.browser_on_net_reply(
            &format!("browser:card:{reads}:pty_1"),
            true,
            Some(context),
            None,
        );
        assert_eq!(
            app.browser.card.as_ref().unwrap().url.as_deref(),
            Some("http://localhost:5173/")
        );

        app.open_server_card_page();
        assert_eq!(app.tab, Tab::Conversation);
        assert_eq!(app.selected_session_id.as_deref(), Some(session.as_str()));
        app.browser_follow();
        assert_eq!(app.browser.process.as_deref(), Some(owner.as_str()));
        assert_eq!(
            app.browser.open_url.as_deref(),
            Some("http://localhost:5173/"),
            "opens once live"
        );
        assert!(app.browser.queued.is_none());
    }
}
