//! Android stores display data only. The optional pre-connection reader
//! never feeds a snapshot, subscription token or control state.
//!
//! A paired host's threads are stored under its permanent id, never under the
//! name this host shows it by, so a renamed peer keeps its previews and another
//! host that takes the name never reads them.
use super::{AppState, ConnState, NetCommand, chat_row, conversation::TranscriptPreview};
use patterm_sync::cache;

/// Seconds between checkpoints of a streaming thread.
const CHECKPOINT_INTERVAL: f64 = 2.0;

/// The open thread's confirmed rows, written at most every
/// [`CHECKPOINT_INTERVAL`], and at once when the thread is left or hidden.
#[derive(Default)]
pub(super) struct Checkpoint {
    dirty: bool,
    next_at: f64,
    visible: bool,
    /// Writes not yet confirmed on disk, retried a bounded number of times.
    ledger: cache::Ledger,
}

impl super::SavedThread {
    pub(crate) fn parse_index(json: &str) -> Option<Vec<Self>> {
        let rows: Vec<Self> = serde_json::from_str(json).ok()?;
        (rows.len() <= 20
            && rows
                .iter()
                .all(|r| r.valid() && r.project.len() <= 320 && r.title.len() <= 480))
        .then_some(rows)
    }
}

impl AppState {
    pub(super) fn cache_request(&self, key: String, write: Option<String>) {
        self.cache_send(key, write, 0);
    }

    fn cache_ready(&self) -> bool {
        self.startup.generation != 0 && self.conn == ConnState::Live && self.net.is_some()
    }

    /// `seq` names a checkpoint whose outcome the worker reports; 0 asks for none.
    fn cache_send(&self, key: String, write: Option<String>, seq: u64) {
        if self.cache_ready()
            && let Some(net) = &self.net
        {
            net.send(NetCommand::Cache {
                generation: self.startup.generation,
                key,
                write,
                seq,
            });
        }
    }

    pub(super) fn save_workspace(&mut self) {
        let mut recent: Vec<_> = self
            .sessions
            .iter()
            .filter(|s| !super::conversation::session_ended(&s.status))
            .collect();
        recent.sort_by(|a, b| b.activity_at.cmp(&a.activity_at));
        let threads: Vec<_> = recent
            .into_iter()
            .filter_map(|s| {
                let p = self.projects.iter().find(|p| p.id == s.project_id)?;
                let row = match self.peer_of(s)? {
                    None if p.host.is_none() => super::SavedThread {
                        project: p.name.chars().take(80).collect(),
                        title: s.title.chars().take(120).collect(),
                        project_id: p.id.clone(),
                        session: s.id.clone(),
                        process: s.process_id.clone(),
                        peer: None,
                    },
                    None => return None,
                    Some((peer, name)) => super::SavedThread {
                        // The host's name is only a label; the permanent id keys the row.
                        project: format!(
                            "{} · {}",
                            p.name.chars().take(58).collect::<String>(),
                            name.chars().take(19).collect::<String>()
                        ),
                        title: s.title.chars().take(120).collect(),
                        project_id: p.id.clone(),
                        session: cache::unqualify(&s.id, name)?.to_owned(),
                        process: cache::unqualify(&s.process_id, name)?.to_owned(),
                        peer: Some(peer.to_owned()),
                    },
                };
                row.valid().then_some(row)
            })
            .take(20)
            .collect();
        if self.startup.threads != threads || !self.startup.ready {
            if let Ok(json) = serde_json::to_string(&threads) {
                self.cache_request("workspace-v2".into(), Some(json));
            }
            self.startup.threads = threads;
        }
    }

    /// Asks for the saved tail of the thread about to load, unless something is on screen.
    pub(super) fn read_cached_thread(&self, process: &str) {
        let Some(s) = self.active_session().filter(|s| s.process_id == process) else {
            return;
        };
        if self.previews.iter().any(|p| p.process == process) || !self.messages.is_empty() {
            return;
        }
        if let Some((key, _)) = self.thread_ids(s) {
            self.cache_request(key, None);
        }
    }

    /// The open thread changed: its rows are checkpointed on the next poll.
    pub(super) fn mark_checkpoint(&mut self) {
        self.startup.checkpoint.dirty = true;
    }

    /// Writes the open thread's confirmed text now, if it changed.
    pub(super) fn checkpoint(&mut self) {
        if !std::mem::take(&mut self.startup.checkpoint.dirty) {
            return;
        }
        if let Some((key, json)) = self.checkpoint_rows() {
            self.startup.checkpoint.ledger.stage(key, json);
        }
        self.flush_checkpoints();
    }

    /// Sends every checkpoint not yet confirmed, including ones for threads
    /// already left. Offline, they wait for the next socket.
    fn flush_checkpoints(&mut self) {
        if !self.cache_ready() {
            return;
        }
        for (seq, key, json) in self.startup.checkpoint.ledger.take() {
            self.cache_send(key, Some(json), seq);
        }
    }

    /// The worker's answer for checkpoint `seq`. A failure is sent again at the next pace.
    pub(super) fn checkpoint_settled(&mut self, seq: u64, ok: bool) {
        self.startup.checkpoint.ledger.settled(seq, ok);
    }

    /// A new socket: the old one's queue, and any answer it owed, is gone.
    pub(super) fn checkpoints_lost(&mut self) {
        self.startup.checkpoint.ledger.lost();
    }

    /// Paces checkpoints while text streams, and writes at once when the window hides.
    pub(super) fn checkpoint_poll(&mut self, now: f64, tx: &mut rune::Tx) {
        let visible = tx.window_visible();
        let hidden = std::mem::replace(&mut self.startup.checkpoint.visible, visible) && !visible;
        let cp = &mut self.startup.checkpoint;
        if !(cp.dirty || cp.ledger.ready()) || self.conn != ConnState::Live {
            return;
        }
        if hidden || now >= cp.next_at {
            cp.next_at = now + CHECKPOINT_INTERVAL;
            self.checkpoint();
        } else {
            tx.wake_after(std::time::Duration::from_secs_f64(cp.next_at - now));
        }
    }

    pub(super) fn apply_cached(&mut self, generation: u64, key: String, json: String) {
        if self.conn != ConnState::Live || generation != self.startup.generation || generation == 0
        {
            return;
        }
        if key == "location" {
            if !self.startup.ready {
                self.startup.location = serde_json::from_str(&json).ok();
            }
            return;
        }
        if key == "workspace-v2" {
            if !self.startup.ready
                && self.startup.reader.is_none()
                && let Some(rows) = super::SavedThread::parse_index(&json)
            {
                self.startup.threads = rows;
            }
            return;
        }
        let Some(s) = self.active_session() else {
            return;
        };
        let Some((expected, identity)) = self.thread_ids(s) else {
            return;
        };
        if !self.conversation_loading
            || !self.messages.is_empty()
            || !self.conversation.optimistic.is_empty()
            || expected != key
            || self.previews.iter().any(|p| p.session == s.id)
        {
            return;
        }
        let Some(messages) = cache::decode(&json, &identity) else {
            return;
        };
        let preview = TranscriptPreview {
            session: s.id.clone(),
            process: s.process_id.clone(),
            rows: messages
                .into_iter()
                .map(|m| chat_row::from_message(m, false))
                .collect(),
        };
        if self.previews.len() >= 4 {
            // This read is for an explicit visit. Prefer a speculative slot,
            // then retire the oldest tail just like a normal thread switch.
            let slot = self.warm.eviction_slot(&self.previews).unwrap_or(0);
            self.previews.remove(slot);
        }
        self.previews.push(preview);
    }
}

impl AppState {
    pub(super) fn save_location(&self) {
        use super::{MobileScreen, Tab};
        let Some(p) = self
            .projects
            .iter()
            .find(|p| Some(&p.id) == self.selected_project_id.as_ref() && p.host.is_none())
        else {
            self.cache_request("location".into(), Some("null".into()));
            return;
        };
        let thread = self
            .active_session()
            .filter(|s| {
                self.tab == Tab::Conversation
                    && self.mobile_screen == MobileScreen::Detail
                    && s.host.is_none()
                    && s.project_id == p.id
                    && !s.process_id.is_empty()
            })
            .map(|s| (&s.id, &s.process_id));
        if let Ok(json) = serde_json::to_string(&(&p.id, thread)) {
            self.cache_request("location".into(), Some(json));
        }
    }

    // Only restore before the first live frame. Late reads cannot steal navigation.
    pub(super) fn restore_cached_location(&mut self) {
        use super::MobileSection;
        let Some((project, thread)) = self.startup.location.take() else {
            return;
        };
        if !self
            .projects
            .iter()
            .any(|p| p.id == project && p.host.is_none())
        {
            return;
        }
        self.selected_project_id = Some(project.clone());
        self.shell.mobile_section = MobileSection::Threads;
        if let Some((id, process)) = thread
            && self.sessions.iter().any(|s| {
                s.host.is_none()
                    && s.project_id == project
                    && s.id == id
                    && s.process_id == process
                    && !super::conversation::session_ended(&s.status)
            })
        {
            // Highlight the thread in the library. Opening it remains a tap.
            self.switch_session(Some(id));
        }
    }

    pub(crate) fn prefetch_choice(&self) -> usize {
        self.startup.prefetch
    }
    pub(crate) fn set_prefetch_choice(&mut self, choice: usize) {
        self.startup.prefetch = crate::android::prefetch(choice.min(2) as i32);
    }
    pub(super) fn can_warm(&self) -> bool {
        self.startup.prefetch != 2
    }
}
