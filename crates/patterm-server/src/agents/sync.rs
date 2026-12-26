//! Content receipts for browser subscriptions. Revisions alone do not cover
//! externally supplied approvals, held prompts or archive changes.
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::sync::{Arc, Mutex};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::{Compression, write::GzEncoder};
use patterm_protocol::agents::{AgentConversation, AgentSubscribed, ConversationSync};
use patterm_protocol::conversation::{Message, Snapshot};
use serde_json::Value;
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
/// A whole speculative read, and any one piece of tool text in it.
const PREVIEW_BYTES: usize = 256 * 1024;
const PREVIEW_OUTPUT: usize = 4096;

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

/// The end of a window for a speculative read: the rows opening the thread
/// shows first, with long tool output cut so it stays off the link.
fn preview_rows(mut rows: Vec<Message>) -> Vec<Message> {
    let mut budget = PREVIEW_BYTES;
    let mut top = 0;
    let mut start = rows.len();
    for (i, row) in rows.iter_mut().enumerate().rev() {
        if let Some(tool) = &mut row.tool {
            shorten(&mut row.text);
            for value in [&mut tool.input, &mut tool.state, &mut tool.result]
                .into_iter()
                .flatten()
            {
                shorten_value(value);
            }
        }
        let bytes = serde_json::to_vec(row).map_or(usize::MAX, |json| json.len());
        let Some(left) = budget.checked_sub(bytes) else {
            break;
        };
        budget = left;
        start = i;
        top += usize::from(row.parent_id.is_none());
        if top == TAIL {
            break;
        }
    }
    rows.split_off(start)
}

fn shorten(text: &mut String) {
    if text.len() > PREVIEW_OUTPUT {
        text.truncate(text.floor_char_boundary(PREVIEW_OUTPUT));
    }
}

fn shorten_value(value: &mut Value) {
    match value {
        Value::String(text) => shorten(text),
        Value::Array(items) => items.iter_mut().for_each(shorten_value),
        Value::Object(fields) => fields.values_mut().for_each(shorten_value),
        _ => {}
    }
}

/// The tailed window within the receipt bounds, or `None` when the client
/// should read it over HTTP instead.
fn bounded(mut conversation: AgentConversation) -> AppResult<Option<AgentConversation>> {
    tail(&mut conversation);
    let fits = conversation.snapshot.messages.len() <= MAX_ROWS
        && serde_json::to_vec(&conversation)?.len() <= MAX_BYTES;
    Ok(fits.then_some(conversation))
}

impl super::Agents {
    /// The window a paired host's receipts start from: this host's tail,
    /// with its own history cursor, uncompressed so the other host can
    /// qualify every ID before it bundles. It never wakes a sleeping agent.
    pub(crate) async fn paired_window(
        &self,
        app: &crate::app::App,
        process_id: &str,
    ) -> AppResult<Option<AgentConversation>> {
        bounded(self.conversation(app, process_id).await?)
    }

    /// A speculative look at a local agent's recent rows, such as before the
    /// user opens it. Unlike [`conversation`](Self::conversation) it counts
    /// as no use: it neither touches nor wakes the agent, takes no control,
    /// records no snapshot limits and reads no archive. A sleeping agent
    /// shows what it held when it hibernated. A window over the receipt
    /// bounds, or an agent that isn't running here, is an error.
    pub(crate) async fn preview(
        &self,
        app: &crate::app::App,
        process_id: &str,
    ) -> AppResult<AgentConversation> {
        let session_id = self.live(process_id)?;
        let subscribed = match self.hibernated_snapshot(process_id) {
            Some(asleep) => asleep,
            None => app
                .harnesses
                .snapshot(&session_id)
                .await
                .map_err(super::host_error)?,
        };
        // This read is never a subscription base, so it leaves out approvals,
        // queue data and archives.
        let source = subscribed.snapshot;
        let messages = preview_rows(source.messages);
        bounded(AgentConversation {
            process_id: process_id.to_owned(),
            epoch: subscribed.epoch,
            harness: self.harness_of(process_id).unwrap_or_default(),
            capabilities: None,
            placement: None,
            sandbox: None,
            snapshot: Snapshot {
                revision: source.revision,
                status: source.status,
                messages,
                status_detail: None,
                permissions: vec![],
                questions: vec![],
                forms: vec![],
                usage: None,
                history_cursor: None,
                tasks: vec![],
                queue: vec![],
                goal: None,
                controls: Default::default(),
                last_turn_boundary_at: None,
                mcp_failures: vec![],
                history_unavailable: None,
                auto_managed: None,
                auto_reviewing: None,
                auto_approved: vec![],
            },
        })?
        .ok_or_else(|| {
            crate::error::AppError::http(
                axum::http::StatusCode::CONFLICT,
                "This conversation is too large to preview",
            )
        })
    }

    /// [`paired_window`](Self::paired_window) bundled against the window
    /// the paired host last received, `base` being its receipt or empty.
    /// Paired hosts have their own receipts, so browsers never evict them.
    /// `None` without a window; a window the bundle can't carry goes whole,
    /// without a receipt.
    pub(crate) async fn paired_window_since(
        &self,
        app: &crate::app::App,
        process_id: &str,
        base: &str,
    ) -> AppResult<Option<(Option<AgentConversation>, Option<ConversationSync>)>> {
        let Some(window) = self.paired_window(app, process_id).await? else {
            return Ok(None);
        };
        let bundled = self
            .peer_receipts
            .bundle(window.clone(), base, false, true)?;
        Ok(Some(match bundled.sync {
            Some(sync) => (bundled.conversation, Some(sync)),
            None => (Some(window), None),
        }))
    }

    /// Bundles a paired host's window, already qualified, against this
    /// host's receipts. Qualified process IDs keep them apart from local ones.
    pub(crate) fn bundle_paired(
        &self,
        conversation: AgentConversation,
        prior: &str,
        controlling: bool,
        text_deltas: bool,
    ) -> AppResult<AgentSubscribed> {
        self.receipts
            .bundle(conversation, prior, controlling, text_deltas)
    }
}

/// A paired host's raw window as this host last rebuilt it, under the
/// receipt the owning host gave it.
#[derive(Clone, Debug)]
pub(crate) struct PeerWindow {
    pub token: String,
    pub window: Arc<AgentConversation>,
    pub bytes: usize,
}

/// How many bytes `value` encodes to, without keeping them.
fn encoded_len(value: &impl serde::Serialize) -> AppResult<usize> {
    struct Count(usize);
    impl Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value)?;
    Ok(count.0)
}

fn token_of(conversation: &AgentConversation) -> AppResult<(String, usize)> {
    let encoded = serde_json::to_vec(conversation)?;
    Ok((hex::encode(Sha256::digest(&encoded)), encoded.len()))
}

/// Rebuilds a paired host's raw window from its bundled reply and the base
/// this host holds, before any ID is qualified. A delta must rebuild to
/// exactly the window its receipt names. A whole window is returned with
/// a receipt only when this host's encoding of it hashes the same, so a
/// host on another protocol version is never sent deltas against a window
/// this host can't reproduce.
pub(crate) fn rebuild(
    base: Option<&PeerWindow>,
    compact: Option<AgentConversation>,
    sync: &ConversationSync,
) -> AppResult<(Arc<AgentConversation>, Option<PeerWindow>)> {
    let refused =
        |reason: &str| crate::error::AppError::internal(anyhow::anyhow!("paired window: {reason}"));
    if sync.bytes as usize > MAX_BYTES {
        return Err(refused("too large"));
    }
    let base = match sync.base.as_deref() {
        Some(token) => Some(
            base.filter(|base| base.token == token)
                .ok_or_else(|| refused("unknown base"))?,
        ),
        None => None,
    };
    let compact = match (&sync.gzip, compact) {
        (Some(gzip), None) => {
            if gzip.len() > MAX_BYTES * 4 / 3 + 4 {
                return Err(refused("too large"));
            }
            let compressed = STANDARD.decode(gzip).map_err(|_| refused("not base64"))?;
            let mut raw = Vec::new();
            std::io::Read::read_to_end(
                &mut std::io::Read::take(
                    flate2::read::GzDecoder::new(compressed.as_slice()),
                    MAX_BYTES as u64 + 1,
                ),
                &mut raw,
            )
            .map_err(crate::error::AppError::internal)?;
            if raw.len() > MAX_BYTES {
                return Err(refused("too large"));
            }
            Some(serde_json::from_slice(&raw)?)
        }
        (Some(_), Some(_)) => return Err(refused("two payloads")),
        (None, compact) => compact,
    };
    let Some(mut window) = compact else {
        // Unchanged: the base is the window.
        return match base {
            Some(base) if base.token == sync.token => Ok((base.window.clone(), Some(base.clone()))),
            _ => Err(refused("no payload")),
        };
    };
    let delta = !sync.reuse.is_empty() || !sync.prefixes.is_empty();
    if delta {
        let base = base.ok_or_else(|| refused("delta without base"))?;
        let old = &base.window.snapshot.messages;
        // Every copy is charged before it is made, so a reply that names
        // the same large row many times is refused before it allocates.
        let mut budget = encoded_len(&window)?;
        let mut charge = |bytes: usize| match budget.checked_add(bytes) {
            Some(total) if total <= MAX_BYTES => {
                budget = total;
                Ok(())
            }
            _ => Err(refused("too large")),
        };
        let rows = &mut window.snapshot.messages;
        if sync.prefixes.len() > rows.len() {
            return Err(refused("too many prefixes"));
        }
        let mut prefixed = std::collections::HashSet::new();
        for &[row, src] in &sync.prefixes {
            if !prefixed.insert(row) {
                return Err(refused("prefix repeated"));
            }
            let (Some(row), Some(src)) = (rows.get_mut(row as usize), old.get(src as usize)) else {
                return Err(refused("prefix out of range"));
            };
            charge(src.text.len())?;
            row.text.insert_str(0, &src.text);
        }
        for &[dest, src, count] in &sync.reuse {
            let (dest, src, count) = (dest as usize, src as usize, count as usize);
            let Some(run) = src.checked_add(count).and_then(|end| old.get(src..end)) else {
                return Err(refused("run out of range"));
            };
            if dest > rows.len() || rows.len().saturating_add(count) > MAX_ROWS {
                return Err(refused("run out of range"));
            }
            for row in run {
                charge(encoded_len(row)? + 1)?;
            }
            rows.splice(dest..dest, run.iter().cloned());
        }
    }
    let (token, bytes) = token_of(&window)?;
    let matches = token == sync.token && bytes <= MAX_BYTES;
    if delta && !matches {
        return Err(refused("rebuilt window differs"));
    }
    let window = Arc::new(window);
    let receipt = matches.then(|| PeerWindow {
        token,
        window: window.clone(),
        bytes,
    });
    Ok((window, receipt))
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
            wake_error: None,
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
    use patterm_protocol::conversation::{MessageKind, Role, Tool};
    use serde_json::json;
    use std::io::Read;

    #[test]
    fn a_preview_holds_the_rows_the_thread_opens_with() {
        let tool = |id: &str, output: usize| Message {
            tool: Some(Tool {
                result: Some(json!({ "content": [{ "text": "é".repeat(output) }] })),
                ..Tool::new("commandExecution")
            }),
            ..Message::new(id, Role::Assistant, MessageKind::Tool, "é".repeat(output))
        };
        let ids = |rows: &[Message]| rows.iter().map(|m| m.id.clone()).collect::<Vec<_>>();
        let prompt = Message::new("ask", Role::User, MessageKind::Text, "Go");
        let reply = Message::new("reply", Role::Assistant, MessageKind::Text, "Done");
        let rows = preview_rows(vec![prompt, tool("run", 100_000), reply]);
        assert_eq!(ids(&rows), ["ask", "run", "reply"]);
        assert!(serde_json::to_vec(&rows).expect("json").len() < 3 * PREVIEW_OUTPUT);

        // The same window the subscription opens with, or fewer rows when they are large.
        let many = |output| {
            (0..90)
                .map(|i| tool(&i.to_string(), output))
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&preview_rows(many(1))), ids(&many(1)[90 - TAIL..]));
        let large = preview_rows(many(2000));
        assert!(serde_json::to_vec(&large).expect("json").len() <= PREVIEW_BYTES + 100);
        assert_eq!(large.last().expect("a row").id, "89");
    }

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

    // The owning host bounds the window with its own cursor; the viewing
    // host qualifies it before its receipts see it, so tokens, reuse runs
    // and text prefixes all cover qualified rows.
    #[test]
    fn paired_windows_are_bounded_then_bundled_qualified() {
        let mut conv = thread(&(0..100).collect::<Vec<_>>());
        conv.snapshot.messages[99].text = "✓".repeat(200);
        let window = bounded(conv.clone()).expect("bounded").expect("fits");
        assert_eq!(window.snapshot.messages.len(), TAIL);
        let cursor = window.snapshot.history_cursor.clone().expect("cursor");
        assert!(cursor.starts_with(PREFIX));
        let view = crate::relay::ids::View {
            peer: "workstation".into(),
            me: "laptop".into(),
            links: Vec::new(),
        };
        let qualify = |conv: &AgentConversation| -> AgentConversation {
            serde_json::from_value(view.qualify(serde_json::to_value(conv).expect("encode")))
                .expect("qualified")
        };
        let qualified = qualify(&window);
        assert_eq!(qualified.process_id, "workstation:p");
        assert_eq!(
            qualified.snapshot.history_cursor.as_deref(),
            Some(cursor.as_str()),
            "the owning host's cursor crosses untouched"
        );
        let store = Receipts::default();
        let first = store
            .bundle(qualified.clone(), "", true, true)
            .expect("cold");
        let token = first.sync.expect("receipt").token;
        assert_eq!(
            first.conversation.expect("window").snapshot.messages.len(),
            TAIL,
            "an already bounded window is not cut again"
        );
        conv.snapshot.messages[99].text.push_str(" next");
        let next = qualify(&bounded(conv).expect("bounded").expect("fits"));
        let delta = store.bundle(next, &token, true, true).expect("delta");
        let sync = delta.sync.expect("patch");
        assert_eq!(sync.base.as_deref(), Some(token.as_str()));
        assert_eq!(sync.reuse, [[0, 0, (TAIL - 1) as u32]]);
        assert_eq!(sync.prefixes, [[0, (TAIL - 1) as u32]]);
        let delta = delta.conversation.expect("changed row");
        assert_eq!(delta.process_id, "workstation:p");
        assert_eq!(delta.snapshot.messages[0].text, " next");
        let mut huge = thread(&[1]);
        huge.snapshot.messages[0].text = "a".repeat(MAX_BYTES);
        assert!(bounded(huge).expect("bounded").is_none());
    }

    // The owning host's receipts give the viewing host only what changed;
    // the viewing host rebuilds the exact raw window, or refuses it.
    #[test]
    fn peer_window_deltas_rebuild_exactly_and_refuse_stale_bases() {
        let owner = Receipts::default();
        let mut conv = thread(&(0..60).collect::<Vec<_>>());
        for row in &mut conv.snapshot.messages {
            row.text = format!("{} {}", row.id, "transcript ✓ ".repeat(30));
        }
        let window = bounded(conv.clone()).expect("bounded").expect("fits");
        // First read: whole, with a receipt the viewer can reproduce.
        let cold = owner.bundle(window.clone(), "", false, true).expect("cold");
        let sync = cold.sync.expect("receipt");
        assert!(sync.base.is_none());
        let (rebuilt, receipt) = rebuild(None, cold.conversation, &sync).expect("whole");
        assert_eq!(rebuilt.snapshot, window.snapshot);
        let base = receipt.expect("reproducible");
        assert_eq!(base.token, sync.token);
        // Unchanged: no payload, the base is the window.
        let same = owner
            .bundle(window.clone(), &base.token, false, true)
            .expect("same");
        let ack = same.sync.expect("ack");
        assert!(same.conversation.is_none() && ack.gzip.is_none());
        let (rebuilt, _) = rebuild(Some(&base), None, &ack).expect("unchanged");
        assert_eq!(rebuilt.snapshot, window.snapshot);
        // A streamed suffix and a new row travel as a prefix and new rows.
        conv.snapshot.messages[59].text.push_str(" streamed");
        conv.snapshot.messages.push(Message::new(
            "60",
            Role::Assistant,
            MessageKind::Text,
            "new",
        ));
        let next = bounded(conv.clone()).expect("bounded").expect("fits");
        let delta = owner
            .bundle(next.clone(), &base.token, false, true)
            .expect("delta");
        let sync = delta.sync.clone().expect("patch");
        assert_eq!(sync.base.as_deref(), Some(base.token.as_str()));
        assert_eq!(sync.prefixes, [[0, (TAIL - 1) as u32]]);
        let compact = delta.conversation.clone().expect("changed rows");
        assert_eq!(compact.snapshot.messages.len(), 2);
        let (rebuilt, receipt) = rebuild(Some(&base), Some(compact.clone()), &sync).expect("delta");
        assert_eq!(rebuilt.snapshot, next.snapshot);
        assert_eq!(receipt.expect("next base").token, sync.token);
        // A base this host no longer holds, or holds differently, is refused.
        assert!(rebuild(None, Some(compact.clone()), &sync).is_err());
        let mut altered = (*base.window).clone();
        altered.snapshot.messages[5].text.push('!');
        let forged = PeerWindow {
            window: Arc::new(altered),
            ..base.clone()
        };
        assert!(rebuild(Some(&forged), Some(compact.clone()), &sync).is_err());
        let mut bad = sync.clone();
        bad.reuse = vec![[0, 0, 999]];
        assert!(rebuild(Some(&base), Some(compact.clone()), &bad).is_err());
        // Repeated references are charged before they are copied: a run
        // or prefix naming one large base row again and again is refused
        // however few rows it adds.
        let mut large = (*base.window).clone();
        large.snapshot.messages[0].text = "x".repeat(MAX_BYTES / 4);
        let large = PeerWindow {
            window: Arc::new(large),
            ..base.clone()
        };
        let mut repeated = sync.clone();
        repeated.reuse = vec![[0, 0, 1]; 5];
        assert!(rebuild(Some(&large), Some(compact.clone()), &repeated).is_err());
        let mut repeated = sync.clone();
        repeated.reuse = Vec::new();
        repeated.prefixes = vec![[0, 0], [0, 0]];
        assert!(rebuild(Some(&large), Some(compact.clone()), &repeated).is_err());
        repeated.prefixes = vec![[0, 0]; 3];
        assert!(rebuild(Some(&base), Some(compact.clone()), &repeated).is_err());
        repeated.prefixes = vec![[0, 0], [1, 0]];
        let mut two = compact.clone();
        two.snapshot.messages.push(two.snapshot.messages[0].clone());
        two.snapshot.messages[1].text = "y".repeat(MAX_BYTES / 2);
        assert!(rebuild(Some(&large), Some(two), &repeated).is_err());
        let mut overflow = sync.clone();
        overflow.reuse = vec![[0, u32::MAX, u32::MAX]];
        assert!(rebuild(Some(&base), Some(compact), &overflow).is_err());
        // A base the owning host has forgotten gets the whole window.
        let stale = owner
            .bundle(next.clone(), "forgotten", false, true)
            .expect("stale");
        let sync = stale.sync.expect("receipt");
        assert!(sync.base.is_none());
        let (rebuilt, _) = rebuild(Some(&base), stale.conversation, &sync).expect("whole");
        assert_eq!(rebuilt.snapshot, next.snapshot);
        // A host on another protocol version: the window is used, never kept.
        let mut skewed = sync.clone();
        skewed.token = "0".repeat(64);
        let whole = owner.bundle(next.clone(), "", false, true).expect("whole");
        let (rebuilt, receipt) = match whole.sync.expect("receipt").gzip {
            Some(gzip) => rebuild(
                None,
                None,
                &ConversationSync {
                    gzip: Some(gzip),
                    ..skewed
                },
            ),
            None => rebuild(None, whole.conversation, &skewed),
        }
        .expect("whole");
        assert_eq!(rebuilt.snapshot, next.snapshot);
        assert!(receipt.is_none());
        // Gzip payloads are bounded before they are inflated.
        let mut huge = sync.clone();
        huge.bytes = (MAX_BYTES + 1) as u32;
        assert!(rebuild(None, Some(next), &huge).is_err());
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
