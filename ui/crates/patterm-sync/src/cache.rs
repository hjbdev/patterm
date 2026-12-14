//! A bounded, display-only preview of an Integrated conversation, for a local
//! Rune client to show while the live thread loads.
//!
//! The projection holds only plain user and assistant text. Tool calls,
//! reasoning, notices, attachments, nested subagent rows, queued prompts,
//! pending requests and controls carry state that a cache must not claim, so
//! none of them are stored. A paired host's process is stored under that
//! host's permanent id, never under the name this host shows it by.

use std::collections::HashSet;

use patterm_protocol::agents::AgentConversation;
use patterm_protocol::conversation::{Message, MessageKind, Role};
use serde::{Deserialize, Serialize};

/// The stored shape. A different version is discarded, never guessed at.
const VERSION: u32 = 1;
/// The live tail: older rows fall away beyond this many.
const MAX_ROWS: usize = 100;
/// The whole encoded string, in bytes.
const MAX_JSON: usize = 256 * 1024;
/// One encoded `[id, role, text]` row, in bytes.
const MAX_ROW: usize = 16 * 1024;
/// A message id, in bytes; the client keys rows by it.
const MAX_ID: usize = 512;
/// A stored process identity, in bytes.
const MAX_PROCESS: usize = 512;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Cache {
    v: u32,
    process: String,
    /// `[id, role, text]`, oldest first.
    rows: Vec<(String, Role, String)>,
}

/// Projects rows, newest first, into a small, display-only JSON string.
///
/// `identity` comes from [`identity`]. Rows that break a limit are skipped and
/// the oldest fall away first; `None` means nothing is worth caching.
/// Timestamps, titles and client ids are not part of the projection, and the
/// caller must leave out anything the server has not confirmed.
pub fn encode_rows<'a>(
    identity: &str,
    newest_first: impl IntoIterator<Item = (&'a str, Role, &'a str)>,
) -> Option<String> {
    if !valid_identity(identity) {
        return None;
    }
    let base = serde_json::to_string(&Cache {
        v: VERSION,
        process: identity.to_owned(),
        rows: Vec::new(),
    })
    .ok()?;
    if base.len() > MAX_JSON {
        return None;
    }
    let mut used = base.len();
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for (id, role, text) in newest_first {
        if rows.len() == MAX_ROWS {
            break;
        }
        if !matches!(role, Role::User | Role::Assistant)
            || id.is_empty()
            || id.len() > MAX_ID
            || text.is_empty()
            || text.len() > MAX_ROW
            || !seen.insert(id)
        {
            continue;
        }
        let Ok(encoded) = serde_json::to_string(&(id, role, text)) else {
            continue;
        };
        if encoded.len() > MAX_ROW {
            continue;
        }
        let cost = encoded.len() + usize::from(!rows.is_empty());
        if used + cost > MAX_JSON {
            break;
        }
        used += cost;
        rows.push((id.to_owned(), role, text.to_owned()));
    }
    if rows.is_empty() {
        return None;
    }
    rows.reverse();
    let json = serde_json::to_string(&Cache {
        v: VERSION,
        process: identity.to_owned(),
        rows,
    })
    .ok()?;
    (json.len() <= MAX_JSON).then_some(json)
}

/// Projects a local conversation; see [`encode_rows`]. Any process that is not
/// local (an empty id, or one with a `host:` prefix) is never cached here.
pub fn encode(conv: &AgentConversation) -> Option<String> {
    if !local(&conv.process_id) {
        return None;
    }
    encode_rows(
        &conv.process_id,
        conv.snapshot
            .messages
            .iter()
            .rev()
            .filter(|m| plain(m))
            .map(|m| (m.id.as_str(), m.role, m.text.as_str())),
    )
}

/// Whether a message is plain display text a preview may hold.
pub fn plain(m: &Message) -> bool {
    m.kind == MessageKind::Text
        && matches!(m.role, Role::User | Role::Assistant)
        && m.tool.is_none()
        && m.attachments.is_empty()
        && m.parent_id.is_none()
}

/// A paired host as `(permanent id, the name this host shows it by)`. The
/// name only strips qualification and may be empty for ids that are already
/// the peer's own; the id alone keys what is stored, so a renamed host keeps
/// its previews and a different host that takes the name never reads them.
pub type Peer<'a> = (&'a str, &'a str);

/// The stored identity of a process: a local id, or a paired host's permanent
/// id and that host's own id for the process. A name-qualified id is never an
/// identity on its own.
pub fn identity(peer: Option<Peer>, process: &str) -> Option<String> {
    match peer {
        None => local(process).then(|| process.to_owned()),
        Some((id, name)) => {
            let raw = unqualify(process, name)?;
            peer_id(id).then(|| format!("{id}:{raw}"))
        }
    }
}

/// The cache key for a thread, or `None` when any id is not one this client
/// may store under.
pub fn thread_key(
    peer: Option<Peer>,
    project: &str,
    session: &str,
    process: &str,
) -> Option<String> {
    match peer {
        None => [project, session, process]
            .iter()
            .all(|id| local(id))
            .then(|| serde_json::to_string(&("thread", project, session, process)).ok())
            .flatten(),
        Some((id, name)) => {
            let session = unqualify(session, name)?;
            let process = unqualify(process, name)?;
            if !peer_id(id) {
                return None;
            }
            serde_json::to_string(&("peer-thread", id, session, process)).ok()
        }
    }
}

/// `host_` and a UUID: the form a paired host's permanent id takes.
pub fn peer_id(id: &str) -> bool {
    id.strip_prefix("host_").is_some_and(|uuid| {
        uuid.len() == 36
            && uuid.char_indices().all(|(i, c)| match i {
                8 | 13 | 18 | 23 => c == '-',
                _ => c.is_ascii_hexdigit(),
            })
    })
}

/// A paired host's own id for a record this host shows as `name:id`. An empty
/// `name` means the id is already the peer's own, as a saved thread keeps it.
pub fn unqualify<'a>(id: &'a str, name: &str) -> Option<&'a str> {
    let raw = if name.is_empty() {
        id
    } else {
        // Some records keep the peer's id as it is.
        id.strip_prefix(name)
            .and_then(|rest| rest.strip_prefix(':'))
            .unwrap_or(id)
    };
    local(raw).then_some(raw)
}

fn valid_identity(identity: &str) -> bool {
    identity.len() <= MAX_PROCESS
        && match identity.split_once(':') {
            None => local(identity),
            Some((peer, raw)) => peer_id(peer) && local(raw),
        }
}

/// Restores the rows [`encode`] stored, oldest first.
///
/// `None` means the string does not match this schema and `identity`, or a
/// row breaks a limit: decode never repairs a projection it cannot trust.
pub fn decode(json: &str, identity: &str) -> Option<Vec<Message>> {
    if !valid_identity(identity) || json.len() > MAX_JSON {
        return None;
    }
    let cache: Cache = serde_json::from_str(json).ok()?;
    if cache.v != VERSION
        || cache.process != identity
        || cache.rows.is_empty()
        || cache.rows.len() > MAX_ROWS
    {
        return None;
    }
    let mut seen = HashSet::new();
    for (id, role, text) in &cache.rows {
        if !matches!(role, Role::User | Role::Assistant)
            || id.is_empty()
            || id.len() > MAX_ID
            || text.is_empty()
            || !seen.insert(id.as_str())
        {
            return None;
        }
        let encoded = serde_json::to_string(&(id, role, text)).ok()?;
        if encoded.len() > MAX_ROW {
            return None;
        }
    }
    Some(
        cache
            .rows
            .into_iter()
            .map(|(id, role, text)| Message::new(id, role, MessageKind::Text, text))
            .collect(),
    )
}

/// A process id that names a process on this host, never a paired host's.
fn local(process: &str) -> bool {
    !process.is_empty() && process.len() <= MAX_PROCESS && !process.contains(':')
}

/// Checkpoints that are not yet known to be on disk, the newest per key.
///
/// A write counts as saved only when the store confirms it under the
/// sequence number it was sent with, so a write the queue dropped, the store
/// refused or a closed socket discarded is sent again, at most
/// [`Ledger::ATTEMPTS`] times. A newer checkpoint for a key replaces any
/// older one, in flight or not, so a retry always carries the newest text and
/// an older confirmation cannot vouch for it.
#[derive(Default)]
pub struct Ledger {
    next: u64,
    pending: Vec<Pending>,
    /// Keys and hashes the store confirmed, newest last.
    saved: Vec<(String, u64)>,
}

struct Pending {
    key: String,
    json: String,
    hash: u64,
    /// The sequence number of the send awaiting confirmation.
    sent: Option<u64>,
    attempts: u8,
}

impl Ledger {
    /// Sends of one checkpoint before it is given up.
    pub const ATTEMPTS: u8 = 3;
    /// Checkpoints held at once; the oldest key gives way.
    const PENDING: usize = 4;
    const SAVED: usize = 8;

    /// Queues `json` under `key` unless that exact text is already queued, or is
    /// confirmed saved with nothing different staged since.
    pub fn stage(&mut self, key: String, json: String) -> bool {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        json.hash(&mut hasher);
        let hash = hasher.finish();
        if self.pending.iter().any(|p| p.key == key && p.hash == hash) {
            return false;
        }
        // Saved text counts only while nothing newer was staged for the key.
        if !self.pending.iter().any(|p| p.key == key)
            && self.saved.iter().any(|(k, h)| *k == key && *h == hash)
        {
            return false;
        }
        // Once different text is staged, what is on disk is no longer known: a
        // later return to the saved text (A, B, A) must be written again, even if
        // B is evicted, given up or its answer lost.
        self.saved.retain(|(k, _)| *k != key);
        self.pending.retain(|p| p.key != key);
        if self.pending.len() == Self::PENDING {
            self.pending.remove(0);
        }
        self.pending.push(Pending {
            key,
            json,
            hash,
            sent: None,
            attempts: 0,
        });
        true
    }

    /// The checkpoints to send now, oldest first, each with a fresh sequence number.
    pub fn take(&mut self) -> Vec<(u64, String, String)> {
        let mut out = Vec::new();
        for p in self.pending.iter_mut().filter(|p| p.sent.is_none()) {
            self.next += 1;
            p.sent = Some(self.next);
            p.attempts += 1;
            out.push((self.next, p.key.clone(), p.json.clone()));
        }
        out
    }

    /// Whether a checkpoint waits to be sent.
    pub fn ready(&self) -> bool {
        self.pending.iter().any(|p| p.sent.is_none())
    }

    /// The store answered the send numbered `seq`. Answers for a superseded
    /// send are ignored.
    pub fn settled(&mut self, seq: u64, ok: bool) {
        let Some(at) = self.pending.iter().position(|p| p.sent == Some(seq)) else {
            return;
        };
        if ok {
            let p = self.pending.remove(at);
            self.saved.retain(|(k, _)| *k != p.key);
            if self.saved.len() == Self::SAVED {
                self.saved.remove(0);
            }
            self.saved.push((p.key, p.hash));
        } else if self.pending[at].attempts >= Self::ATTEMPTS {
            self.pending.remove(at);
        } else {
            self.pending[at].sent = None;
        }
    }

    /// The socket that carried the sends in flight is gone, with its queue.
    pub fn lost(&mut self) {
        self.pending
            .retain(|p| p.attempts < Self::ATTEMPTS || p.sent.is_none());
        for p in &mut self.pending {
            p.sent = None;
        }
    }
}
