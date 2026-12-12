//! PTY subscription, resize sequencing, control ownership, and input forwarding.

use super::types::{ConnState, Tab};
use super::AppState;
use crate::net::NetCommand;
use crate::terminal::{TerminalGrid, TerminalProvider};

impl TerminalProvider for AppState {
    fn terminal_font_pt(&self, mobile: bool) -> f32 {
        self.terminal_size(mobile)
    }

    fn terminal_grid_for_compositor(&self) -> Option<&TerminalGrid> {
        let drawer = self.shell.terminal_drawer_open && !self.tab.is_standalone();
        if (self.tab == Tab::Terminal || drawer) && !self.show_sign_in() && !self.reconnecting() {
            Some(&self.terminal_grid)
        } else {
            None
        }
    }
}

impl AppState {
    pub fn ensure_terminal_subscribed(&mut self) {
        let Some(net) = self.net.clone() else { return };
        if self.conn != ConnState::Live {
            return;
        }
        let Some(pty_id) = self.selected_pty_id.clone() else {
            return;
        };
        if self.subscribed_pty_process.as_deref() == Some(&pty_id) {
            return;
        }
        self.subscribed_pty_process = Some(pty_id.clone());
        self.terminal_grid.clear_for_process(&pty_id);
        self.terminal_subscribe_seq = self.terminal_subscribe_seq.wrapping_add(1).max(1);
        let (cols, rows) = self.terminal_cols_rows;
        net.send(NetCommand::TerminalSubscribe {
            process_id: pty_id,
            cols: cols.max(20),
            rows: rows.max(8),
            subscribe_seq: self.terminal_subscribe_seq,
        });
    }

    pub fn update_terminal_layout(&mut self, cols: u16, rows: u16) {
        if cols < 10 || rows < 4 || self.terminal_cols_rows == (cols, rows) {
            return;
        }
        self.terminal_cols_rows = (cols, rows);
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
}
