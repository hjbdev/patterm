//! PTY subscription, resize sequencing, control ownership, and input forwarding.

use patterm_protocol::socket::MouseReporting;
use rune::{Mods, PointerButton};

use super::AppState;
use super::types::{ConnState, Tab};
use crate::net::NetCommand;
use crate::terminal::{CellPoint, TerminalGrid, TerminalProvider};

/// The open terminal's program and the mouse: what it asked to hear, and what it has heard.
#[derive(Default)]
pub struct TerminalMouse {
    /// What the program asked for. `None` until the host says.
    pub(super) reporting: Option<MouseReporting>,
    /// The button the program heard go down and hasn't heard come up.
    held: Option<PointerButton>,
    /// The cell in the last event sent. A move within it says nothing new.
    at: Option<CellPoint>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MousePhase {
    Down,
    Move,
    Up,
}

impl TerminalMouse {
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

/// A button's `MouseEvent.button` number and its bit in `buttons`.
fn button_codes(button: PointerButton) -> (u8, u8) {
    match button {
        PointerButton::Middle => (1, 4),
        PointerButton::Secondary => (2, 2),
        _ => (0, 1),
    }
}

impl TerminalProvider for AppState {
    fn terminal_font_pt(&self, mobile: bool) -> f32 {
        self.terminal_size(mobile)
    }

    fn terminal_grid_for_compositor(&self) -> Option<&TerminalGrid> {
        let drawer = self.shell.terminal_drawer_open && !self.tab.is_standalone();
        if (self.tab == Tab::Terminal || drawer) && !self.show_sign_in() {
            Some(&self.terminal_grid)
        } else {
            None
        }
    }
}

impl AppState {
    pub(super) fn release_terminal(&mut self) {
        self.terminal_control_seen = false;
        self.terminal_controlling = false;
        self.terminal_shared = false;
        self.terminal_subscribe_seq = 0;
        if let Some(previous) = self.subscribed_pty_process.take()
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

    /// The paired host the open terminal runs on, while it's away. Its records went with it,
    /// which doesn't mean the terminal closed, so the terminal stays open until it returns.
    pub fn missing_terminal_host(&self) -> Option<&str> {
        let pty_id = self.selected_pty_id.as_deref()?;
        let (host, _) = pty_id.split_once(':')?;
        let listed = self.processes.iter().any(|p| p.pty_process_id == pty_id);
        (!listed && !self.peers.contains_key(host)).then_some(host)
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
        if self.terminal_grid.process_id == pty_id {
            self.terminal_grid.expect_snapshot();
        } else {
            self.terminal_grid.clear_for_process(&pty_id);
        }
        self.terminal_resize_seq = self.terminal_resize_seq.wrapping_add(1).max(1);
        self.terminal_subscribe_seq = self.terminal_resize_seq;
        self.terminal_mouse = TerminalMouse::default();
        let (cols, rows) = self.terminal_cols_rows;
        net.send(NetCommand::TerminalSubscribe {
            process_id: pty_id.clone(),
            cols: cols.max(20),
            rows: rows.max(8),
            subscribe_seq: self.terminal_subscribe_seq,
        });
        // Later changes to the mouse mode are pushed. This reads the one it has now.
        net.send(NetCommand::Rpc {
            id: format!("term_status:{}", self.terminal_subscribe_seq),
            tool: "patterm:terminal:status".into(),
            arguments: serde_json::json!({ "process_id": pty_id }),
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
        let cols = ((width - 20.0) / cell_w).floor().max(10.0) as u16;
        let rows = ((height - 16.0) / cell_h).floor().max(4.0) as u16;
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
        if self.conn == ConnState::Live && self.terminal_controlling {
            if let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id) {
                self.terminal_resize_seq = self.terminal_resize_seq.wrapping_add(1).max(1);
                net.send(NetCommand::TerminalResize {
                    process_id: pty_id.clone(),
                    cols,
                    rows,
                    resize_seq: self.terminal_resize_seq,
                });
            }
        }
    }

    pub fn claim_terminal_control(&mut self) {
        if let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id) {
            if self.conn == ConnState::Live {
                net.send(NetCommand::TerminalControlClaim {
                    process_id: pty_id.clone(),
                });
            }
        }
    }

    pub fn send_terminal_bytes(&mut self, data: &str) {
        if data.is_empty() {
            return;
        }
        if self.conn == ConnState::Live {
            if let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id) {
                if self.terminal_controlling {
                    net.send(NetCommand::TerminalInput {
                        process_id: pty_id.clone(),
                        data: data.to_owned(),
                    });
                }
            }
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
        self.terminal_controlling
            && self.terminal_mouse.reporting.is_some_and(|m| m.click || m.drag || m.motion)
    }

    /// Whether the program also wants to hear the mouse move with no button down.
    pub fn terminal_takes_hover(&self) -> bool {
        self.terminal_controlling && self.terminal_mouse.reporting.is_some_and(|m| m.motion)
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
        let Some(mut arguments) = self.terminal_mouse.event(phase, button, at, mods) else {
            return;
        };
        if !self.terminal_controlling || self.conn != ConnState::Live {
            return;
        }
        let (Some(net), Some(pty_id)) = (&self.net, &self.selected_pty_id) else {
            return;
        };
        arguments["process_id"] = pty_id.as_str().into();
        net.send(NetCommand::Rpc {
            id: format!("term_mouse:{pty_id}"),
            tool: "patterm:terminal:mouse".into(),
            arguments,
        });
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
        let col = ((x - 10.0) / cell_w).floor();
        let row = ((y - 8.0) / cell_h).floor();
        if col < 0.0 || row < 0.0 {
            return None;
        }
        let col = col as u16;
        let row = row as u16;
        (col < self.terminal_grid.cols && row < self.terminal_grid.rows)
            .then(|| crate::terminal::CellPoint::new(row, col))
    }

    /// The cell nearest a canvas point, for a drag that has left the grid.
    pub fn nearest_terminal_cell(&self, x: f32, y: f32, mobile: bool) -> CellPoint {
        let (cell_w, cell_h) = crate::terminal::cell_metrics_pt(self.terminal_size(mobile));
        let cell = |at: f32, size: f32, count: u16| {
            // A float cast saturates, so a point before the first cell is cell 0.
            ((at / size).floor() as u16).min(count.saturating_sub(1))
        };
        CellPoint::new(
            cell(y - 8.0, cell_h, self.terminal_grid.rows),
            cell(x - 10.0, cell_w, self.terminal_grid.cols),
        )
    }

    /// Copies the current selection and returns it, clearing the highlight like the Vue
    /// pane does after a successful copy.
    pub fn take_terminal_selection(&mut self) -> Option<String> {
        let text = self.terminal_grid.selection_text()?;
        self.terminal_grid.clear_selection();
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
        assert!(rt.state.terminal_grid.ui.selection.is_some());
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
        rt.state.terminal_grid.clear_selection();

        rt.pointer_down(x, y);
        rt.pointer_move(x + 60.0, y);
        rt.frame(0.2);
        assert_eq!(rt.state.terminal_mouse.held, Some(PointerButton::Primary));
        assert!(rt.state.terminal_grid.ui.selection.is_none());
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
}
