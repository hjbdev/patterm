//! Immutable subscription bases. The live UI can edit rows, stream deltas
//! and change revision independently, so it must never be used as a base.
use std::io::Read;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::read::GzDecoder;
use patterm_protocol::agents::{AgentConversation, AgentSubscribed};

const LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Windows(Vec<(String, AgentConversation)>);

impl Windows {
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
        let prior = self
            .0
            .iter()
            .find(|(token, c)| c.process_id == process && Some(token) == sync.base.as_ref())
            .map(|(_, c)| c);
        if sync.base.is_some() && prior.is_none() {
            return None;
        }
        let mut current: AgentConversation = if let Some(data) = sync.gzip {
            let compressed = STANDARD.decode(data).ok()?;
            let mut raw = Vec::new();
            GzDecoder::new(compressed.as_slice())
                .take(LIMIT + 1)
                .read_to_end(&mut raw)
                .ok()?;
            if raw.len() as u64 > LIMIT {
                return None;
            }
            serde_json::from_slice(&raw).ok()?
        } else if let Some(c) = reply.conversation {
            c
        } else {
            return (sync.base.as_ref() == Some(&sync.token)
                && sync.reuse.is_empty()
                && sync.prefixes.is_empty())
            .then(|| prior.cloned())
            .flatten();
        };
        if current.process_id != process {
            return None;
        }
        if !sync.reuse.is_empty() || !sync.prefixes.is_empty() {
            let source = prior.filter(|c| c.epoch == current.epoch)?;
            let rows = &mut current.snapshot.messages;
            // Prefix destinations refer to the compact rows, before insertion.
            let mut last = None;
            let mut remaining = LIMIT as usize;
            for [at, from] in sync.prefixes {
                let row = rows.get_mut(at as usize)?;
                let base = source.snapshot.messages.get(from as usize)?;
                if last.is_some_and(|prev| prev >= at) || row.id != base.id {
                    return None;
                }
                remaining = remaining.checked_sub(base.text.len())?;
                row.text.insert_str(0, &base.text);
                last = Some(at);
            }
            let mut end = 0;
            for [at, from, len] in sync.reuse {
                let (at, from, len) = (at as usize, from as usize, len as usize);
                if at < end || at > rows.len() || len == 0 || rows.len().checked_add(len)? > 1024 {
                    return None;
                }
                let run = source.snapshot.messages.get(from..from.checked_add(len)?)?;
                rows.splice(at..at, run.iter().cloned());
                end = at + len;
            }
        }
        self.0.retain(|(_, c)| c.process_id != process);
        if sync.bytes <= 1024 * 1024 {
            if self.0.len() >= 4 {
                self.0.remove(0);
            }
            self.0.push((sync.token, current.clone()));
        }
        Some(current)
    }
}
