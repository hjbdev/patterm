//! Bounded, memory-only read-ahead of a few local threads in the selected
//! project, so opening one shows its tail while the live thread loads.
//!
//! Only the plain `GET /api/agents/{process}/preview` read is used: it
//! returns a hibernated agent's saved snapshot without waking it, and never
//! subscribes, claims control or sends anything. Its result passes through
//! `patterm_sync::cache` so only plain user and assistant text survives, and
//! lands in `previews` alone: nothing is persisted, and a preview the user
//! left behind is never replaced or evicted by a warmed one.
use super::{
    AgentConversation, AppState, ConnState, NetCommand, SessionEntry, chat_row,
    conversation::{TranscriptPreview, session_ended},
    url_encode_component, uuid,
};
use patterm_sync::cache;

/// Threads warmed per project and selection, one at a time.
const MAX_WARM: usize = 2;
/// The selection has to settle this long before the first read.
const DEBOUNCE_MS: f64 = 1500.;
/// The pause between one read finishing and the next starting.
const GAP_MS: f64 = 300.;
/// Previews held at once, shared with remembered tails.
const MAX_PREVIEWS: usize = 4;

#[derive(Default)]
pub(super) struct Warm {
    /// The selected project and thread the current round belongs to.
    scope: Option<(String, Option<String>)>,
    /// When the next read may start.
    due: f64,
    /// The in-flight read: request id, session, process.
    reading: Option<(String, String, String)>,
    /// Processes already tried in this round, warmed or not.
    tried: Vec<String>,
    /// Previews this module filled, the only ones it may evict.
    filled: Vec<(String, String)>,
}

impl Warm {
    pub(super) fn eviction_slot(&self, previews: &[TranscriptPreview]) -> Option<usize> {
        previews.iter().position(|p| {
            self.filled
                .iter()
                .any(|(s, id)| p.session == *s && p.process == *id)
        })
    }

    pub(super) fn visited(&mut self, session: &str) {
        self.filled.retain(|(id, _)| id != session);
    }

    pub(super) fn suspend(&mut self) {
        self.scope = None;
        self.reading = None;
        self.tried.clear();
    }
}

fn now_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64() * 1000.)
            .unwrap_or(0.)
    }
}

fn eligible(s: &SessionEntry) -> bool {
    s.host.is_none()
        && !s.process_id.is_empty()
        && !s.process_id.contains(':')
        && !session_ended(&s.status)
}

fn waiting(s: &SessionEntry) -> bool {
    s.asking.is_some() || s.close_request.is_some()
}

impl AppState {
    fn warm_scope(&self) -> Option<(String, Option<String>)> {
        Some((
            self.selected_project_id.clone()?,
            self.selected_session_id.clone(),
        ))
    }

    /// The open thread has finished loading, or no thread is open.
    fn warm_active_settled(&self) -> bool {
        if cfg!(target_os = "android")
            && self.startup.phone.get().unwrap_or(true)
            && self.mobile_screen == super::MobileScreen::Home
        {
            return true;
        }
        match self.selected_session_id {
            None => true,
            Some(_) => {
                !self.conversation_loading
                    && self.conversation_error.is_none()
                    && self.conversation.snapshot.is_some()
            }
        }
    }

    fn warm_has_preview(&self, s: &SessionEntry) -> bool {
        self.previews
            .iter()
            .any(|p| p.session == s.id || p.process == s.process_id)
    }

    fn warm_next(&self, project: &str) -> Option<&SessionEntry> {
        self.sessions
            .iter()
            .filter(|s| {
                s.project_id == project
                    && eligible(s)
                    && self.selected_session_id.as_ref() != Some(&s.id)
                    && !self.warm.tried.contains(&s.process_id)
                    && !self.warm_has_preview(s)
            })
            // Waiting threads first, then the most recently active.
            .max_by(|a, b| {
                (waiting(a), a.activity_at.as_deref()).cmp(&(waiting(b), b.activity_at.as_deref()))
            })
    }

    /// Starts at most one read; call on every frame or event while live.
    pub(crate) fn warm_poll(&mut self, tx: &mut rune::Tx) {
        let scope = self.warm_scope();
        if self.warm.scope != scope {
            // A new selection drops the in-flight read and starts a new round.
            self.warm.scope = scope.clone();
            self.warm.reading = None;
            self.warm.tried.clear();
            self.warm.due = now_ms() + DEBOUNCE_MS;
        }
        let Some((project, _)) = scope else { return };
        if self.conn != ConnState::Live || self.net.is_none() {
            self.warm.reading = None;
            return;
        }
        if self.warm.reading.is_some()
            || self.warm.tried.len() >= MAX_WARM
            || !self.warm_active_settled()
        {
            return;
        }
        let left = self.warm.due - now_ms();
        if left > 0. {
            tx.wake_after(std::time::Duration::from_millis(left.ceil() as u64));
            return;
        }
        let Some(s) = self.warm_next(&project) else {
            return;
        };
        if !self.can_warm() {
            self.warm.due = now_ms() + DEBOUNCE_MS;
            return;
        }
        let (session, process) = (s.id.clone(), s.process_id.clone());
        let request = format!("preview:warm:{}", uuid::new_v4());
        let path = format!("/api/agents/{}/preview", url_encode_component(&process));
        self.warm.tried.push(process.clone());
        self.warm.reading = Some((request.clone(), session, process));
        if let Some(net) = &self.net {
            net.send(NetCommand::HttpGet { id: request, path });
        }
    }

    /// Takes a `preview:warm:` reply. Anything stale or superseded is dropped.
    pub(crate) fn warm_reply(&mut self, id: &str, result: Option<serde_json::Value>) {
        if self
            .warm
            .reading
            .as_ref()
            .is_none_or(|(request, _, _)| request != id)
        {
            return;
        }
        let Some((_, session, process)) = self.warm.reading.take() else {
            return;
        };
        self.warm.due = now_ms() + GAP_MS;
        if self.conn != ConnState::Live || !self.can_warm() {
            return;
        }
        let Some(project) = self.selected_project_id.as_deref() else {
            return;
        };
        let Some(s) = self.sessions.iter().find(|s| {
            s.id == session && s.process_id == process && s.project_id == project && eligible(s)
        }) else {
            return;
        };
        // The open thread's subscription, or a tail the user left behind, is newer.
        if self.selected_session_id.as_ref() == Some(&session) || self.warm_has_preview(s) {
            return;
        }
        let Some(conv) = result
            .and_then(|v| serde_json::from_value::<AgentConversation>(v).ok())
            .filter(|conv| conv.process_id == process)
        else {
            return;
        };
        let Some(messages) = cache::encode(&conv).and_then(|json| cache::decode(&json, &process))
        else {
            return;
        };
        // Keep only fills that are still in the list, then make room by
        // evicting the oldest of them; never a remembered tail.
        let previews = &self.previews;
        self.warm.filled.retain(|(sid, pid)| {
            previews
                .iter()
                .any(|p| p.session == *sid && p.process == *pid)
        });
        if self.previews.len() >= MAX_PREVIEWS {
            let Some(at) = self.warm.eviction_slot(&self.previews) else {
                return;
            };
            let gone = self.previews.remove(at);
            self.warm
                .filled
                .retain(|(sid, pid)| !(gone.session == *sid && gone.process == *pid));
        }
        self.previews.push(TranscriptPreview {
            session: session.clone(),
            process: process.clone(),
            rows: messages
                .into_iter()
                .map(|m| chat_row::from_message(m, false))
                .collect(),
        });
        self.warm.filled.push((session, process));
    }
}

#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
fn preference_path() -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".config")))
        .map(|dir| dir.join("patterm-shell/prefetch"))
}

#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
impl AppState {
    pub(crate) fn load_prefetch_choice(&mut self) {
        self.desktop_prefetch = match preference_path().and_then(|path| std::fs::read_to_string(path).ok()).as_deref() {
            Some("always") => 1,
            Some("never") => 2,
            _ => 0,
        };
    }

    pub(crate) fn prefetch_choice(&self) -> usize {
        self.desktop_prefetch
    }

    pub(crate) fn set_prefetch_choice(&mut self, choice: usize) {
        let Some(value) = ["auto", "always", "never"].get(choice) else { return };
        self.desktop_prefetch = choice;
        self.warm.suspend();
        if !self.can_warm() {
            self.previews.retain(|p| !self.warm.filled.iter().any(|(s, id)| s == &p.session && id == &p.process));
            self.warm.filled.clear();
        }
        if self.net.is_some() && !preference_path().is_some_and(|path| {
            path.parent().is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
                && std::fs::write(path, value).is_ok()
        }) {
            self.settings.error = Some("Couldn’t save this preference. It applies until you close the app.".into());
        }
    }

    pub(super) fn can_warm(&self) -> bool {
        match self.desktop_prefetch {
            1 => true,
            0 => reqwest::Url::parse(&self.server_url).is_ok_and(|url| {
                matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
            }),
            _ => false,
        }
    }
}
