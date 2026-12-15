//! Per-tab plain text for the loading frame only. Neither storage nor read-ahead
//! supplies subscription receipts, delivery state, controls or live revisions.
use super::{
    AgentConversation, AppState, ConnState, MessageKind, Role, SessionEntry, chat_row,
    conversation::{TranscriptPreview, session_ended},
    url_encode_component, uuid,
};
use crate::net::NetCommand;
use patterm_protocol::conversation::Message;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
const key = 'patterm.rune.thread-previews.v1';
const preference = 'patterm.prefetch.conversations';
export function clearThreads() {
  try {
    sessionStorage.removeItem(key);
    sessionStorage.removeItem('patterm.thread-previews.v1');
  } catch {}
}
addEventListener('storage', e => {
  if (e.key === preference && e.newValue === 'never') clearThreads();
});
export function preferenceIndex() {
  try {
    const value = localStorage.getItem(preference);
    return value === 'always' ? 1 : value === 'never' ? 2 : 0;
  } catch { return 2; }
}
export function setPreference(index) {
  try { localStorage.setItem(preference, ['auto', 'always', 'never'][index]); } catch {}
}
export function allowed(intent) {
  try {
    const mode = localStorage.getItem(preference);
    if (mode === 'never') { clearThreads(); return false; }
    if (!intent) return true;
    if (document.hidden) return false;
    if (mode === 'always') return true;
    const c = navigator.connection;
    return !c?.saveData && !['2g','slow-2g'].includes(c?.effectiveType)
      && c?.type !== 'cellular' && !(c?.rtt > 100) && !matchMedia('(pointer: coarse)').matches;
  } catch { return false; }
}
function entries() {
  const now = Date.now();
  const data = JSON.parse(sessionStorage.getItem(key) || '[]');
  const recent = data.filter(e => typeof e?.rows === 'string' && e.rows.length <= 16384
    && Number.isFinite(e.at) && e.at <= now && now - e.at < 600000).slice(0,4);
  if (recent.length !== data.length) sessionStorage.setItem(key,JSON.stringify(recent));
  return recent;
}
export function lookup(id) {
  try { return entries().find(e => e.id === id)?.rows; } catch { clearThreads(); }
}
export function save(id,rows) {
  try {
    const list = entries().filter(e => e.id !== id);
    if (rows !== '[]') list.unshift({id,rows,at:Date.now()});
    sessionStorage.setItem(key,JSON.stringify(list.slice(0,4)));
  } catch { clearThreads(); }
}
"#)]
extern "C" {
    #[wasm_bindgen(js_name=preferenceIndex)]
    fn preference_index() -> usize;
    #[wasm_bindgen(js_name=setPreference)]
    fn set_preference(index: usize);
    fn allowed(intent: bool) -> bool;
    fn lookup(id: &str) -> Option<String>;
    fn save(id: &str, rows: &str);
    #[wasm_bindgen(js_name=clearThreads)]
    fn clear_threads();
}

#[derive(Default)]
pub(super) struct Intent {
    pending: Option<(String, f64)>,
    reading: Option<(String, String, String)>,
}

fn key(s: &SessionEntry) -> String {
    format!("{}:{}:{}", s.project_id, s.id, s.process_id)
}

fn eligible(s: &SessionEntry) -> bool {
    s.host.is_none()
        && !s.process_id.is_empty()
        && !s.process_id.contains(':')
        && !session_ended(&s.status)
}

fn store(s: &SessionEntry, conv: &AgentConversation) {
    let mut rows = Vec::new();
    let mut remaining = 16382usize;
    for m in conv.snapshot.messages.iter().rev().take(12) {
        if m.kind != MessageKind::Text
            || !matches!(m.role, Role::User | Role::Assistant)
            || m.tool.is_some()
            || !m.attachments.is_empty()
            || m.parent_id.is_some()
            || m.id.len() > 512
            || m.text.is_empty()
            || m.text.len() > 16384
            // Its upload's path stays out of browser storage.
            || super::video_notes::take(&m.text, &mut Vec::new()).is_some()
        {
            continue;
        }
        let row = (&m.id, m.role, &m.text);
        let Ok(encoded) = serde_json::to_string(&row) else {
            continue;
        };
        let Some(left) = remaining.checked_sub(encoded.len() + 1) else {
            break;
        };
        remaining = left;
        rows.push(encoded);
    }
    rows.reverse();
    save(&key(s), &format!("[{}]", rows.join(",")));
}

impl AppState {
    pub(super) fn can_warm(&self) -> bool {
        allowed(true) && self.intent.reading.is_none() && self.intent.pending.is_none()
    }

    pub(crate) fn prefetch_choice(&self) -> usize {
        preference_index()
    }

    pub(crate) fn set_prefetch_choice(&mut self, index: usize) {
        set_preference(index);
        if index == 2 {
            self.clear_tab_previews();
            self.previews.clear();
        }
    }

    pub(super) fn clear_tab_previews(&mut self) {
        self.intent = Intent::default();
        clear_threads();
    }

    pub(super) fn save_current_preview(&self, conv: &AgentConversation) {
        if let Some(s) = self.active_session()
            && eligible(s)
            && s.process_id == conv.process_id
            && allowed(false)
        {
            store(s, conv);
        }
    }

    pub(super) fn restore_tab_preview(&mut self, process: &str) {
        // An authoritative subscription supersedes read-ahead, even if the
        // user leaves the thread again before the HTTP response arrives.
        if self
            .intent
            .reading
            .as_ref()
            .is_some_and(|(_, _, id)| id == process)
        {
            self.intent.reading = None;
        }
        self.intent.pending = None;
        let Some(s) = self.active_session() else {
            return;
        };
        if !eligible(s)
            || s.process_id != process
            || self
                .previews
                .iter()
                .any(|p| p.session == s.id && p.process == process)
            || !allowed(false)
        {
            return;
        }
        let Some(raw) = lookup(&key(s)) else { return };
        let Ok(text) = serde_json::from_str::<Vec<(String, Role, String)>>(&raw) else {
            return;
        };
        let rows = text
            .into_iter()
            .take(12)
            .filter(|(id, role, _)| id.len() <= 512 && matches!(role, Role::User | Role::Assistant))
            .map(|(id, role, text)| {
                chat_row::from_message(Message::new(id, role, MessageKind::Text, text), false)
            })
            .collect();
        let preview = TranscriptPreview {
            session: s.id.clone(),
            process: process.into(),
            rows,
        };
        if self.previews.len() >= 4 {
            self.previews.remove(0);
        }
        self.previews.push(preview);
    }

    pub(crate) fn thread_intent(&mut self, id: &str, inside: bool, tx: &mut rune::Tx) {
        if inside && self.conn == ConnState::Live && self.selected_session_id.as_deref() != Some(id)
        {
            self.intent.pending = Some((id.into(), js_sys::Date::now() + 100.));
            tx.wake_after(std::time::Duration::from_millis(100));
        } else if self
            .intent
            .pending
            .as_ref()
            .is_some_and(|(sid, _)| sid == id)
        {
            self.intent.pending = None;
        }
    }

    pub(super) fn poll_intent(&mut self, tx: &mut rune::Tx) {
        let Some((id, due)) = self.intent.pending.as_ref() else {
            return;
        };
        let left = due - js_sys::Date::now();
        if left > 0. {
            tx.wake_after(std::time::Duration::from_millis(
                left.min(100.).ceil() as u64
            ));
            return;
        }
        let s = self.sessions.iter().find(|s| s.id == *id);
        self.intent.pending = None;
        let (Some(s), Some(net)) = (s, &self.net) else {
            return;
        };
        if self.conn != ConnState::Live
            || !eligible(s)
            || self.selected_session_id.as_ref() == Some(&s.id)
            || self.intent.reading.is_some()
            || self.previews.iter().any(|p| p.process == s.process_id)
            || !allowed(true)
            || lookup(&key(s)).is_some()
        {
            return;
        }
        let request = format!("preview:{}", uuid::new_v4());
        self.intent.reading = Some((request.clone(), s.id.clone(), s.process_id.clone()));
        net.send(NetCommand::HttpGet {
            id: request,
            path: format!(
                "/api/agents/{}/preview",
                url_encode_component(&s.process_id)
            ),
        });
    }

    pub(super) fn complete_intent(&mut self, id: &str, value: Option<serde_json::Value>) {
        if self
            .intent
            .reading
            .as_ref()
            .is_none_or(|(request, _, _)| request != id)
        {
            return;
        }
        let Some((_, session, process)) = self.intent.reading.take() else {
            return;
        };
        if self.conn != ConnState::Live
            || self.selected_session_id.as_ref() == Some(&session)
            || self.previews.iter().any(|p| p.process == process)
            || !allowed(true)
        {
            return;
        }
        if let Some(s) = self
            .sessions
            .iter()
            .find(|s| s.id == session && s.process_id == process && eligible(s))
            && let Some(conv) =
                value.and_then(|v| serde_json::from_value::<AgentConversation>(v).ok())
            && conv.process_id == process
        {
            store(s, &conv);
        }
    }
}
