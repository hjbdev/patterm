//! PTY subscription, resize sequencing, control ownership, and input forwarding.

use std::collections::VecDeque;

use patterm_protocol::socket::MouseReporting;
use rune::{Mods, PointerButton};

use super::AppState;
use super::browser::BROWSER_FRAME;
use super::conversation::{ATTACHMENT_TOO_LARGE, attachment_too_large, upload_path};
use super::shortcuts::{DRAWER_CANVAS, PAGE_CANVAS};
use super::tiling::PINNED_TERMINAL;
use super::types::{ConnState, Tab};
use crate::net::{NetCommand, UploadFile};
use crate::terminal::{CellPoint, PAD_X, PAD_Y, Terminal, TerminalProvider};

/// The open terminal's program and the mouse: what it asked to hear, and what it has heard.
#[derive(Default)]
pub struct TerminalMouse {
    /// What the program asked for.
    reporting: MouseReporting,
    /// The host is being asked what that is. A change it pushes meanwhile is newer.
    asking: bool,
    /// The button the program heard go down and hasn't heard come up.
    held: Option<PointerButton>,
    /// The cell in the last event sent. A move within it says nothing new.
    at: Option<CellPoint>,
    /// A move is waiting for the host's reply. The newest one after it waits here, so a slow
    /// link gets where the pointer is rather than everywhere it has been.
    moving: bool,
    next_move: Option<serde_json::Value>,
    /// The link a click would open where the pointer is, and the one the press under way
    /// started on.
    hovered_link: Option<String>,
    pressed_link: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MousePhase {
    Down,
    Move,
    Up,
}

impl TerminalMouse {
    fn wanted(&self) -> bool {
        self.reporting.click || self.reporting.drag || self.reporting.motion
    }

    pub(super) fn changed(&mut self, reporting: MouseReporting) {
        self.reporting = reporting;
        self.asking = false;
    }

    pub(super) fn answered(&mut self, reporting: Option<MouseReporting>) {
        if self.asking
            && let Some(reporting) = reporting
        {
            self.changed(reporting);
        }
    }

    /// The host's `mouse` arguments for an event, or `None` when it says nothing new. Buttons
    /// are numbered as a browser's `MouseEvent` numbers them.
    fn event(
        &mut self,
        phase: MousePhase,
        button: PointerButton,
        at: CellPoint,
        mods: Mods,
    ) -> Option<serde_json::Value> {
        if phase == MousePhase::Move && self.at == Some(at) {
            return None;
        }
        self.at = Some(at);
        self.held = match phase {
            MousePhase::Down => Some(button),
            MousePhase::Move => self.held,
            MousePhase::Up => None,
        };
        let (number, _) = button_codes(button);
        Some(serde_json::json!({
            "event": match phase {
                MousePhase::Down => "down",
                MousePhase::Move => "move",
                MousePhase::Up => "up",
            },
            "button": number,
            "buttons": self.held.map_or(0, |held| button_codes(held).1),
            "col": at.col,
            "row": at.row,
            "alt": mods.alt,
            "ctrl": mods.ctrl,
            "meta": mods.logo,
        }))
    }
}

/// Files on their way to a terminal's host, one at a time so their paths paste in order.
#[derive(Default)]
pub struct TerminalUploads {
    seq: u64,
    sending: Option<(u64, String)>,
    waiting: VecDeque<(String, UploadFile)>,
}

/// A button's `MouseEvent.button` number and its bit in `buttons`.
fn button_codes(button: PointerButton) -> (u8, u8) {
    match button {
        PointerButton::Middle => (1, 4),
        PointerButton::Secondary => (2, 2),
        _ => (0, 1),
    }
}

/// A terminal pinned beside the conversation. The rest of this file works on the selected
/// terminal, whose state is in `AppState`; [`AppState::on_terminal`] swaps a pinned one in.
pub struct TerminalPane {
    terminal: Terminal,
    controlling: bool,
    shared: bool,
    control_seen: bool,
    mouse: TerminalMouse,
    subscribe_seq: u32,
    cols_rows: (u16, u16),
    size: Option<(f32, f32, bool)>,
    subscribed: Option<String>,
}

impl TerminalPane {
    fn new(pty: &str, size: (u16, u16)) -> Self {
        Self {
            cols_rows: size,
            terminal: Terminal::new(pty, size),
            controlling: false,
            shared: false,
            control_seen: false,
            mouse: TerminalMouse::default(),
            subscribe_seq: 0,
            size: None,
            subscribed: None,
        }
    }

    fn disconnected(&mut self) {
        self.controlling = false;
        self.shared = false;
        self.subscribed = None;
    }
}

/// What a view shows of one terminal.
#[derive(Clone, Copy)]
pub struct TerminalLook<'a> {
    pub terminal: &'a Terminal,
    pub controlling: bool,
    pub shared: bool,
    /// The program hears the middle and secondary buttons.
    pub takes_mouse: bool,
    pub hovered_link: Option<&'a str>,
}

impl<'a> TerminalLook<'a> {
    fn new(
        terminal: &'a Terminal,
        controlling: bool,
        shared: bool,
        mouse: &'a TerminalMouse,
    ) -> Self {
        Self {
            terminal,
            controlling,
            shared,
            takes_mouse: controlling && mouse.wanted(),
            hovered_link: mouse.hovered_link.as_deref(),
        }
    }
}

/// Which terminal an element's compositor slot shows, as a number that survives the trip
/// through [`rune::El::effect_data`]. The selected one is 0.
pub fn terminal_tag(pty: Option<&str>) -> f32 {
    // FNV-1a. An f32 holds every integer up to 2^24.
    let hash = |pty: &str| {
        pty.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        })
    };
    pty.map_or(0.0, |pty| (hash(pty) % 0x00ff_ffff + 1) as f32)
}

impl TerminalProvider for AppState {
    fn terminal_font_pt(&self, mobile: bool) -> f32 {
        self.terminal_size(mobile)
    }

    fn terminal_tagged(&self, tag: f32) -> Option<&Terminal> {
        if tag == 0.0 {
            return self.shown_selected_terminal();
        }
        let pty = self.shown_terminal_pins().find(|pty| terminal_tag(Some(pty)) == tag)?;
        Some(self.terminal_look(Some(pty))?.terminal)
    }
}

impl AppState {
    /// The selected terminal, while the Terminal page or the drawer shows it.
    pub(super) fn shown_selected_terminal(&self) -> Option<&Terminal> {
        let drawer = self.shell.terminal_drawer_open && !self.tab.is_standalone();
        if (self.tab == Tab::Terminal || drawer) && !self.show_sign_in() {
            Some(&self.terminal)
        } else {
            None
        }
    }

    fn swap_terminal(&mut self, pane: &mut TerminalPane) {
        use std::mem::swap;
        swap(&mut self.terminal, &mut pane.terminal);
        swap(&mut self.terminal_controlling, &mut pane.controlling);
        swap(&mut self.terminal_shared, &mut pane.shared);
        swap(&mut self.terminal_control_seen, &mut pane.control_seen);
        swap(&mut self.terminal_mouse, &mut pane.mouse);
        swap(&mut self.terminal_subscribe_seq, &mut pane.subscribe_seq);
        swap(&mut self.terminal_cols_rows, &mut pane.cols_rows);
        swap(&mut self.terminal_pane, &mut pane.size);
        swap(&mut self.subscribed_pty_process, &mut pane.subscribed);
    }

    /// Runs `f` with a pinned terminal in place of the selected one, or as things are for the
    /// selected terminal itself (`None`, or its own PTY).
    pub fn on_terminal<R>(&mut self, pty: Option<&str>, f: impl FnOnce(&mut Self) -> R) -> R {
        let Some(pty) = pty.filter(|pty| self.selected_pty_id.as_deref() != Some(*pty)) else {
            return f(self);
        };
        let size = self.terminal_cols_rows;
        let mut pane = self
            .pinned_terminals
            .remove(pty)
            .unwrap_or_else(|| TerminalPane::new(pty, size));
        let selected = self.selected_pty_id.replace(pty.to_owned());
        self.swap_terminal(&mut pane);
        let result = f(self);
        self.swap_terminal(&mut pane);
        self.selected_pty_id = selected;
        self.pinned_terminals.insert(pty.to_owned(), pane);
        result
    }

    /// What the element with this key types into: a terminal's PTY, or the agent's browser.
    pub(crate) fn typing_target(&self, key: &str) -> Option<String> {
        match key {
            DRAWER_CANVAS | PAGE_CANVAS => self.selected_pty_id.clone(),
            BROWSER_FRAME => Some(key.to_owned()),
            _ => key.strip_prefix(PINNED_TERMINAL).map(str::to_owned),
        }
    }

    /// A browser's paste event that holds files has fired.
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn paste_begins(&mut self) {
        let target = self.typing_into.as_deref().and_then(|key| self.typing_target(key));
        self.paste_began = Some(target);
    }

    /// Selects a terminal, taking its state from its tile if it has one. The one selected
    /// before keeps its subscription only while a tile shows it. The drawer and the Terminal
    /// page keep their size between terminals, so the new one takes it unless a tile shows it.
    pub(super) fn swap_selected_terminal(&mut self, pty: &str) {
        let (pane_size, size) = (self.terminal_pane, self.terminal_cols_rows);
        let next = self.pinned_terminals.remove(pty);
        let mut pane = next.unwrap_or_else(|| TerminalPane::new(pty, size));
        let previous = self.selected_pty_id.take();
        let tiled = previous
            .as_deref()
            .is_some_and(|previous| self.shown_terminal_pins().any(|pin| pin == previous));
        if !tiled {
            self.release_terminal();
        }
        self.swap_terminal(&mut pane);
        if let Some(previous) = previous.filter(|_| tiled) {
            self.pinned_terminals.insert(previous, pane);
        }
        self.selected_pty_id = Some(pty.to_owned());
        if self.shown_terminal_pins().any(|pin| pin == pty) {
            return;
        }
        self.terminal_pane = pane_size;
        if self.terminal_cols_rows != size {
            self.terminal_cols_rows = size;
            self.resize_controlled_terminal();
        }
    }

    /// Runs `f` on the terminal whose current subscription a reply belongs to.
    pub(super) fn on_terminal_reply(&mut self, seq: &str, f: impl FnOnce(&mut Self)) {
        let Some(seq) = seq.parse::<u32>().ok().filter(|seq| *seq != 0) else {
            return;
        };
        if self.terminal_subscribe_seq == seq {
            f(self);
        } else if let Some(pty) = self
            .pinned_terminals
            .iter()
            .find(|(_, pane)| pane.subscribe_seq == seq)
            .map(|(pty, _)| pty.clone())
        {
            self.on_terminal(Some(&pty), f);
        }
    }

    /// Runs `f` on a terminal that is open here, selected or pinned.
    pub(super) fn on_open_terminal(&mut self, pty: &str, f: impl FnOnce(&mut Self)) {
        if self.selected_pty_id.as_deref() == Some(pty) || self.pinned_terminals.contains_key(pty) {
            self.on_terminal(Some(pty), f);
        }
    }

    /// Brings each open terminal's selection and search up to date with its output. Returns
    /// whether a view shows something that changed.
    pub(super) fn follow_terminal_output(&mut self) -> bool {
        let mut changed = self.terminal.follow_output();
        for pane in self.pinned_terminals.values_mut() {
            changed |= pane.terminal.follow_output();
        }
        changed
    }

    /// Streams the pinned terminals on show, at the size of their tiles, and stops the rest.
    /// The drawer shows another terminal than its own once that one is in a tile.
    pub(super) fn sync_pinned_terminals(&mut self) {
        let shown: Vec<String> = self.shown_terminal_pins().map(str::to_owned).collect();
        let hidden: Vec<String> = self
            .pinned_terminals
            .keys()
            .filter(|pty| !shown.contains(pty))
            .cloned()
            .collect();
        for pty in hidden {
            self.on_terminal(Some(&pty), Self::release_terminal);
            self.pinned_terminals.remove(&pty);
        }
        if self.shell.terminal_drawer_open
            && self.selected_pty_id.as_ref().is_some_and(|pty| shown.contains(pty))
            && let Some(other) = self
                .project_processes()
                .iter()
                .map(|p| p.pty_process_id.clone())
                .find(|pty| !shown.contains(pty))
        {
            self.bind_drawer_pty(&other);
        }
        for pty in shown {
            self.on_terminal(Some(&pty), |s| {
                if s.terminal_pane.is_some() {
                    s.ensure_terminal_subscribed();
                }
            });
        }
    }

    /// No terminal is subscribed to once the socket has gone.
    pub(super) fn terminals_disconnected(&mut self) {
        self.terminal_feeds.close_all();
        self.subscribed_pty_process = None;
        self.pinned_terminals.values_mut().for_each(TerminalPane::disconnected);
    }

    pub(super) fn refit_terminals(&mut self) {
        self.refit_terminal();
        for pty in self.pinned_terminals.keys().cloned().collect::<Vec<_>>() {
            self.on_terminal(Some(&pty), Self::refit_terminal);
        }
    }

    /// What to show of a terminal, or `None` for a pinned one not laid out yet.
    pub fn terminal_look(&self, pty: Option<&str>) -> Option<TerminalLook<'_>> {
        match pty.filter(|pty| self.selected_pty_id.as_deref() != Some(*pty)) {
            None => Some(TerminalLook::new(
                &self.terminal,
                self.terminal_controlling,
                self.terminal_shared,
                &self.terminal_mouse,
            )),
            Some(pty) => self.pinned_terminals.get(pty).map(|pane| {
                TerminalLook::new(&pane.terminal, pane.controlling, pane.shared, &pane.mouse)
            }),
        }
    }

    pub fn terminal_mut(&mut self, pty: Option<&str>) -> &mut Terminal {
        match pty.filter(|pty| self.selected_pty_id.as_deref() != Some(*pty)) {
            None => &mut self.terminal,
            Some(pty) => {
                let size = self.terminal_cols_rows;
                &mut self
                    .pinned_terminals
                    .entry(pty.to_owned())
                    .or_insert_with(|| TerminalPane::new(pty, size))
                    .terminal
            }
        }
    }

    /// The drawer's terminal: the selected one, unless a tile shows it.
    pub fn drawer_pty(&self) -> Option<&str> {
        let pty = self.selected_pty_id.as_deref()?;
        (!self.shown_terminal_pins().any(|pin| pin == pty)).then_some(pty)
    }

    /// The paired host a terminal runs on, while it's away. Its records went with it, which
    /// doesn't mean the terminal closed, so the terminal stays open until it returns.
    pub fn away_terminal_host<'a>(&self, pty: &'a str) -> Option<&'a str> {
        let (host, _) = pty.split_once(':')?;
        let listed = self.processes.iter().any(|p| p.pty_process_id == pty);
        (!listed && !self.peers.contains_key(host)).then_some(host)
    }

    pub(super) fn release_terminal(&mut self) {
        self.terminal_control_seen = false;
        self.terminal_controlling = false;
        self.terminal_shared = false;
        self.terminal_subscribe_seq = 0;
        let previous = self.subscribed_pty_process.take();
        if let Some(previous) = &previous {
            self.terminal_feeds.close(previous);
        }
        if let Some(previous) = previous
            && let Some(net) = &self.net
            && self.conn == ConnState::Live
        {
            net.send(NetCommand::Rpc {
                id: format!("terminal_unsub:{previous}"),
                tool: "patterm:terminal:subscribe".into(),
                arguments: serde_json::json!({"process_id":previous, "subscribed":false}),
            });
        }
    }

    /// The paired host the selected terminal runs on, while it's away.
    pub fn missing_terminal_host(&self) -> Option<&str> {
        self.away_terminal_host(self.selected_pty_id.as_deref()?)
    }

    /// Whether the open conversation, or the open terminal and its project, belong to a paired
    /// host that is away.
    pub(super) fn waiting_for_peer(&self) -> bool {
        let terminal_open = self.tab == Tab::Terminal || self.shell.terminal_drawer_open;
        self.conversation.missing_peer.is_some()
            || (terminal_open
                && self.missing_terminal_host().is_some()
                && !self.projects.iter().any(|p| Some(&p.id) == self.selected_project_id.as_ref()))
    }

    pub(super) fn set_terminal_control(&mut self, controlling: bool) {
        let gained = controlling && !self.terminal_controlling;
        self.terminal_controlling = controlling;
        self.terminal_shared = !controlling;
        if gained {
            // The pane may have changed size while waiting for ownership.
            self.resize_controlled_terminal();
        }
        if controlling {
            self.ask_terminal_mouse();
        }
    }

    /// Reads whether the program wants the mouse. Changes are pushed, but not the mode it
    /// already had, nor one that changed while a paired host was away. Both come with control.
    fn ask_terminal_mouse(&mut self) {
        let (Some(net), Some(pty_id)) = (&self.net, &self.subscribed_pty_process) else {
            return;
        };
        self.terminal_mouse.asking = true;
        net.send(NetCommand::Rpc {
            id: format!("term_status:{}", self.terminal_subscribe_seq),
            tool: "patterm:terminal:status".into(),
            arguments: serde_json::json!({ "process_id": pty_id }),
        });
    }

    pub fn ensure_terminal_subscribed(&mut self) {
        let Some(net) = self.net.clone() else { return };
        if self.conn != ConnState::Live || self.workbench_missing() {
            return;
        }
        let Some(pty_id) = self.selected_pty_id.clone() else {
            return;
        };
        if self.subscribed_pty_process.as_deref() == Some(&pty_id) {
            return;
        }
        self.release_terminal();
        self.subscribed_pty_process = Some(pty_id.clone());
        let kept = self.terminal.screen.with(|grid| {
            let same = grid.process_id == pty_id;
            if same {
                grid.expect_snapshot();
            }
            same
        });
        if !kept {
            self.terminal = Terminal::new(&pty_id, self.terminal.screen.size());
        }
        self.terminal_feeds.open(&pty_id, &self.terminal.screen);
        self.terminal_resize_seq = self.terminal_resize_seq.wrapping_add(1).max(1);
        self.terminal_subscribe_seq = self.terminal_resize_seq;
        self.terminal_mouse = TerminalMouse::default();
        let (cols, rows) = self.terminal_cols_rows;
        net.send(NetCommand::TerminalSubscribe {
            process_id: pty_id,
            cols: cols.max(20),
            rows: rows.max(8),
            subscribe_seq: self.terminal_subscribe_seq,
        });
    }

    /// Sizes the grid to a terminal pane of `width` × `height` points.
    pub fn fit_terminal(&mut self, width: f32, height: f32, mobile: bool) {
        self.terminal_pane = Some((width, height, mobile));
        self.refit_terminal();
    }

    /// Sizes the grid to the same pane again, once its cells change size.
    pub(super) fn refit_terminal(&mut self) {
        let Some((width, height, mobile)) = self.terminal_pane else {
            return;
        };
        let (cell_w, cell_h) = crate::terminal::cell_metrics_pt(self.terminal_size(mobile));
        let cols = ((width - 2.0 * PAD_X) / cell_w).floor().max(10.0) as u16;
        let rows = ((height - 2.0 * PAD_Y) / cell_h).floor().max(4.0) as u16;
        self.update_terminal_layout(cols, rows);
    }

    pub fn update_terminal_layout(&mut self, cols: u16, rows: u16) {
        if cols < 10 || rows < 4 || self.terminal_cols_rows == (cols, rows) {
            return;
        }
        self.terminal_cols_rows = (cols, rows);
        self.resize_controlled_terminal();
    }

    fn resize_controlled_terminal(&mut self) {
        let (cols, rows) = self.terminal_cols_rows;
        if self.conn == ConnState::Live
            && self.terminal_controlling
            && let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id)
        {
            self.terminal_resize_seq = self.terminal_resize_seq.wrapping_add(1).max(1);
            net.send(NetCommand::TerminalResize {
                process_id: pty_id.clone(),
                cols,
                rows,
                resize_seq: self.terminal_resize_seq,
            });
        }
    }

    pub fn claim_terminal_control(&mut self) {
        if let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id)
            && self.conn == ConnState::Live
        {
            net.send(NetCommand::TerminalControlClaim {
                process_id: pty_id.clone(),
            });
        }
    }

    pub fn send_terminal_bytes(&mut self, data: &str) {
        if data.is_empty() {
            return;
        }
        if self.conn == ConnState::Live
            && let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id)
            && self.terminal_controlling
        {
            net.send(NetCommand::TerminalInput {
                process_id: pty_id.clone(),
                data: data.to_owned(),
            });
        }
    }

    /// Sends pasted text as `kind: "paste"`, so the host applies bracketed paste when the
    /// program enables it. The generic terminal request path keeps the existing transport
    /// unchanged; controller checks mirror `send_terminal_bytes`.
    pub fn send_terminal_paste(&mut self, text: &str) {
        if text.is_empty() || !self.terminal_controlling || self.conn != ConnState::Live {
            return;
        }
        let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id) else {
            return;
        };
        net.send(NetCommand::Rpc {
            id: format!("term_paste:{pty_id}"),
            tool: "patterm:terminal:input".into(),
            arguments: serde_json::json!({
                "process_id": pty_id,
                "kind": "paste",
                "text": text,
            }),
        });
    }

    /// Uploads pasted or dropped files to the terminal's host, one at a time in order, and
    /// pastes each stored path (`TerminalPane.vue` `uploadFiles`).
    pub fn upload_to_terminal(&mut self, files: Vec<UploadFile>) {
        if files.is_empty() || !self.terminal_controlling || self.conn != ConnState::Live {
            return;
        }
        let Some(pty) = self.selected_pty_id.clone() else {
            return;
        };
        if files.iter().any(|file| attachment_too_large(file.size())) {
            self.action_failed(Some(ATTACHMENT_TOO_LARGE.into()), "");
            return;
        }
        self.terminal_uploads
            .waiting
            .extend(files.into_iter().map(|file| (pty.clone(), file)));
        self.send_terminal_upload();
    }

    fn send_terminal_upload(&mut self) {
        let uploads = &mut self.terminal_uploads;
        if uploads.sending.is_some() {
            return;
        }
        let (Some(net), Some((pty, file))) = (&self.net, uploads.waiting.pop_front()) else {
            return;
        };
        uploads.seq += 1;
        net.send(NetCommand::HttpUpload {
            id: format!("term_upload:{}", uploads.seq),
            path: upload_path(file.name(), Some(&pty)),
            file,
        });
        uploads.sending = Some((uploads.seq, pty));
    }

    /// Pastes an uploaded file's path if its terminal is still open and controlled here. A
    /// failure drops the rest of that terminal's files.
    pub(super) fn on_terminal_upload(
        &mut self,
        token: &str,
        result: Option<serde_json::Value>,
        error: Option<String>,
    ) {
        let Some((_, pty)) =
            self.terminal_uploads.sending.take_if(|(seq, _)| seq.to_string() == token)
        else {
            return;
        };
        let stored = result.as_ref().and_then(|result| result["path"].as_str());
        let mut pasted = false;
        if let Some(path) = stored {
            let quoted = format!("'{}' ", path.replace('\'', "'\\''"));
            self.on_open_terminal(&pty, |s| {
                pasted = s.terminal_controlling && s.conn == ConnState::Live;
                s.send_terminal_paste(&quoted);
            });
        }
        if !pasted {
            self.terminal_uploads.waiting.retain(|(waiting, _)| *waiting != pty);
            let error = match stored {
                Some(_) => {
                    Some("Terminal changed during upload. File retained on the server.".into())
                }
                None => error,
            };
            self.action_failed(error, "Could not upload the file");
        }
        self.send_terminal_upload();
    }

    /// Forwards a wheel gesture exactly as `TerminalPane.vue`'s `handleWheel` does: the host
    /// decides between scrollback and the program's mouse/alternate scroll mode.
    pub fn send_terminal_wheel(&mut self, lines: i64, col: u16, row: u16) -> bool {
        if lines == 0 || !self.terminal_controlling || self.conn != ConnState::Live {
            return false;
        }
        let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id) else {
            return false;
        };
        net.send(NetCommand::Rpc {
            id: format!("term_wheel:{pty_id}"),
            tool: "patterm:terminal:wheel".into(),
            arguments: serde_json::json!({
                "process_id": pty_id,
                "lines": lines,
                "col": col,
                "row": row,
            }),
        });
        true
    }

    /// Whether mouse events go to the terminal's program rather than selecting text.
    pub fn terminal_takes_mouse(&self) -> bool {
        self.terminal_controlling && self.terminal_mouse.wanted()
    }

    /// Whether the program also wants to hear the mouse move with no button down.
    pub fn terminal_takes_hover(&self) -> bool {
        self.terminal_controlling && self.terminal_mouse.reporting.motion
    }

    /// The link a click on a cell opens. Shift keeps the press for selecting text, and a
    /// program with the mouse keeps plain clicks, though it never gets touch.
    fn terminal_link_at(&self, at: Option<CellPoint>, mods: Mods, touch: bool) -> Option<String> {
        let programs = self.terminal_takes_mouse() && !touch && !mods.ctrl && !mods.cmd;
        at.filter(|_| !mods.shift && !programs)
            .and_then(|at| self.terminal.screen.with(|grid| grid.link_at(at).map(str::to_owned)))
    }

    pub fn hovered_terminal_link(&self) -> Option<&str> {
        self.terminal_mouse.hovered_link.as_deref()
    }

    /// True when the pointer has moved onto, off or between links.
    pub fn hover_terminal_link(&mut self, at: Option<CellPoint>, mods: Mods) -> bool {
        let link = self.terminal_link_at(at, mods, false);
        if link == self.terminal_mouse.hovered_link {
            return false;
        }
        self.terminal_mouse.hovered_link = link;
        true
    }

    /// Whether a press started on a link, which a click would open.
    pub fn press_terminal_link(&mut self, at: Option<CellPoint>, mods: Mods, touch: bool) -> bool {
        self.terminal_mouse.pressed_link = self.terminal_link_at(at, mods, touch);
        self.terminal_mouse.pressed_link.is_some()
    }

    /// Forgets the pressed link, returning it if a click on the cell would still open it.
    pub fn take_pressed_terminal_link(
        &mut self,
        at: CellPoint,
        mods: Mods,
        touch: bool,
    ) -> Option<String> {
        let link = self.terminal_mouse.pressed_link.take()?;
        (self.terminal_link_at(Some(at), mods, touch).as_ref() == Some(&link)).then_some(link)
    }

    /// Whether the press under way went to the program.
    pub fn terminal_mouse_held(&self) -> bool {
        self.terminal_mouse.held.is_some()
    }

    /// Sends a mouse event to the terminal's program, as `TerminalPane.vue` does. The host
    /// encodes it, and drops a move the program didn't ask for.
    pub fn send_terminal_mouse(
        &mut self,
        phase: MousePhase,
        button: PointerButton,
        at: CellPoint,
        mods: Mods,
    ) {
        let Some(arguments) = self.terminal_mouse.event(phase, button, at, mods) else {
            return;
        };
        if phase != MousePhase::Move {
            // Programs such as tmux resize on the drag, not on the release, so the end of a
            // drag goes first. A press carries its own place.
            let last = self.terminal_mouse.next_move.take();
            if let Some(last) = last.filter(|_| phase == MousePhase::Up) {
                self.send_mouse_event("term_mouse", last);
            }
            self.send_mouse_event("term_mouse", arguments);
        } else if self.terminal_mouse.moving {
            self.terminal_mouse.next_move = Some(arguments);
        } else {
            self.terminal_mouse.moving = self.send_mouse_event("term_move", arguments);
        }
    }

    /// The host has a move, or it was lost. Either way the next one can go.
    pub(super) fn terminal_move_settled(&mut self) {
        self.terminal_mouse.moving = false;
        if let Some(arguments) = self.terminal_mouse.next_move.take() {
            self.terminal_mouse.moving = self.send_mouse_event("term_move", arguments);
        }
    }

    fn send_mouse_event(&self, id: &str, mut arguments: serde_json::Value) -> bool {
        if !self.terminal_controlling || self.conn != ConnState::Live {
            return false;
        }
        let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id) else {
            return false;
        };
        arguments["process_id"] = pty_id.as_str().into();
        net.send(NetCommand::Rpc {
            id: format!("{id}:{}", self.terminal_subscribe_seq),
            tool: "patterm:terminal:mouse".into(),
            arguments,
        });
        true
    }

    /// Scrolls the host's viewport (PageUp/PageDown fallback when the host has no mouse mode).
    pub fn send_terminal_scroll(&mut self, lines: i64) -> bool {
        if lines == 0 || !self.terminal_controlling || self.conn != ConnState::Live {
            return false;
        }
        let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id) else {
            return false;
        };
        net.send(NetCommand::Rpc {
            id: format!("term_scroll:{pty_id}"),
            tool: "patterm:terminal:scroll".into(),
            arguments: serde_json::json!({
                "process_id": pty_id,
                "lines": lines,
            }),
        });
        true
    }

    /// Maps a canvas point in layout points to a grid cell, using the same 10×8 content
    /// padding the compositor draws with.
    pub fn terminal_cell_at(
        &self,
        x: f32,
        y: f32,
        mobile: bool,
    ) -> Option<crate::terminal::CellPoint> {
        let (cell_w, cell_h) = crate::terminal::cell_metrics_pt(self.terminal_size(mobile));
        if cell_w <= 0.0 || cell_h <= 0.0 {
            return None;
        }
        let col = ((x - PAD_X) / cell_w).floor();
        let row = ((y - PAD_Y) / cell_h).floor();
        if col < 0.0 || row < 0.0 {
            return None;
        }
        let col = col as u16;
        let row = row as u16;
        let (cols, rows) = self.terminal.screen.size();
        (col < cols && row < rows).then(|| crate::terminal::CellPoint::new(row, col))
    }

    /// The cell nearest a canvas point, for a drag that has left the grid.
    pub fn nearest_terminal_cell(&self, x: f32, y: f32, mobile: bool) -> CellPoint {
        let (cell_w, cell_h) = crate::terminal::cell_metrics_pt(self.terminal_size(mobile));
        let cell = |at: f32, size: f32, count: u16| {
            // A float cast saturates, so a point before the first cell is cell 0.
            ((at / size).floor() as u16).min(count.saturating_sub(1))
        };
        let (cols, rows) = self.terminal.screen.size();
        CellPoint::new(cell(y - PAD_Y, cell_h, rows), cell(x - PAD_X, cell_w, cols))
    }

    /// Copies the current selection and returns it, clearing the highlight like the Vue
    /// pane does after a successful copy.
    pub fn take_terminal_selection(&mut self) -> Option<String> {
        let text = self.terminal.selection_text()?;
        self.terminal.clear_selection();
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};
    use serde_json::json;

    use super::*;
    use crate::net::NetEvent;

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn canvas(rt: &Runtime<AppState>) -> (f32, f32) {
        let canvas = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("term-canvas") && !e.exiting)
            .expect("terminal canvas");
        (canvas.target[0] + 60.0, canvas.target[1] + 60.0)
    }

    /// The terminal page, clicked. `touch` is a phone's or tablet's screen.
    fn focused_page(touch: bool) -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:1".into(),
            std::sync::Arc::new(|_| {}),
        ));
        state.tab = crate::state::Tab::Terminal;
        state.conn = ConnState::Live;
        state.terminal_controlling = true;
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        let (x, y) = canvas(&rt);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.set_touch_controls(touch);
        settle(&mut rt);
        rt
    }

    fn shows(rt: &Runtime<AppState>, key: &str) -> bool {
        rt.elements().iter().any(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    #[test]
    fn a_focused_terminal_takes_composed_text_and_pasted_files() {
        let mut rt = focused_page(false);
        assert!(shows(&rt, "term-caret"), "it asks the browser for composed text");
        assert!(!shows(&rt, "terminal-touch"));

        // A paste event carries copied files, which upload; a sign-in callback goes no further.
        rt.paste("http://localhost:61234/callback?state=s1&code=terminal-secret");
        settle(&mut rt);
        assert_eq!(rt.state.settings.mcp.pending_callback_pastes.len(), 1);
        assert!(rt.state.terminal_uploads.sending.is_none());
        let png = rune::ClipboardImage::from_rgba(1, 1, &[0; 4]).expect("png");
        rt.paste_content(rune::ClipboardContent::new("").with_image(png));
        settle(&mut rt);
        assert!(rt.state.terminal_uploads.sending.is_some());

        // A browser reads a pasted image after the paste, by when another terminal may have focus.
        rt.state.terminal_uploads = Default::default();
        let png = rune::ClipboardImage::from_rgba(1, 1, &[0; 4]).expect("png");
        let screenshot = rune::ClipboardContent::new("").with_image(png);
        rt.update(|s, _| {
            s.paste_began = Some(Some("another terminal".into()));
        });
        // Twice, as a repeated paste is read.
        rt.paste_content(screenshot.clone());
        rt.paste_content(screenshot.clone());
        settle(&mut rt);
        assert!(rt.state.terminal_uploads.sending.is_none(), "it was pasted elsewhere");
        rt.update(|s, _| s.paste_begins());
        rt.paste_content(screenshot);
        settle(&mut rt);
        assert!(rt.state.terminal_uploads.sending.is_some());

        rt.update(|s, _| s.terminal_controlling = false);
        settle(&mut rt);
        assert!(!shows(&rt, "term-caret"), "someone else is in control");
    }

    #[test]
    fn a_touch_screen_types_through_the_bar() {
        let rt = focused_page(true);
        assert!(shows(&rt, "terminal-touch"));
        assert!(!shows(&rt, "term-caret"), "only the bar's line opens the keyboard");
    }

    #[test]
    fn uploaded_files_paste_in_order_and_only_into_a_terminal_still_controlled() {
        let mut state = AppState::demo();
        state.attach_net(crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            std::sync::Arc::new(|_| {}),
        ));
        let file =
            |name: &str| UploadFile::Handle(rune::FileHandle::from_bytes(name.to_owned(), vec![1]));
        let pty = state.selected_pty_id.clone().unwrap();
        state.conn = ConnState::Live;
        state.terminal_controlling = false;
        state.upload_to_terminal(vec![file("a.png")]);
        assert!(state.terminal_uploads.sending.is_none(), "someone else is in control");

        state.terminal_controlling = true;
        state.upload_to_terminal(vec![file("a.png"), file("b.png"), file("c.png")]);
        assert_eq!(state.terminal_uploads.sending, Some((1, pty.clone())));
        assert_eq!(state.terminal_uploads.waiting.len(), 2);
        let stored = || Some(json!({ "path": "/uploads/it's.png" }));
        state.on_terminal_upload("7", stored(), None);
        assert_eq!(state.terminal_uploads.waiting.len(), 2, "another upload's answer");
        state.on_terminal_upload("1", stored(), None);
        assert_eq!(state.terminal_uploads.sending, Some((2, pty)));
        assert!(state.shell.feedback.is_none());

        // Losing control drops the rest and says where the file went.
        state.terminal_controlling = false;
        state.on_terminal_upload("2", stored(), None);
        assert!(state.terminal_uploads.sending.is_none());
        assert!(state.terminal_uploads.waiting.is_empty());
        assert!(matches!(
            &state.shell.feedback,
            Some((crate::state::shell::Feedback::ActionFailed(message), _))
                if message.contains("retained on the server")
        ));
    }

    #[test]
    fn mouse_events_are_numbered_like_a_browsers() {
        let mut mouse = TerminalMouse::default();
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        let mut event = |phase, button, col| {
            mouse.event(phase, button, CellPoint::new(2, col), ctrl).map(|event| {
                assert_eq!((&event["row"], &event["ctrl"]), (&json!(2), &json!(true)));
                (
                    event["event"].clone(),
                    event["button"].clone(),
                    event["buttons"].clone(),
                )
            })
        };
        use PointerButton::{Middle, Primary, Secondary};
        assert_eq!(
            event(MousePhase::Move, Primary, 4),
            Some((json!("move"), json!(0), json!(0)))
        );
        assert_eq!(event(MousePhase::Move, Primary, 4), None);
        for (button, number, held) in [(Primary, 0, 1), (Middle, 1, 4), (Secondary, 2, 2)] {
            for (phase, name, col, buttons) in [
                (MousePhase::Down, "down", 4, held),
                (MousePhase::Move, "move", 5, held),
                (MousePhase::Up, "up", 5, 0),
            ] {
                assert_eq!(
                    event(phase, button, col),
                    Some((json!(name), json!(number), json!(buttons)))
                );
            }
        }
    }

    #[test]
    fn a_program_that_asks_for_the_mouse_gets_presses_instead_of_a_selection() {
        let mut state = AppState::demo();
        state.tab = Tab::Terminal;
        state.mobile_screen = crate::state::MobileScreen::Detail;
        state.conn = ConnState::Live;
        state.subscribed_pty_process = Some("pty".into());
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        let (x, y) = canvas(&rt);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_move(x + 60.0, y);
        rt.frame(0.1);
        assert!(rt.state.terminal.ui.selection.is_some());
        assert!(!rt.state.terminal_mouse_held());
        rt.pointer_up(x + 60.0, y);
        settle(&mut rt);

        let mode = |process: &str, click: bool| NetEvent::ServerPush {
            kind: "terminal-lifecycle".into(),
            payload: json!({
                "processId": process, "event": "mouse_mode",
                "mouse": { "click": click, "drag": false, "motion": false, "sgr": true },
            }),
        };
        rt.update(|s, tx| s.on_net_event(mode("another", true), tx));
        assert!(!rt.state.terminal_takes_mouse());
        rt.update(|s, tx| s.on_net_event(mode("pty", true), tx));
        settle(&mut rt);
        rt.state.terminal.clear_selection();

        rt.pointer_down(x, y);
        rt.pointer_move(x + 60.0, y);
        rt.frame(0.2);
        assert_eq!(rt.state.terminal_mouse.held, Some(PointerButton::Primary));
        assert!(rt.state.terminal.ui.selection.is_none());
        rt.pointer_up(x + 60.0, y);
        rt.frame(0.3);
        assert!(!rt.state.terminal_mouse_held());
        rt.secondary_down(x, y);
        rt.frame(0.4);
        assert_eq!(rt.state.terminal_mouse.held, Some(PointerButton::Secondary));
        rt.secondary_up(x, y);
        rt.frame(0.5);
        assert!(!rt.state.terminal_mouse_held());

        // Someone else is in control, so nothing goes to the program.
        rt.state.terminal_controlling = false;
        rt.pointer_down(x, y);
        rt.frame(0.6);
        assert!(!rt.state.terminal_mouse_held());
    }

    #[test]
    fn a_click_opens_a_link_that_a_drag_shift_or_the_program_leaves_alone() {
        let mut state = AppState::demo();
        state.tab = Tab::Terminal;
        state.mobile_screen = crate::state::MobileScreen::Detail;
        let mut rt = Runtime::new(state, crate::views::view, (1280.0, 800.0), Env::new(true, 1.0));
        settle(&mut rt);
        let (x, y) = canvas(&rt);
        let link = |rt: &mut Runtime<AppState>, url: &str| {
            rt.state.terminal.screen.with(|grid| {
                for cell in &mut grid.cells {
                    cell.hyperlink = Some(url.into());
                }
            });
        };
        let hold = |rt: &mut Runtime<AppState>, mods| {
            rt.physical_input(rune::PhysicalInput::Modifiers(mods));
        };
        let click = |rt: &mut Runtime<AppState>, dx: f32| {
            rt.pointer_move(x, y);
            rt.frame(0.1);
            let hovered = rt.state.hovered_terminal_link().is_some();
            rt.pointer_down(x, y);
            rt.pointer_move(x + dx, y);
            rt.pointer_up(x + dx, y);
            settle(rt);
            (hovered, rt.take_url_requests())
        };
        let docs = "https://example.com/docs";
        let opened = || (true, vec![docs.to_owned()]);

        link(&mut rt, "file:///etc/hosts");
        assert_eq!(click(&mut rt, 0.0), (false, vec![]));
        link(&mut rt, docs);
        assert_eq!(click(&mut rt, 0.0), opened());
        assert!(rt.state.terminal.ui.selection.is_none());
        assert_eq!(click(&mut rt, 60.0), (true, vec![]));

        // Output that arrives during the press can't swap the link.
        rt.pointer_down(x, y);
        rt.frame(0.2);
        link(&mut rt, "https://example.com/other");
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(rt.take_url_requests().is_empty());
        link(&mut rt, docs);

        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        let ctrl = Mods {
            ctrl: true,
            cmd: true,
            ..Mods::default()
        };
        hold(&mut rt, shift);
        assert_eq!(click(&mut rt, 0.0), (false, vec![]));
        hold(&mut rt, Mods::default());

        rt.state.terminal_controlling = true;
        rt.state.terminal_mouse.reporting.click = true;
        settle(&mut rt);
        assert_eq!(click(&mut rt, 0.0), (false, vec![]));
        hold(&mut rt, ctrl);
        assert_eq!(click(&mut rt, 0.0), opened());
        assert!(!rt.state.terminal_mouse_held());

        // Letting go of Ctrl first leaves the link alone.
        rt.pointer_down(x, y);
        rt.frame(0.3);
        hold(&mut rt, Mods::default());
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert!(rt.take_url_requests().is_empty());
    }

    #[test]
    fn a_slow_host_gets_one_move_at_a_time_and_control_rereads_the_mode() {
        use std::sync::{Arc, Mutex};
        let sent = Arc::new(Mutex::new(Vec::new()));
        let sink = sent.clone();
        let net = crate::net::NetClient::connect(
            "http://127.0.0.1:9".into(),
            Arc::new(move |event| {
                if let NetEvent::RpcReply { id, .. } = event {
                    sink.lock().unwrap().push(id);
                }
            }),
        );
        // Every request comes straight back to the sink, which records it.
        net.block_writes(true);
        let count =
            |prefix: &str| sent.lock().unwrap().iter().filter(|id| id.starts_with(prefix)).count();
        let mut s = AppState::live();
        s.net = Some(net);
        s.conn = ConnState::Live;
        s.select_pty("desk:pty");
        let seq = s.terminal_subscribe_seq;
        let tx = &mut rune::Tx::default();
        let reply = |id: &str, result: Option<serde_json::Value>| NetEvent::RpcReply {
            id: format!("{id}:{seq}"),
            ok: result.is_some(),
            result,
            error: None,
        };
        let control = || NetEvent::ServerPush {
            kind: "terminal-control".into(),
            payload: json!({ "processId": "desk:pty", "controlling": true }),
        };

        // The host was away for the first read. Its return grants control again.
        s.on_net_event(control(), tx);
        s.on_net_event(reply("term_status", None), tx);
        assert!(!s.terminal_takes_mouse());
        s.on_net_event(control(), tx);
        assert_eq!(count("term_status"), 2);
        let motion = json!({ "click": false, "drag": false, "motion": true, "sgr": true });
        s.on_net_event(reply("term_status", Some(json!({ "mouse": motion }))), tx);
        assert!(s.terminal_takes_hover());

        let hover = |s: &mut AppState, col| {
            s.send_terminal_mouse(
                MousePhase::Move,
                PointerButton::Primary,
                CellPoint::new(1, col),
                Mods::default(),
            );
        };
        for col in 0..50 {
            hover(&mut s, col);
        }
        assert_eq!(count("term_move"), 1);
        assert_eq!(s.terminal_mouse.next_move.as_ref().unwrap()["col"], 49);
        s.on_net_event(reply("term_move", None), tx);
        assert_eq!(count("term_move"), 2);
        s.on_net_event(reply("term_move", Some(json!({ "ok": true }))), tx);
        assert_eq!(count("term_move"), 2);
        hover(&mut s, 50);
        assert_eq!(count("term_move"), 3);

        // A press says where the pointer is, so it replaces a waiting move.
        hover(&mut s, 51);
        let at = CellPoint::new(1, 52);
        s.send_terminal_mouse(MousePhase::Down, PointerButton::Primary, at, Mods::default());
        assert_eq!(count("term_mouse"), 1);
        s.on_net_event(reply("term_move", Some(json!({ "ok": true }))), tx);
        assert_eq!(count("term_move"), 3);

        // Letting go sends the end of the drag first: the waiting move, then the release.
        hover(&mut s, 53);
        hover(&mut s, 60);
        assert_eq!((count("term_move"), count("term_mouse")), (4, 1));
        let at = CellPoint::new(1, 60);
        s.send_terminal_mouse(MousePhase::Up, PointerButton::Primary, at, Mods::default());
        assert_eq!(count("term_mouse"), 3);
        s.on_net_event(reply("term_move", Some(json!({ "ok": true }))), tx);
        assert_eq!(count("term_move"), 4);
    }
}
