//! Immutable subscription bases. The live UI can edit rows, stream deltas
//! and change revision independently, so it must never be used as a base.
//!
//! A reply is rebuilt into a fresh conversation and only then cached, so a
//! malformed reply leaves every held base as it was.
use std::io::Read;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::read::GzDecoder;
use patterm_protocol::agents::{AgentConversation, AgentSubscribed, ConversationSync};

/// Largest conversation, in text bytes, a reply may rebuild.
const LIMIT: u64 = 4 * 1024 * 1024;
/// Largest conversation kept as a base for the next subscription.
const CACHE_BYTES: u32 = 1024 * 1024;
/// Bases held at once, oldest evicted first.
const CACHE_LEN: usize = 4;
/// Most rows a rebuilt conversation may hold.
const MAX_ROWS: usize = 1024;

#[derive(Default)]
pub struct Windows(Vec<(String, AgentConversation)>);

impl Windows {
    /// The base token to offer when subscribing to `process`, or empty for none.
    pub fn token(&self, process: &str) -> &str {
        self.0
            .iter()
            .find(|(_, c)| c.process_id == process)
            .map_or("", |(token, _)| token)
    }

    /// Missing, malformed and evicted bases all use the ordinary HTTP read.
    pub fn restore(&mut self, process: &str, reply: AgentSubscribed) -> Option<AgentConversation> {
        let Some(sync) = reply.sync else {
            return reply.conversation.filter(|c| c.process_id == process);
        };
        if u64::from(sync.bytes) > LIMIT || sync.token.is_empty() {
            return None;
        }
        let prior = match sync.base.as_ref() {
            Some(base) => Some(
                self.0
                    .iter()
                    .find(|(token, c)| c.process_id == process && token == base)
                    .map(|(_, c)| c)?,
            ),
            None => None,
        };
        let current = match (sync.gzip.as_deref(), reply.conversation) {
            (Some(data), _) => Some(inflate(data)?),
            (None, Some(c)) => Some(c),
            (None, None) => None,
        };
        let Some(mut current) = current else {
            // Unchanged since the base: the server sent the base's own token back.
            let unchanged = sync.base.as_ref() == Some(&sync.token)
                && sync.reuse.is_empty()
                && sync.prefixes.is_empty();
            return unchanged.then(|| prior.cloned()).flatten();
        };
        if current.process_id != process {
            return None;
        }
        if !sync.reuse.is_empty() || !sync.prefixes.is_empty() {
            let source = prior.filter(|c| c.epoch == current.epoch)?;
            splice(&mut current, source, &sync)?;
        }
        self.0.retain(|(_, c)| c.process_id != process);
        if sync.bytes <= CACHE_BYTES {
            if self.0.len() >= CACHE_LEN {
                self.0.remove(0);
            }
            self.0.push((sync.token, current.clone()));
        }
        Some(current)
    }
}

fn inflate(data: &str) -> Option<AgentConversation> {
    let compressed = STANDARD.decode(data).ok()?;
    let mut raw = Vec::new();
    GzDecoder::new(compressed.as_slice())
        .take(LIMIT + 1)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() as u64 > LIMIT {
        return None;
    }
    serde_json::from_slice(&raw).ok()
}

/// Rebuild the compact rows from the base. Every copied byte counts against `LIMIT`, so
/// a reply cannot amplify one large base row into an unbounded conversation.
fn splice(
    current: &mut AgentConversation,
    source: &AgentConversation,
    sync: &ConversationSync,
) -> Option<()> {
    let base = &source.snapshot.messages;
    let rows = &mut current.snapshot.messages;
    let mut remaining = usize::try_from(LIMIT).ok()?;
    // Prefix destinations refer to the compact rows, before insertion.
    let mut last = None;
    for &[at, from] in &sync.prefixes {
        let row = rows.get_mut(at as usize)?;
        let prefix = base.get(from as usize)?;
        if last.is_some_and(|prev| prev >= at) || row.id != prefix.id {
            return None;
        }
        remaining = remaining.checked_sub(prefix.text.len())?;
        row.text.insert_str(0, &prefix.text);
        last = Some(at);
    }
    let mut end = 0;
    for &[at, from, len] in &sync.reuse {
        let (at, from, len) = (at as usize, from as usize, len as usize);
        if at < end || at > rows.len() || len == 0 || rows.len().checked_add(len)? > MAX_ROWS {
            return None;
        }
        let run = base.get(from..from.checked_add(len)?)?;
        for row in run {
            remaining = remaining.checked_sub(row.text.len())?;
        }
        rows.splice(at..at, run.iter().cloned());
        end = at + len;
    }
    Some(())
}
