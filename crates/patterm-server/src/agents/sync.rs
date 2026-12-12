//! Content receipts for browser subscriptions. Revisions alone do not cover
//! externally supplied approvals, held prompts or archive changes.
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::sync::{Arc, Mutex};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::{Compression, write::GzEncoder};
use patterm_protocol::agents::{AgentConversation, AgentSubscribed, ConversationSync};
use sha2::{Digest, Sha256};

use crate::error::AppResult;
use crate::util::lock;

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_ROWS: usize = 1024;
const WINDOWS: usize = 64;

// Store only digests, never browser permissions, transcript text or commands.
#[derive(Debug)]
struct Window {
    token: String,
    process: String,
    epoch: String,
    rows: Vec<[u8; 32]>,
    // Message id digest -> position, UTF-8 length and digest. No plaintext retained.
    prefixes: HashMap<[u8; 32], (u32, usize, [u8; 32])>,
}

#[derive(Default, Debug)]
pub(super) struct Receipts(Mutex<VecDeque<Arc<Window>>>);

pub(super) const PREFIX: &str = "patterm-window:";
const TAIL: usize = 40;

fn boundary(epoch: &str, id: &str) -> String {
    let digest = Sha256::new()
        .chain_update(epoch.as_bytes())
        .chain_update([0])
        .chain_update(id.as_bytes())
        .finalize();
    format!("{PREFIX}{}", hex::encode(digest))
}

fn tail(conv: &mut AgentConversation) {
    let snapshot = &mut conv.snapshot;
    let rows = &mut snapshot.messages;
    // Never detach subagent rows from parents, or trim a pending request's context.
    if rows.len() <= TAIL
        || rows.iter().any(|r| r.parent_id.is_some())
        || !snapshot.permissions.is_empty()
        || !snapshot.questions.is_empty()
        || !snapshot.forms.is_empty()
    {
        return;
    }
    let cut = rows.len() - TAIL;
    snapshot.history_cursor = Some(boundary(&conv.epoch, &rows[cut].id));
    rows.drain(..cut);
}

/// The window may have moved during a turn. Require an exact join, then
/// hand back the original native/archive cursor for the following page.
pub(super) fn older(
    mut current: patterm_protocol::harness_host::Subscribed,
    cursor: &str,
) -> AppResult<patterm_protocol::conversation::OlderPage> {
    let rows = &mut current.snapshot.messages;
    let Some(index) = rows
        .iter()
        .position(|row| boundary(&current.epoch, &row.id) == cursor)
    else {
        return Err(crate::error::AppError::refused(
            "Conversation cursor expired",
        ));
    };
    rows.truncate(index);
    Ok(patterm_protocol::conversation::OlderPage {
        messages: current.snapshot.messages,
        cursor: current.snapshot.history_cursor,
        archived_messages: Vec::new(),
    })
}

impl Receipts {
    pub(super) fn bundle(
        &self,
        mut conversation: AgentConversation,
        prior: &str,
        controlling: bool,
        text_deltas: bool,
    ) -> AppResult<AgentSubscribed> {
        let mut reply = AgentSubscribed {
            controlling,
            conversation: None,
            sync: None,
            snapshot_error: None,
        };
        tail(&mut conversation);
        let mut encoded = serde_json::to_vec(&conversation)?;
        // Let the client use the normal compressed HTTP read for larger windows.
        if encoded.len() > MAX_BYTES || conversation.snapshot.messages.len() > MAX_ROWS {
            return Ok(reply);
        }
        let token = hex::encode(Sha256::digest(&encoded));
        let mut sync = ConversationSync {
            token: token.clone(),
            base: None,
            reuse: Vec::new(),
            prefixes: Vec::new(),
            gzip: None,
            bytes: encoded.len() as u32,
        };
        if token == prior {
            sync.base = Some(token);
            reply.sync = Some(sync);
            return Ok(reply);
        }
        let rows = &mut conversation.snapshot.messages;
        let hashes = rows
            .iter()
            .map(|row| serde_json::to_vec(row).map(|data| Sha256::digest(data).into()))
            .collect::<Result<Vec<[u8; 32]>, _>>()?;
        let current = Arc::new(Window {
            token,
            process: conversation.process_id.clone(),
            epoch: conversation.epoch.clone(),
            rows: hashes,
            prefixes: rows
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, row)| row.text.len() >= 256)
                .take(8)
                .map(|(i, row)| {
                    (
                        Sha256::digest(row.id.as_bytes()).into(),
                        (
                            i as u32,
                            row.text.len(),
                            Sha256::digest(row.text.as_bytes()).into(),
                        ),
                    )
                })
                .collect(),
        });
        let previous = {
            let mut windows = lock(&self.0);
            let previous = windows
                .iter()
                .find(|w| {
                    w.token == prior && w.process == current.process && w.epoch == current.epoch
                })
                .cloned();
            windows.retain(|w| w.token != current.token);
            if windows.len() >= WINDOWS {
                windows.pop_front();
            }
            windows.push_back(current.clone());
            previous
        };
        if let Some(previous) = previous {
            let positions: HashMap<_, _> = previous
                .rows
                .iter()
                .enumerate()
                .map(|(i, h)| (h, i as u32))
                .collect();
            for (dest, hash) in current.rows.iter().enumerate() {
                let Some(&src) = positions.get(hash) else {
                    continue;
                };
                let dest = dest as u32;
                if let Some([d, s, n]) = sync.reuse.last_mut()
                    && *d + *n == dest
                    && *s + *n == src
                {
                    *n += 1;
                } else {
                    sync.reuse.push([dest, src, 1]);
                }
            }
            if !sync.reuse.is_empty() {
                let mut hashes = current.rows.iter();
                rows.retain(|_| hashes.next().is_some_and(|h| !positions.contains_key(h)));
            }
            if text_deltas && !previous.prefixes.is_empty() {
                for (i, row) in rows.iter_mut().enumerate() {
                    let id: [u8; 32] = Sha256::digest(row.id.as_bytes()).into();
                    if let Some(&(src, len, digest)) = previous.prefixes.get(&id)
                        && let Some(prefix) = row.text.get(..len)
                        && <[u8; 32]>::from(Sha256::digest(prefix.as_bytes())) == digest
                    {
                        row.text.drain(..len);
                        sync.prefixes.push([i as u32, src]);
                    }
                }
            }
            if !sync.prefixes.is_empty() || !sync.reuse.is_empty() {
                sync.base = Some(previous.token.clone());
                encoded = serde_json::to_vec(&conversation)?;
            }
        }
        // Keep small messages cheap. Bound base64 expansion below the socket reply limit.
        if encoded.len() >= 8192 {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
            encoder
                .write_all(&encoded)
                .map_err(crate::error::AppError::internal)?;
            let compressed = encoder.finish().map_err(crate::error::AppError::internal)?;
            if compressed.len() * 4 / 3 < encoded.len() && compressed.len() < 1400 * 1024 {
                sync.gzip = Some(STANDARD.encode(compressed));
            }
        }
        if sync.gzip.is_none() {
            if encoded.len() > 1850 * 1024 {
                return Ok(reply);
            }
            reply.conversation = Some(conversation);
        }
        reply.sync = Some(sync);
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use patterm_protocol::conversation::{Message, MessageKind, Role};
    use serde_json::json;
    use std::io::Read;

    fn thread(ids: &[usize]) -> AgentConversation {
        let messages: Vec<_> = ids
            .iter()
            .map(|n| {
                Message::new(
                    n.to_string(),
                    Role::Assistant,
                    MessageKind::Text,
                    format!("message {n}"),
                )
            })
            .collect();
        serde_json::from_value(json!({"processId":"p", "epoch":"e", "harness":"codex","snapshot":{
            "revision":7,"status":"idle","messages":messages,"permissions":[],"questions":[],"forms":[],"tasks":[],"queue":[],"controls":{"selectors":[],"commands":[]}
        }})).expect("fixture")
    }

    #[test]
    fn exact_ack_and_sliding_window_preserve_unversioned_changes() {
        let store = Receipts::default();
        let initial = thread(&[1, 2, 3, 4]);
        let first = store
            .bundle(initial.clone(), "", true, false)
            .expect("cold");
        let token = first.sync.expect("receipt").token;
        let same = store
            .bundle(initial.clone(), &token, false, false)
            .expect("same");
        assert!(!same.controlling);
        assert!(same.conversation.is_none());
        assert_eq!(same.sync.expect("ack").base.as_ref(), Some(&token));
        let mut next = thread(&[2, 3, 4, 5]);
        next.snapshot.status_detail = Some("new detail".into());
        next.snapshot.messages[1].text.push_str(" streamed");
        let patch = store
            .bundle(next.clone(), &token, true, false)
            .expect("delta");
        let sync = patch.sync.expect("patch");
        assert_eq!(sync.reuse, [[0, 1, 1], [2, 3, 1]]);
        let mut actual = patch.conversation.expect("current metadata");
        assert_eq!(actual.snapshot.messages.len(), 2);
        for [dest, src, count] in sync.reuse {
            let at = dest as usize;
            actual.snapshot.messages.splice(
                at..at,
                initial.snapshot.messages[src as usize..(src + count) as usize]
                    .iter()
                    .cloned(),
            );
        }
        assert_eq!(actual.snapshot, next.snapshot);
        next.epoch = "restart".into();
        assert_eq!(
            store
                .bundle(next, &token, true, false)
                .expect("restart")
                .conversation
                .expect("full")
                .snapshot
                .messages
                .len(),
            4
        );
        let mut changed = initial.clone();
        changed.snapshot.status_detail = Some("recheck".into());
        let meta = store
            .bundle(changed, &token, true, false)
            .expect("metadata");
        let snapshot = meta.conversation.expect("metadata only").snapshot;
        assert!(snapshot.messages.is_empty());
        assert_eq!(snapshot.status_detail.as_deref(), Some("recheck"));
    }

    #[test]
    fn older_rows_join_the_tail_and_keep_the_native_cursor() {
        let mut conv = thread(&(0..100).collect::<Vec<_>>());
        conv.snapshot.history_cursor = Some("native".into());
        let original = conv.snapshot.clone();
        tail(&mut conv);
        assert_eq!(conv.snapshot.messages.len(), TAIL);
        let cursor = conv
            .snapshot
            .history_cursor
            .as_deref()
            .expect("window cursor");
        let mut subscribed = patterm_protocol::harness_host::Subscribed {
            epoch: conv.epoch,
            snapshot: original.clone(),
        };
        let mut earlier = older(subscribed.clone(), cursor).expect("earlier");
        assert_eq!(earlier.cursor.as_deref(), Some("native"));
        earlier.messages.extend(conv.snapshot.messages);
        assert_eq!(earlier.messages, original.messages);
        subscribed.epoch = "different".into();
        assert!(older(subscribed, cursor).is_err());
    }

    #[test]
    fn gzip_round_trip_and_expired_receipt() {
        let store = Receipts::default();
        let mut large = thread(&[1]);
        large.snapshot.messages[0].text = "a".repeat(9000);
        let reply = store
            .bundle(large.clone(), "", true, false)
            .expect("bundle");
        let sync = reply.sync.expect("compressed");
        let compressed = STANDARD.decode(sync.gzip.expect("gzip")).expect("base64");
        let mut raw = Vec::new();
        flate2::read::GzDecoder::new(compressed.as_slice())
            .read_to_end(&mut raw)
            .expect("inflate");
        assert_eq!(raw, serde_json::to_vec(&large).expect("encode"));
        for i in 0..WINDOWS {
            store.bundle(thread(&[i]), "", true, false).expect("fill");
        }
        let cold = store
            .bundle(thread(&[1, 2]), &sync.token, true, false)
            .expect("expired");
        assert!(cold.sync.expect("receipt").base.is_none());
        assert_eq!(cold.conversation.expect("full").snapshot.messages.len(), 2);
    }

    // ui/parity/network.mjs replays these exact server replies, so the two
    // browser decoders are tested against Rust rather than a JS imitation.
    #[test]
    fn text_prefixes_require_opt_in_and_matching_utf8_content() {
        let store = Receipts::default();
        let mut conv = thread(&[1, 2]);
        conv.snapshot.messages[1].text = "✓".repeat(200);
        let token = store
            .bundle(conv.clone(), "", true, true)
            .expect("fixture")
            .sync
            .expect("fixture")
            .token;
        conv.snapshot.messages[1].text.push_str(" next");
        let delta = store
            .bundle(conv.clone(), &token, true, true)
            .expect("fixture");
        assert_eq!(delta.sync.expect("fixture").prefixes, [[0, 1]]);
        assert_eq!(
            delta.conversation.expect("fixture").snapshot.messages[0].text,
            " next"
        );
        let legacy = store
            .bundle(conv.clone(), &token, true, false)
            .expect("fixture");
        assert_eq!(
            legacy.conversation.expect("fixture").snapshot.messages[0].text,
            conv.snapshot.messages[1].text
        );
        conv.snapshot.messages[1].text.replace_range(..3, "edit");
        assert!(
            store
                .bundle(conv, &token, true, true)
                .expect("fixture")
                .sync
                .expect("fixture")
                .prefixes
                .is_empty()
        );
    }

    #[test]
    fn browser_windows() {
        let store = Receipts::default();
        for process in ["proc_main", "proc_waiting"] {
            let mut conv = thread(&(0..200).collect::<Vec<_>>());
            conv.process_id = process.into();
            for row in &mut conv.snapshot.messages {
                row.text = format!(
                    "{process} {} {}",
                    row.id,
                    "example transcript with Unicode ✓ ".repeat(9)
                );
            }
            conv.snapshot.messages[199].text = format!("Loaded {process}");
            let cold = store.bundle(conv.clone(), "", true, false).expect("cold");
            let first = cold.sync.as_ref().expect("receipt");
            assert!(first.gzip.is_some());
            let same = store
                .bundle(conv.clone(), &first.token, true, false)
                .expect("ack");
            let old = serde_json::to_vec(&conv).expect("original");
            assert!(serde_json::to_vec(&same).expect("ack").len() < 300);
            conv.snapshot.revision += 3;
            for n in 200..203 {
                conv.snapshot.messages.push(Message::new(
                    n.to_string(),
                    Role::Assistant,
                    MessageKind::Text,
                    format!("New {process} {n}"),
                ));
            }
            let delta = store
                .bundle(conv.clone(), &first.token, true, false)
                .expect("delta");
            assert_eq!(delta.sync.as_ref().expect("sync").reuse, [[0, 3, 37]]);
            assert_eq!(
                delta
                    .conversation
                    .as_ref()
                    .expect("changed rows")
                    .snapshot
                    .messages
                    .len(),
                3
            );
            if std::env::var_os("PATTERM_NETWORK_SAMPLES").is_some() {
                let mut extended = conv.clone();
                extended.snapshot.messages[198]
                    .text
                    .push_str(" streamed fragment");
                extended.snapshot.revision += 1;
                let suffix = store
                    .bundle(extended, &first.token, true, true)
                    .expect("suffix");
                assert_eq!(suffix.sync.as_ref().expect("patch").prefixes, [[0, 38]]);
                println!(
                    "WIRE {}",
                    json!({"process":process, "cold":cold, "same":same, "delta":delta, "suffix":suffix, "full":conv, "originalBytes":old.len()})
                );
            }
        }
    }
}
