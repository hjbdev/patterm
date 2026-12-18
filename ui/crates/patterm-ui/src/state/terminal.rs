//! PTY subscription, resize sequencing, control ownership, and input forwarding.

use super::AppState;
use super::types::{ConnState, Tab};
use crate::net::NetCommand;
use crate::terminal::{TerminalGrid, TerminalProvider};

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

    /// Copies the current selection and returns it, clearing the highlight like the Vue
    /// pane does after a successful copy.
    pub fn take_terminal_selection(&mut self) -> Option<String> {
        let text = self.terminal_grid.selection_text()?;
        self.terminal_grid.clear_selection();
        Some(text)
    }
}
