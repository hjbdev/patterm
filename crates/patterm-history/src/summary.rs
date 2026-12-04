//! Summary prose reads: which conversation a native thread names, how a new
//! cursor is seeded, and the bounded next page of prose. All reads happen in
//! one snapshot, so a source, its hashes and its text agree.

use std::sync::Arc;

use sqlx::{Sqlite, Transaction};

use crate::redact::Redactor;
use crate::sources::sha256_hex;
use crate::{Reader, Result};

/// The largest slice of rows a page reads, however small each row is.
const PAGE_ROWS: usize = 64;
/// A thread already larger than this starts at a bounded recent tail.
const SEED_THREAD_BYTES: i64 = 32 * 1024;
/// The tail a large thread starts from, and its byte budget.
const SEED_TAIL_ROWS: i64 = 64;
const SEED_TAIL_BYTES: i64 = 6 * 1024;

/// The thread's own identity, not a process's. A known native identity wins;
/// a session link is used only when exactly one conversation claims it.
pub struct SummaryIdentity<'a> {
    pub project_id: &'a str,
    pub provider: &'a str,
    pub session_id: &'a str,
    pub resume_id: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct SummarySource {
    pub conversation_id: String,
    pub provider: String,
    pub native_id: String,
    pub revision: i64,
    pub message_count: i64,
    pub total_bytes: i64,
}

#[derive(Debug, Clone)]
pub struct SummaryCursor {
    pub position: i64,
    pub byte_offset: i64,
    pub prefix_hash: String,
    pub message_hash: String,
}

#[derive(Debug, Clone)]
pub struct SummarySeed {
    pub position: i64,
    pub byte_offset: i64,
    pub prefix_hash: String,
    pub message_hash: String,
    pub origin: &'static str,
}

#[derive(Debug, Clone)]
pub struct SummaryPage {
    pub text: String,
    pub cursor: SummaryCursor,
}

struct SummaryProseRow {
    label: String,
    text_bytes: i64,
    message_hash: String,
    prefix_hash: String,
    text: String,
}

/// One history transaction, shared by all reads for a batch.
pub struct SummarySnapshot {
    tx: Transaction<'static, Sqlite>,
    redactor: Arc<Redactor>,
}

impl Reader {
    pub async fn summary_snapshot(&self) -> Result<SummarySnapshot> {
        Ok(SummarySnapshot {
            tx: self.pool.begin().await?,
            redactor: self.redactor(),
        })
    }
}

impl SummarySnapshot {
    /// The one conversation this thread unambiguously names, with a complete
    /// prose projection. A conflicting native identity is never a fallback,
    /// and an ambiguous session-only link is not evidence to spend usage.
    pub async fn source(
        &mut self,
        identity: &SummaryIdentity<'_>,
    ) -> Result<Option<SummarySource>> {
        const RESUME: &str = "select c.id, c.provider, coalesce(c.provider_conversation_id, c.id),
              p.revision, p.message_count, p.total_bytes
            from conversations c join summary_prose_sources p on p.conversation_id = c.id
            where c.project_id = ? and c.provider = ? and c.provider_conversation_id = ?
              and p.message_count = (select count(*) from summary_prose where conversation_id = c.id)
            order by c.imported_at desc limit 2";
        const SESSION: &str = "select c.id, c.provider, coalesce(c.provider_conversation_id, c.id),
              p.revision, p.message_count, p.total_bytes
            from conversations c join summary_prose_sources p on p.conversation_id = c.id
            where c.project_id = ? and c.provider = ? and c.session_id = ?
              and 1 = (select count(*) from conversations sibling
                where sibling.project_id = c.project_id and sibling.provider = c.provider
                  and sibling.session_id = c.session_id)
              and p.message_count = (select count(*) from summary_prose where conversation_id = c.id)
            order by c.imported_at desc limit 2";
        let rows: Vec<(String, String, String, i64, i64, i64)> =
            if let Some(resume) = identity.resume_id {
                sqlx::query_as(RESUME)
                    .bind(identity.project_id)
                    .bind(identity.provider)
                    .bind(resume)
                    .fetch_all(&mut *self.tx)
                    .await?
            } else {
                sqlx::query_as(SESSION)
                    .bind(identity.project_id)
                    .bind(identity.provider)
                    .bind(identity.session_id)
                    .fetch_all(&mut *self.tx)
                    .await?
            };
        let [row] = rows.as_slice() else {
            return Ok(None);
        };
        Ok(Some(SummarySource {
            conversation_id: row.0.clone(),
            provider: row.1.clone(),
            native_id: row.2.clone(),
            revision: row.3,
            message_count: row.4,
            total_bytes: row.5,
        }))
    }

    /// Where a new cursor starts. A large existing thread gets a bounded
    /// recent tail and keeps a partial origin; a small one starts at zero.
    pub async fn seed(&mut self, source: &SummarySource) -> Result<SummarySeed> {
        let large = source.total_bytes > SEED_THREAD_BYTES;
        let mut position = 0;
        let mut byte_offset = 0;
        let mut message_hash = String::new();
        if large {
            let tail: Vec<(i64, i64)> = sqlx::query_as(
                "select position, text_bytes from summary_prose
                 where conversation_id = ? order by position desc limit ?",
            )
            .bind(&source.conversation_id)
            .bind(SEED_TAIL_ROWS)
            .fetch_all(&mut *self.tx)
            .await?;
            let mut bytes = 0;
            position = source.message_count;
            for (at, size) in tail {
                if bytes != 0 && bytes + size > SEED_TAIL_BYTES {
                    break;
                }
                position = at;
                bytes += size;
            }
            if let Some(bytes) = self
                .projected_bytes(&source.conversation_id, position)
                .await?
                && bytes > SEED_TAIL_BYTES
            {
                let row = self
                    .row(&source.conversation_id, position)
                    .await?
                    .ok_or_else(|| {
                        crate::Error::Verification(
                            "summary prose does not match its stored projection".into(),
                        )
                    })?;
                let normalized = self.normalized(&row).ok_or_else(|| {
                    crate::Error::Verification(
                        "summary prose does not match its stored projection".into(),
                    )
                })?;
                let end = normalized.len();
                byte_offset = normalized.ceil_char_boundary(end - SEED_TAIL_BYTES as usize);
                message_hash = row.message_hash;
            }
        }
        let prefix_hash = if position > 0 {
            self.hash_row(&source.conversation_id, position - 1)
                .await?
                .map_or_else(String::new, |(prefix, _)| prefix)
        } else {
            String::new()
        };
        Ok(SummarySeed {
            position,
            byte_offset: byte_offset as i64,
            prefix_hash,
            message_hash,
            origin: if large { "partial" } else { "beginning" },
        })
    }

    /// The first user prose, the owner's original goal. None when its stored
    /// projection no longer matches the message, so a stale row cannot carry
    /// unredacted text into a prompt.
    pub async fn first_user_text(&mut self, conversation_id: &str) -> Result<Option<String>> {
        let row: Option<(String, i64, String, String, String)> = sqlx::query_as(
            "select p.label, p.text_bytes, p.message_hash, p.prefix_hash,
              history_text(m.text, m.dict_id)
             from summary_prose p join conversation_messages m on m.id = p.message_id
             where p.conversation_id = ? and p.label = 'User'
             order by p.position limit 1",
        )
        .bind(conversation_id)
        .fetch_optional(&mut *self.tx)
        .await?;
        let row = row.map(
            |(label, text_bytes, message_hash, prefix_hash, text)| SummaryProseRow {
                label,
                text_bytes,
                message_hash,
                prefix_hash,
                text,
            },
        );
        Ok(row.and_then(|row| self.normalized(&row)))
    }

    /// Whether the cursor still names an unchanged prefix. A changed message
    /// at or before it invalidates the cursor.
    pub async fn valid(&mut self, source: &SummarySource, cursor: &SummaryCursor) -> Result<bool> {
        if cursor.position > source.message_count {
            return Ok(false);
        }
        if cursor.position > 0
            && self
                .hash_row(&source.conversation_id, cursor.position - 1)
                .await?
                .is_none_or(|(prefix, _)| prefix != cursor.prefix_hash)
        {
            return Ok(false);
        }
        if cursor.byte_offset != 0
            && self
                .hash_row(&source.conversation_id, cursor.position)
                .await?
                .is_none_or(|(_, message)| message != cursor.message_hash)
        {
            return Ok(false);
        }
        Ok(true)
    }

    /// The next bounded page of prose, ending at `end`. Each row's text is
    /// checked against its stored hash before it is sent; a mismatch abandons
    /// the page instead of summarising changed history.
    pub async fn page(
        &mut self,
        source: &SummarySource,
        start: &SummaryCursor,
        end: i64,
        budget: i64,
    ) -> Result<Option<SummaryPage>> {
        let mut position = start.position;
        let mut byte_offset = start.byte_offset;
        let mut prefix_hash = start.prefix_hash.clone();
        let mut message_hash = start.message_hash.clone();
        let mut text = String::new();
        let mut read = 0;
        while position < end && read < PAGE_ROWS {
            read += 1;
            let Some(row) = self.row(&source.conversation_id, position).await? else {
                return Ok(None);
            };
            let Some(normalized) = self.normalized(&row) else {
                return Ok(None);
            };
            let Some(body) = normalized.get(byte_offset as usize..) else {
                return Ok(None);
            };
            let label = format!(
                "{}{}{}: ",
                if text.is_empty() { "" } else { "\n\n" },
                row.label,
                if byte_offset != 0 { " (continued)" } else { "" }
            );
            let remaining = budget - json_len(&format!("{text}{label}")) + 2;
            if remaining < 32 {
                break;
            }
            let mut low = 0;
            let mut high = body.len();
            while low < high {
                let middle = (low + high).div_ceil(2);
                if json_len(head_utf8(body, middle)) - 2 <= remaining {
                    low = middle;
                } else {
                    high = middle - 1;
                }
            }
            let part = head_utf8(body, low);
            if part.is_empty() {
                break;
            }
            text.push_str(&label);
            text.push_str(part);
            byte_offset += part.len() as i64;
            message_hash.clone_from(&row.message_hash);
            if byte_offset < row.text_bytes {
                break;
            }
            position += 1;
            byte_offset = 0;
            prefix_hash.clone_from(&row.prefix_hash);
            message_hash.clear();
        }
        if text.is_empty() {
            return Ok(None);
        }
        Ok(Some(SummaryPage {
            text,
            cursor: SummaryCursor {
                position,
                byte_offset,
                prefix_hash,
                message_hash,
            },
        }))
    }

    async fn projected_bytes(
        &mut self,
        conversation_id: &str,
        position: i64,
    ) -> Result<Option<i64>> {
        Ok(sqlx::query_scalar(
            "select text_bytes from summary_prose
             where conversation_id = ? and position = ?",
        )
        .bind(conversation_id)
        .bind(position)
        .fetch_optional(&mut *self.tx)
        .await?)
    }

    /// The stored prose as publication would have written it, or none when
    /// the message, its hash and its byte count no longer agree.
    fn normalized(&self, row: &SummaryProseRow) -> Option<String> {
        let text = crate::prose::text(&self.redactor, &row.text);
        (text.len() as i64 == row.text_bytes
            && sha256_hex(format!("{}\n{text}", row.label).as_bytes()) == row.message_hash)
            .then_some(text)
    }

    async fn row(
        &mut self,
        conversation_id: &str,
        position: i64,
    ) -> Result<Option<SummaryProseRow>> {
        let row: Option<(String, i64, String, String, String)> = sqlx::query_as(
            "select p.label, p.text_bytes, p.message_hash, p.prefix_hash,
              history_text(m.text, m.dict_id)
             from summary_prose p join conversation_messages m on m.id = p.message_id
             where p.conversation_id = ? and p.position = ?",
        )
        .bind(conversation_id)
        .bind(position)
        .fetch_optional(&mut *self.tx)
        .await?;
        Ok(row.map(
            |(label, text_bytes, message_hash, prefix_hash, text)| SummaryProseRow {
                label,
                text_bytes,
                message_hash,
                prefix_hash,
                text,
            },
        ))
    }

    async fn hash_row(
        &mut self,
        conversation_id: &str,
        position: i64,
    ) -> Result<Option<(String, String)>> {
        Ok(sqlx::query_as(
            "select prefix_hash, message_hash from summary_prose
             where conversation_id = ? and position = ?",
        )
        .bind(conversation_id)
        .bind(position)
        .fetch_optional(&mut *self.tx)
        .await?)
    }
}

/// A UTF-8 boundary at or below `max` bytes.
fn head_utf8(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    &text[..text.floor_char_boundary(max)]
}

/// Bytes of the JSON string encoding, as the consumer's context budget counts.
fn json_len(text: &str) -> i64 {
    serde_json::to_string(text).map_or(i64::MAX, |json| json.len() as i64)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "contract fixtures must succeed")]
mod tests {
    use std::path::PathBuf;

    use crate::sources::sha256_hex;
    use crate::{History, NewConversation, NewMessage, Options};

    use super::*;

    const BUDGET: i64 = 8 * 1024;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "patterm-summary-history-{name}-{}",
                uuid::Uuid::new_v4()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn database(scratch: &Scratch) -> History {
        History::open(&scratch.0.join("history.db"), Options::default())
            .await
            .unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    async fn conversation(
        history: &History,
        id: &str,
        session: &str,
        native: Option<&str>,
        imported_at: &str,
        messages: &[(&str, &str)],
    ) {
        history
            .writer()
            .upsert_conversation(&NewConversation {
                id: id.to_owned(),
                provider: "claude".into(),
                provider_conversation_id: native.map(str::to_owned),
                project_id: Some("project".into()),
                session_id: Some(session.into()),
                process_id: None,
                worktree_id: None,
                source_file_id: None,
                title: None,
                cwd: None,
                provider_version: None,
                started_at: None,
                updated_at: None,
                ended_at: None,
                status: "active".into(),
                link_confidence: None,
                link_reason: None,
                metadata: "{}".into(),
                created_at: "now".into(),
                imported_at: imported_at.into(),
            })
            .await
            .unwrap();
        let rows: Vec<NewMessage> = messages
            .iter()
            .enumerate()
            .map(|(seq, (role, text))| NewMessage {
                id: format!("{id}-{seq}"),
                seq: seq as i64,
                role: (*role).into(),
                kind: "message".into(),
                text: (*text).into(),
                metadata: "{}".into(),
                created_at: "now".into(),
                ..NewMessage::default()
            })
            .collect();
        history.writer().replace_messages(id, &rows).await.unwrap();
    }

    async fn publish(history: &History, id: &str, rows: &[(&str, &str)]) {
        let mut prefix = String::new();
        let mut bytes = 0;
        let pool = &history.writer().pool;
        for (position, (label, text)) in rows.iter().enumerate() {
            let hash = sha256_hex(format!("{label}\n{text}").as_bytes());
            prefix = sha256_hex(format!("{prefix}\n{hash}").as_bytes());
            bytes += text.len() as i64;
            sqlx::query("insert into summary_prose values (?, ?, ?, ?, ?, ?, ?)")
                .bind(id)
                .bind(position as i64)
                .bind(format!("{id}-{position}"))
                .bind(*label)
                .bind(text.len() as i64)
                .bind(&hash)
                .bind(&prefix)
                .execute(pool)
                .await
                .unwrap();
        }
        sqlx::query("insert into summary_prose_sources values (?, 1, ?, ?, ?)")
            .bind(id)
            .bind(rows.len() as i64)
            .bind(bytes)
            .bind(&prefix)
            .execute(pool)
            .await
            .unwrap();
    }

    fn source(conversation_id: &str, message_count: i64, total_bytes: i64) -> SummarySource {
        SummarySource {
            conversation_id: conversation_id.into(),
            provider: "claude".into(),
            native_id: conversation_id.into(),
            revision: 1,
            message_count,
            total_bytes,
        }
    }

    fn identity<'a>(session: &'a str, resume: Option<&'a str>) -> SummaryIdentity<'a> {
        SummaryIdentity {
            project_id: "project",
            provider: "claude",
            session_id: session,
            resume_id: resume,
        }
    }

    #[tokio::test]
    async fn native_identity_wins_and_ambiguous_sessions_are_refused() {
        let scratch = Scratch::new("identity");
        let history = database(&scratch).await;
        conversation(
            &history,
            "native",
            "s1",
            Some("native-1"),
            "2024-01-01",
            &[("user", "one")],
        )
        .await;
        publish(&history, "native", &[("User", "one")]).await;
        conversation(
            &history,
            "collision",
            "s1",
            Some("native-2"),
            "2024-01-02",
            &[("user", "two")],
        )
        .await;
        publish(&history, "collision", &[("User", "two")]).await;
        conversation(
            &history,
            "other",
            "s2",
            Some("native-3"),
            "2024-01-03",
            &[("user", "three")],
        )
        .await;
        publish(&history, "other", &[("User", "three")]).await;

        let mut snapshot = history.reader().summary_snapshot().await.unwrap();
        assert_eq!(
            snapshot
                .source(&identity("s1", Some("native-1")))
                .await
                .unwrap()
                .unwrap()
                .conversation_id,
            "native"
        );
        assert!(
            snapshot
                .source(&identity("s1", Some("missing")))
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            snapshot
                .source(&identity("s1", None))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            snapshot
                .source(&identity("s2", None))
                .await
                .unwrap()
                .unwrap()
                .conversation_id,
            "other"
        );

        // Omitting the collision's source row is not enough: the sibling still
        // claims the session, so the link stays ambiguous.
        sqlx::query("delete from summary_prose_sources where conversation_id = 'collision'")
            .execute(&history.writer().pool)
            .await
            .unwrap();
        assert!(
            history
                .reader()
                .summary_snapshot()
                .await
                .unwrap()
                .source(&identity("s1", None))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn large_threads_seed_a_bounded_tail_at_a_utf8_boundary() {
        let scratch = Scratch::new("seed");
        let history = database(&scratch).await;
        let small = "Synthetic short thread.";
        conversation(
            &history,
            "small",
            "s1",
            Some("native-small"),
            "2024-01-01",
            &[("user", small)],
        )
        .await;
        publish(&history, "small", &[("User", small)]).await;

        let large = format!("{}abc", "🙂".repeat(10_000));
        conversation(
            &history,
            "large",
            "s2",
            Some("native-large"),
            "2024-01-02",
            &[("user", &large)],
        )
        .await;
        publish(&history, "large", &[("User", &large)]).await;

        let mut snapshot = history.reader().summary_snapshot().await.unwrap();
        let seeded = snapshot
            .seed(&source("small", 1, small.len() as i64))
            .await
            .unwrap();
        assert_eq!(
            (seeded.position, seeded.byte_offset, seeded.origin),
            (0, 0, "beginning")
        );
        assert!(seeded.prefix_hash.is_empty() && seeded.message_hash.is_empty());

        let seeded = snapshot
            .seed(&source("large", 1, large.len() as i64))
            .await
            .unwrap();
        assert_eq!((seeded.position, seeded.origin), (0, "partial"));
        assert!(seeded.byte_offset > 0 && seeded.byte_offset < large.len() as i64);
        assert!(large.is_char_boundary(seeded.byte_offset as usize));
        assert!(!seeded.message_hash.is_empty());
    }

    #[tokio::test]
    async fn pages_stop_at_64_rows_and_the_json_budget() {
        let scratch = Scratch::new("pages");
        let history = database(&scratch).await;
        let rows: Vec<(String, String)> = (0..70)
            .map(|index| {
                (
                    if index % 2 == 0 { "User" } else { "Assistant" }.to_owned(),
                    format!("Synthetic message {index} with enough prose to be sent."),
                )
            })
            .collect();
        let borrowed: Vec<(&str, &str)> = rows
            .iter()
            .map(|(label, text)| (label.as_str(), text.as_str()))
            .collect();
        let messages: Vec<(&str, &str)> = rows
            .iter()
            .map(|(label, text)| {
                (
                    if label == "User" { "user" } else { "assistant" },
                    text.as_str(),
                )
            })
            .collect();
        conversation(
            &history,
            "many",
            "s1",
            Some("native-many"),
            "2024-01-01",
            &messages,
        )
        .await;
        publish(&history, "many", &borrowed).await;

        let source = source(
            "many",
            70,
            rows.iter().map(|(_, text)| text.len() as i64).sum(),
        );
        let mut cursor = SummaryCursor {
            position: 0,
            byte_offset: 0,
            prefix_hash: String::new(),
            message_hash: String::new(),
        };
        let mut snapshot = history.reader().summary_snapshot().await.unwrap();
        let page = snapshot
            .page(&source, &cursor, 70, BUDGET)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(page.cursor.position, 64);
        assert!(page.text.contains("Synthetic message 0 "));
        assert!(!page.text.contains("Synthetic message 64 "));

        cursor = page.cursor;
        let page = snapshot
            .page(&source, &cursor, 70, BUDGET)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(page.cursor.position, 70);
        assert!(page.text.contains("Synthetic message 69 "));
    }

    #[tokio::test]
    async fn long_messages_split_without_breaking_utf8_or_the_budget() {
        let scratch = Scratch::new("split");
        let history = database(&scratch).await;
        let text = "🙂".repeat(3_000);
        conversation(
            &history,
            "long",
            "s1",
            Some("native-long"),
            "2024-01-01",
            &[("user", &text)],
        )
        .await;
        publish(&history, "long", &[("User", &text)]).await;

        let source = source("long", 1, text.len() as i64);
        let mut cursor = SummaryCursor {
            position: 0,
            byte_offset: 0,
            prefix_hash: String::new(),
            message_hash: String::new(),
        };
        let mut snapshot = history.reader().summary_snapshot().await.unwrap();
        let mut sent = 0;
        let mut pages = 0;
        loop {
            let page = snapshot
                .page(&source, &cursor, 1, BUDGET)
                .await
                .unwrap()
                .unwrap();
            pages += 1;
            assert!(json_len(&page.text) - 2 <= BUDGET);
            let label = if cursor.byte_offset == 0 {
                "User: "
            } else {
                "User (continued): "
            };
            sent += page.text.len() - label.len();
            cursor = page.cursor;
            if cursor.position == 1 {
                break;
            }
        }
        assert!(pages > 1);
        assert_eq!(sent, text.len());

        sqlx::query(
            "update summary_prose set message_hash = 'changed' where conversation_id = 'long'",
        )
        .execute(&history.writer().pool)
        .await
        .unwrap();
        assert!(
            history
                .reader()
                .summary_snapshot()
                .await
                .unwrap()
                .page(
                    &source,
                    &SummaryCursor {
                        position: 0,
                        byte_offset: 0,
                        prefix_hash: String::new(),
                        message_hash: String::new()
                    },
                    1,
                    BUDGET
                )
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn prose_reads_normalise_redact_and_verify_the_stored_projection() {
        let scratch = Scratch::new("normalise");
        let history = database(&scratch).await;
        let redactor = history.reader().redactor();
        redactor.use_known_values(&["synthetic-secret".into()]);

        let raw = " \u{1b}[31m  synthetic-secret goal \u{7}  ";
        let normalised = crate::prose::text(&redactor, raw);
        assert!(!normalised.contains("synthetic-secret"));
        conversation(
            &history,
            "normal",
            "s1",
            Some("native-normal"),
            "2024-01-01",
            &[("user", raw)],
        )
        .await;
        publish(&history, "normal", &[("User", &normalised)]).await;

        let raw_large = format!(
            " \u{1b}[31m {} synthetic-secret tail \u{7} ",
            "🙂".repeat(10_000)
        );
        let large = crate::prose::text(&redactor, &raw_large);
        assert!(!large.contains("synthetic-secret"));
        conversation(
            &history,
            "large",
            "s2",
            Some("native-large"),
            "2024-01-01",
            &[("user", &raw_large)],
        )
        .await;
        publish(&history, "large", &[("User", &large)]).await;

        let mut snapshot = history.reader().summary_snapshot().await.unwrap();
        assert_eq!(
            snapshot.first_user_text("normal").await.unwrap().as_deref(),
            Some(normalised.as_str())
        );
        let seeded = snapshot
            .seed(&source("large", 1, large.len() as i64))
            .await
            .unwrap();
        assert_eq!(seeded.origin, "partial");
        assert!(seeded.byte_offset > 0 && seeded.byte_offset < large.len() as i64);
        let expected = large.ceil_char_boundary(large.len() - 6 * 1024);
        assert_eq!(seeded.byte_offset, expected as i64);
        drop(snapshot);

        sqlx::query(
            "update summary_prose set message_hash = 'changed' where conversation_id = 'normal'",
        )
        .execute(&history.writer().pool)
        .await
        .unwrap();
        assert!(
            history
                .reader()
                .summary_snapshot()
                .await
                .unwrap()
                .first_user_text("normal")
                .await
                .unwrap()
                .is_none()
        );
        sqlx::query(
            "update summary_prose set message_hash = 'changed' where conversation_id = 'large'",
        )
        .execute(&history.writer().pool)
        .await
        .unwrap();
        assert!(matches!(
            history
                .reader()
                .summary_snapshot()
                .await
                .unwrap()
                .seed(&source("large", 1, large.len() as i64))
                .await,
            Err(crate::Error::Verification(_))
        ));
    }
}
