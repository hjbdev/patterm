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
/// Above this many matches in one row, withhold the whole row rather than
/// spend unbounded time assembling spans.
const MASK_SPANS_LIMIT: usize = 4_096;
const REDACTED_MARKER: &str = "[REDACTED]";

/// Known values supplied by one operation, independent of history's cached
/// import redactor. Boundary shaping and page masking use these values.
pub struct SummaryMask {
    redactor: Redactor,
    values: Vec<String>,
}

impl SummaryMask {
    pub fn new(values: &[String]) -> Self {
        let mut known: Vec<String> = Vec::new();
        for value in values.iter().filter(|value| !value.is_empty()) {
            if !known.contains(value) {
                known.push(value.clone());
            }
            let cleaned = crate::prose::clean(value);
            if !cleaned.is_empty() && !known.contains(&cleaned) {
                known.push(cleaned);
            }
        }
        let redactor = Redactor::default();
        redactor.use_known_values(&known);
        Self {
            redactor,
            values: known,
        }
    }

    /// Clean, mask raw and normalised forms, clip, and cap after the final
    /// mask. A residual known value (for example a marker collision) is
    /// withheld with a safe repeated character.
    pub fn shape(&self, text: &str, max: usize) -> String {
        let clean = crate::prose::clean(text);
        if self.redactor.patterns_match(text)
            || self.redactor.patterns_match(&clean)
            || self.crosses_known(text)
            || self.crosses_known(&clean)
            || self.joins_known(text, &clean)
        {
            return self.withheld(text.len().min(max));
        }
        let shaped = crate::prose::shape(&self.redactor, text, max);
        if self.contains_known(&shaped) || self.redactor.patterns_match(&shaped) {
            self.withheld(shaped.len().min(max))
        } else {
            shaped
        }
    }

    /// Mask an already-shaped value without changing its shape.
    pub fn redact(&self, text: &str) -> String {
        if self.redactor.patterns_match(text) {
            return self.withheld(text.len());
        }
        let redacted = self.redactor.redact(Some(text)).text;
        if self.contains_known(&redacted) || self.redactor.patterns_match(&redacted) {
            self.withheld(text.len())
        } else {
            redacted
        }
    }

    /// The TypeScript visible title/status shape. Folding after cleanup can
    /// join a stored value that contains whitespace or controls, so check raw,
    /// cleaned and both folded forms before any substitution, then render the
    /// cleaned-then-folded line with a final cap.
    pub fn visible_line(&self, text: &str, max: usize) -> Option<String> {
        let clean = crate::prose::clean(text);
        let folded_clean = fold_whitespace(&clean);
        if self.folded_secret(text, &clean) {
            let masked = self.withheld(folded_clean.len().min(max));
            return (!masked.is_empty()).then_some(masked);
        }
        let shaped = self.shape(&folded_clean, max);
        (!shaped.is_empty()).then_some(shaped)
    }

    /// Crossing known spans cannot be covered by longest-first replacement:
    /// the longer span consumes the shorter one's prefix and leaves its
    /// suffix. Nested, equal and touching-adjacent spans stay ordinary.
    fn crosses_known(&self, text: &str) -> bool {
        let Some(mut spans) = self.known_intervals(text) else {
            return true;
        };
        spans.sort_by(|(a_start, a_end), (b_start, b_end)| {
            a_start.cmp(b_start).then(b_end.cmp(a_end))
        });
        let mut maximal_end = 0;
        for (start, end) in spans {
            if start < maximal_end && end > maximal_end {
                return true;
            }
            maximal_end = maximal_end.max(end);
        }
        false
    }

    /// A known value wholly present only after cleanup would lose its raw
    /// prefix to a shorter known substitution before cleanup joins the rest.
    /// Count occurrences so one exact raw occurrence cannot vouch for a
    /// second split one.
    fn joins_known(&self, raw: &str, clean: &str) -> bool {
        // With no raw known form, the ordinary pass reaches cleanup before
        // any substitution, so every cleaned occurrence is masked safely.
        if !self.values.iter().any(|form| raw.contains(form)) {
            return false;
        }
        let (cleaned, runs) = crate::prose::clean_runs(raw);
        if cleaned != clean {
            return true;
        }
        for value in &self.values {
            if value.is_empty() {
                continue;
            }
            let mut at = 0;
            while at <= clean.len() {
                let Some(found) = clean[at..].find(value) else {
                    break;
                };
                let start = at + found;
                let end = start + value.len();
                if !self.raw_range_proven(raw, &runs, start, end) {
                    return true;
                }
                let Some(character) = clean[start..].chars().next() else {
                    break;
                };
                at = start + character.len_utf8();
            }
        }
        false
    }

    /// Whether a cleaned literal span maps to one exact raw known form,
    /// including any removed controls inside the span. A literal that only
    /// exists after cleanup, or one whose cleaned occurrence came from a
    /// different raw region, is not proven.
    fn raw_range_proven(
        &self,
        raw: &str,
        runs: &[(usize, usize, usize)],
        start: usize,
        end: usize,
    ) -> bool {
        if start >= end {
            return false;
        }
        let first = runs.partition_point(|(clean_start, _, len)| clean_start + len <= start);
        let Some(&(clean_start, raw_start, len)) = runs.get(first) else {
            return false;
        };
        if start < clean_start || start >= clean_start + len {
            return false;
        }
        let raw_from = raw_start + (start - clean_start);
        let last = runs.partition_point(|(clean_start, _, len)| clean_start + len < end);
        let Some(&(last_clean, last_raw, last_len)) = runs.get(last) else {
            return false;
        };
        if end > last_clean + last_len {
            return false;
        }
        let raw_to = last_raw + (end - last_clean);
        self.values
            .iter()
            .any(|form| form == &raw[raw_from..raw_to])
    }

    fn folded_secret(&self, text: &str, clean: &str) -> bool {
        if self.pattern_hit(text, clean) {
            return true;
        }
        let folded = fold_whitespace(text);
        let folded_clean = fold_whitespace(clean);
        if self.redactor.patterns_match(&folded) || self.redactor.patterns_match(&folded_clean) {
            return true;
        }
        self.values.iter().any(|value| {
            if text.contains(value) || clean.contains(value) {
                return true;
            }
            let value_clean = crate::prose::clean(value);
            [
                fold_whitespace(value),
                fold_whitespace(&value_clean),
                crate::prose::clean(&fold_whitespace(value)),
            ]
            .into_iter()
            .filter(|alias| !alias.is_empty())
            .any(|alias| folded.contains(&alias) || folded_clean.contains(&alias))
        })
    }

    pub(crate) fn contains_known(&self, text: &str) -> bool {
        self.values.iter().any(|value| text.contains(value))
    }

    pub(crate) fn pattern_hit(&self, raw: &str, source: &str) -> bool {
        self.redactor.patterns_match(raw)
            || self.redactor.patterns_match(&crate::prose::clean(raw))
            || self.redactor.patterns_match(source)
    }

    fn withheld(&self, len: usize) -> String {
        for safe in ['#', '*', '~', '='] {
            if !self.values.iter().any(|value| value.contains(safe)) {
                return safe.to_string().repeat(len);
            }
        }
        String::new()
    }

    /// A stored row whose untouched text still carries the legacy marker
    /// cannot prove redaction ordering once projection can consume part of
    /// it, so both page and owner goal withhold it.
    pub(crate) fn marker_hit(&self, raw: &str, source: &str) -> bool {
        raw.contains(crate::redact::REDACTED) || source.contains(crate::redact::REDACTED)
    }

    /// A same-byte-length row with every known span replaced, so slicing can
    /// never split a known value and logical source offsets do not move.
    pub(crate) fn mask_row(&self, raw: &str, source: &str) -> String {
        if self.pattern_hit(raw, source) || self.marker_hit(raw, source) {
            return self.withheld(source.len());
        }
        let text = source;
        let spans = self.spans(text);
        let mut masked = String::with_capacity(text.len());
        let mut at = 0;
        for (start, end) in spans {
            masked.push_str(&text[at..start]);
            masked.push_str(&replacement(end - start));
            at = end;
        }
        masked.push_str(&text[at..]);
        if self.redactor.redact(Some(&masked)).text != masked || self.contains_known(&masked) {
            // A pattern-only match or marker-collision residual remains
            // outside the known-value spans. Withhold the whole row.
            return self.withheld(text.len());
        }
        masked
    }

    pub(crate) fn spans(&self, text: &str) -> Vec<(usize, usize)> {
        let Some(mut spans) = self.known_intervals(text) else {
            return vec![(0, text.len())];
        };
        spans.sort_by(|(a_start, a_end), (b_start, b_end)| {
            a_start.cmp(b_start).then(b_end.cmp(a_end))
        });
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (start, end) in spans {
            match merged.last_mut() {
                Some((_, previous_end)) if start <= *previous_end => {
                    *previous_end = (*previous_end).max(end);
                }
                _ => merged.push((start, end)),
            }
        }
        merged
    }

    /// Every known-value occurrence, self-overlaps included. None when the
    /// bounded interval count is exhausted, so callers fail closed.
    fn known_intervals(&self, text: &str) -> Option<Vec<(usize, usize)>> {
        let mut spans = Vec::new();
        for value in &self.values {
            if value.is_empty() {
                continue;
            }
            let mut at = 0;
            while at < text.len() {
                let Some(found) = text[at..].find(value) else {
                    break;
                };
                let start = at + found;
                spans.push((start, start + value.len()));
                if spans.len() > MASK_SPANS_LIMIT {
                    return None;
                }
                at = start + text[start..].chars().next().map_or(1, char::len_utf8);
            }
        }
        Some(spans)
    }
}

/// The TypeScript `oneLine` fold: JavaScript whitespace runs become one
/// space, and the ends are trimmed.
fn fold_whitespace(text: &str) -> String {
    let mut folded = String::new();
    let mut space = false;
    for character in text.chars() {
        if crate::js::is_space(character) {
            space = !folded.is_empty();
        } else {
            if space {
                folded.push(' ');
                space = false;
            }
            folded.push(character);
        }
    }
    folded
}

fn replacement(bytes: usize) -> String {
    if bytes >= REDACTED_MARKER.len() {
        let mut marker = String::with_capacity(bytes);
        marker.push_str(REDACTED_MARKER);
        marker.push_str(&" ".repeat(bytes - REDACTED_MARKER.len()));
        marker
    } else {
        REDACTED_MARKER[..bytes].to_owned()
    }
}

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
            let mut selected = 0;
            position = source.message_count;
            for (at, size) in tail {
                if bytes != 0 && bytes + size > SEED_TAIL_BYTES {
                    break;
                }
                position = at;
                selected = size;
                bytes += size;
            }
            if selected > SEED_TAIL_BYTES {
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
    pub async fn first_user_text(
        &mut self,
        conversation_id: &str,
        mask: &SummaryMask,
    ) -> Result<Option<String>> {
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
        let Some(row) = row else {
            return Ok(None);
        };
        let Some(normalized) = self.normalized(&row) else {
            return Ok(None);
        };
        if mask.pattern_hit(&row.text, &normalized) || mask.marker_hit(&row.text, &normalized) {
            return Ok(None);
        }
        Ok(Some(normalized))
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
        mask: &SummaryMask,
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
            let display = mask.mask_row(&row.text, &normalized);
            let start = byte_offset as usize;
            let Some(body) = display.get(start..) else {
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
            // The display row is byte-length aligned but can be ASCII where
            // the source scalar is multibyte. Cut only at source boundaries.
            let mut end = (start + part.len()).min(normalized.len());
            end = normalized.floor_char_boundary(end);
            if end <= start {
                break;
            }
            let Some(part) = display.get(start..end) else {
                return Ok(None);
            };
            text.push_str(&label);
            text.push_str(part);
            byte_offset += (end - start) as i64;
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
            .page(&source, &cursor, 70, BUDGET, &SummaryMask::new(&[]))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(page.cursor.position, 64);
        assert!(page.text.contains("Synthetic message 0 "));
        assert!(!page.text.contains("Synthetic message 64 "));

        cursor = page.cursor;
        let page = snapshot
            .page(&source, &cursor, 70, BUDGET, &SummaryMask::new(&[]))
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
                .page(&source, &cursor, 1, BUDGET, &SummaryMask::new(&[]))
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
                    BUDGET,
                    &SummaryMask::new(&[])
                )
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn masked_rows_do_not_split_known_values_across_pages_or_seed() {
        let scratch = Scratch::new("masked-boundary");
        let history = database(&scratch).await;
        let secret = "PREFIXSECRETSUFFIX";

        // Adjacent pages: many copies straddle the real 8192-byte escaped
        // page boundary, so any unsliced marker would leak a prefix/suffix.
        let raw_secret = "PREFIX\u{7}SECRET\u{7}SUFFIX";
        let mut raw = "x".repeat(8_000);
        raw.push_str(&raw_secret.repeat(50));
        raw.push_str(&"y".repeat(8_000));
        let mut text = "x".repeat(8_000);
        text.push_str(&secret.repeat(50));
        text.push_str(&"y".repeat(8_000));
        conversation(
            &history,
            "pages",
            "s1",
            Some("native-pages"),
            "2024-01-01",
            &[("user", &raw)],
        )
        .await;
        publish(&history, "pages", &[("User", &text)]).await;

        // A partial seed whose 6 KiB offset lands inside the same value must
        // move to the span start and still emit a masked, continuable page.
        let mut large = "x".repeat(40_000 - 6 * 1024 - 5);
        let secret_at = large.len();
        large.push_str(secret);
        let tail = "y".repeat(40_000 - large.len());
        large.push_str(&tail);
        let mut raw_large = "x".repeat(40_000 - 6 * 1024 - 5);
        raw_large.push_str(raw_secret);
        raw_large.push_str(&tail);
        conversation(
            &history,
            "seed",
            "s2",
            Some("native-seed"),
            "2024-01-01",
            &[("user", &raw_large)],
        )
        .await;
        publish(&history, "seed", &[("User", &large)]).await;

        let mask = SummaryMask::new(&[secret.into()]);
        let pages_source = source("pages", 1, text.len() as i64);
        let mut snapshot = history.reader().summary_snapshot().await.unwrap();
        let mut cursor = SummaryCursor {
            position: 0,
            byte_offset: 0,
            prefix_hash: String::new(),
            message_hash: String::new(),
        };
        let mut pages = 0;
        loop {
            let page = snapshot
                .page(&pages_source, &cursor, 1, 8192, &mask)
                .await
                .unwrap()
                .unwrap();
            assert!(!page.text.contains("PREFIX"), "{}", page.text);
            assert!(!page.text.contains("SUFFIX"), "{}", page.text);
            if pages == 0 {
                assert_eq!(json_len(&page.text) - 2, 8192);
                let cut = page.cursor.byte_offset as usize;
                assert!(
                    mask.spans(&text)
                        .into_iter()
                        .any(|(start, end)| start < cut && cut < end),
                    "source cut {cut} outside a known span"
                );
            }
            pages += 1;
            cursor = page.cursor;
            if cursor.position == 1 {
                break;
            }
        }
        assert!(pages > 1);
        assert!(snapshot.valid(&pages_source, &cursor).await.unwrap());

        let seeded = snapshot
            .seed(&source("seed", 1, large.len() as i64))
            .await
            .unwrap();
        let expected = large.ceil_char_boundary(large.len() - 6 * 1024);
        assert_eq!(seeded.byte_offset, expected as i64);
        assert!(seeded.byte_offset as usize > secret_at);
        assert!((seeded.byte_offset as usize) < secret_at + secret.len());
        let page = snapshot
            .page(
                &source("seed", 1, large.len() as i64),
                &SummaryCursor {
                    position: seeded.position,
                    byte_offset: seeded.byte_offset,
                    prefix_hash: seeded.prefix_hash.clone(),
                    message_hash: seeded.message_hash.clone(),
                },
                1,
                8192,
                &mask,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(page.text.starts_with("User (continued): "), "{}", page.text);
        assert!(!page.text.contains("PREFIX"), "{}", page.text);
        assert!(!page.text.contains("SUFFIX"), "{}", page.text);
        assert!(
            snapshot
                .valid(&source("seed", 1, large.len() as i64), &page.cursor)
                .await
                .unwrap()
        );
    }

    #[test]
    fn mask_shapes_raw_and_normalised_known_values_and_caps_after_masking() {
        let raw = SummaryMask::new(&["review\rfixture".into()]);
        let shaped = raw.shape("review\rfixture", 160);
        assert!(!shaped.contains("review"), "{shaped}");
        assert!(shaped.contains("[REDACTED]"), "{shaped}");

        let normalised = SummaryMask::new(&["reviewfixture".into()]);
        let shaped = normalised.shape("review\rfixture", 160);
        assert!(!shaped.contains("review"), "{shaped}");
        assert!(shaped.contains("[REDACTED]"), "{shaped}");

        let growth = SummaryMask::new(&["ABCDEF".into()]);
        let shaped = growth.shape(&format!("{}ABCDEF", "x".repeat(74)), 80);
        assert!(shaped.len() <= 80, "{}", shaped.len());
        assert!(!shaped.contains("ABCDEF"), "{shaped}");

        let collision = SummaryMask::new(&["REDACT".into()]);
        let shaped = collision.shape(&format!("{}REDACT", "x".repeat(70)), 80);
        assert!(shaped.len() <= 80, "{}", shaped.len());
        assert!(!shaped.contains("REDACT"), "{shaped}");
        let row = "before REDACT after".to_owned();
        let masked = collision.mask_row(&row, &row);
        assert_eq!(masked.len(), row.len());
        assert!(!masked.contains("REDACT"), "{masked}");
    }

    #[test]
    fn visible_line_withholds_values_joined_by_whitespace_folding() {
        let raw = SummaryMask::new(&["review\rfixture".into()]);
        for text in ["review\rfixture", "Status review\rfixture tail"] {
            let shaped = raw.visible_line(text, 80).expect("visible");
            assert!(shaped.len() <= 80, "{}", shaped.len());
            assert!(!shaped.contains("review"), "{shaped}");
            assert!(!shaped.contains("fixture"), "{shaped}");
            assert!(shaped.chars().all(|c| c == '#'), "{shaped}");
        }

        // Folding can also join a value stored with a normal space.
        let spaced = SummaryMask::new(&["review fixture".into()]);
        let shaped = spaced.visible_line("review\rfixture", 80).expect("visible");
        assert!(!shaped.contains("review"), "{shaped}");
        assert!(shaped.chars().all(|c| c == '#'), "{shaped}");

        // ANSI removal can create the same joined form after folding.
        let raw = SummaryMask::new(&["review\rfixture".into()]);
        for text in ["review \u{1b}[31mfixture", "review\u{1b}[31mfixture"] {
            let shaped = raw.visible_line(text, 80).expect("visible");
            assert!(!shaped.contains("review"), "{shaped}");
            assert!(!shaped.contains("fixture"), "{shaped}");
            assert!(shaped.chars().all(|c| c == '#'), "{shaped}");
        }
        let spaced = SummaryMask::new(&["review fixture".into()]);
        let shaped = spaced
            .visible_line("review \u{1b}[31mfixture", 80)
            .expect("visible");
        assert!(!shaped.contains("review"), "{shaped}");
        assert!(shaped.chars().all(|c| c == '#'), "{shaped}");
        assert_eq!(
            spaced
                .visible_line("review\u{1b}[31mfixture", 80)
                .as_deref(),
            Some("reviewfixture")
        );

        // A whitespace-only stored value must not match every folded line.
        let blank = SummaryMask::new(&["        ".into()]);
        assert_eq!(
            blank.visible_line("Title with lines", 80).as_deref(),
            Some("Title with lines")
        );

        let plain = SummaryMask::new(&[]);
        assert_eq!(
            plain.visible_line("Title\nwith\nlines", 80).as_deref(),
            Some("Title with lines")
        );

        let long = format!("{} review\rfixture", "x".repeat(200));
        let shaped = raw.visible_line(&long, 80).expect("visible");
        assert!(shaped.len() <= 80, "{}", shaped.len());
        assert!(!shaped.contains("review"), "{shaped}");
    }

    #[test]
    fn shape_withholds_a_longer_value_split_by_cleanup() {
        let mask = SummaryMask::new(&[
            "ReviewFixtureHead".into(),
            "ReviewFixtureHeadSyntheticRemainder".into(),
        ]);
        for text in [
            "ReviewFixtureHead\rSyntheticRemainder",
            "ReviewFixtureHead\u{1b}[31mSyntheticRemainder",
        ] {
            let shaped = mask.shape(text, 600);
            assert!(!shaped.contains("ReviewFixtureHead"), "{shaped}");
            assert!(!shaped.contains("SyntheticRemainder"), "{shaped}");
            assert!(shaped.chars().all(|c| c == '#'), "{shaped}");
        }

        // A full literal hidden in stripped OSC cannot vouch for a visible
        // CR/ANSI-split occurrence at a different raw position.
        let osc = "\u{1b}]0;ReviewFixtureHeadSyntheticRemainder\u{7} ReviewFixtureHead\rSyntheticRemainder";
        let shaped = mask.shape(osc, 600);
        assert!(!shaped.contains("ReviewFixtureHead"), "{shaped}");
        assert!(!shaped.contains("SyntheticRemainder"), "{shaped}");
        assert!(shaped.chars().all(|c| c == '#'), "{shaped}");

        // Exact raw values still mask normally.
        let exact = mask.shape("ReviewFixtureHeadSyntheticRemainder", 600);
        assert!(!exact.contains("ReviewFixtureHead"), "{exact}");
        assert!(exact.contains("[REDACTED]"), "{exact}");
        let short = mask.shape("ReviewFixtureHead", 600);
        assert!(short.contains("[REDACTED]"), "{short}");
    }

    #[test]
    fn shape_withholds_crossing_known_spans_only() {
        let crossing =
            SummaryMask::new(&["SyntheticApprovalPrefix".into(), "PrefixPrivateTail".into()]);
        for text in [
            "SyntheticApprovalPrefixPrivateTail",
            "SyntheticApprovalPrefix\rPrivateTail",
        ] {
            let shaped = crossing.shape(text, 600);
            assert!(!shaped.contains("SyntheticApprovalPrefix"), "{shaped}");
            assert!(!shaped.contains("PrivateTail"), "{shaped}");
            assert!(shaped.chars().all(|c| c == '#'), "{shaped}");
        }

        // A contained span is covered by its container.
        let contained = SummaryMask::new(&[
            "SyntheticApprovalPrefix".into(),
            "SyntheticApprovalPrefixPrivateTail".into(),
        ]);
        let shaped = contained.shape("SyntheticApprovalPrefixPrivateTail", 600);
        assert!(!shaped.contains("PrivateTail"), "{shaped}");
        assert!(shaped.contains("[REDACTED]"), "{shaped}");

        // Touching adjacent spans are separate ordinary matches.
        let adjacent = SummaryMask::new(&["SyntheticApprovalPrefix".into(), "PrivateTail".into()]);
        let shaped = adjacent.shape("SyntheticApprovalPrefixPrivateTail", 600);
        assert!(!shaped.contains("PrivateTail"), "{shaped}");
        assert!(shaped.contains("[REDACTED]"), "{shaped}");
    }

    #[test]
    fn mask_spans_union_self_overlapping_matches() {
        let mask = SummaryMask::new(&["ababa".into()]);
        assert_eq!(mask.spans("abababa"), vec![(0, 7)]);
        let masked = mask.mask_row("abababa", "abababa");
        assert_eq!(masked.len(), 7);
        assert!(!masked.contains("ababa"), "{masked}");

        let pattern = SummaryMask::new(&[]);
        let row = format!(
            "before -----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY----- after",
            "a".repeat(10)
        );
        let withheld = pattern.mask_row(&row, &row);
        assert_eq!(withheld.len(), row.len());
        assert!(!withheld.contains("PRIVATE"), "{withheld}");
        assert!(withheld.chars().all(|ch| ch == '#'), "{withheld}");
    }

    #[tokio::test]
    async fn pattern_scan_runs_before_known_substitution() {
        let scratch = Scratch::new("pattern-overlap");
        let history = database(&scratch).await;
        let prefix = format!("{}-", "sk");
        let raw_credential = format!("{prefix}\u{7}FixtureVaultSegmentSyntheticRemainderXYZ");
        let joined_credential = format!("{prefix}FixtureVaultSegmentSyntheticRemainderXYZ");
        let raw = format!(
            "{} {} {}",
            "x".repeat(8_000),
            raw_credential,
            "y".repeat(8_000)
        );
        let joined = format!(
            "{} {} {}",
            "x".repeat(8_000),
            joined_credential,
            "y".repeat(8_000)
        );
        conversation(
            &history,
            "overlap",
            "s1",
            Some("native-overlap"),
            "2024-01-01",
            &[("user", &raw)],
        )
        .await;
        publish(&history, "overlap", &[("User", &joined)]).await;

        let mask = SummaryMask::new(&["FixtureVaultSegment".into()]);
        let overlap_source = source("overlap", 1, joined.len() as i64);
        let mut snapshot = history.reader().summary_snapshot().await.unwrap();
        let mut cursor = SummaryCursor {
            position: 0,
            byte_offset: 0,
            prefix_hash: String::new(),
            message_hash: String::new(),
        };
        let mut pages = 0;
        loop {
            let page = snapshot
                .page(&overlap_source, &cursor, 1, 8192, &mask)
                .await
                .unwrap()
                .unwrap();
            assert!(!page.text.contains("FixtureVaultSegment"), "{}", page.text);
            assert!(
                !page.text.contains("SyntheticRemainderXYZ"),
                "{}",
                page.text
            );
            pages += 1;
            cursor = page.cursor;
            if cursor.position == 1 {
                break;
            }
            assert!(pages < 10, "page cursor stalled");
        }
        assert!(pages > 1);
        assert!(snapshot.valid(&overlap_source, &cursor).await.unwrap());

        if let Some(goal) = snapshot.first_user_text("overlap", &mask).await.unwrap() {
            let shaped = mask.shape(&goal, 1_000);
            assert!(!shaped.contains("FixtureVaultSegment"), "{shaped}");
            assert!(!shaped.contains("SyntheticRemainderXYZ"), "{shaped}");
        }
        let shaped = mask.shape(&raw_credential, 1_000);
        assert!(!shaped.contains("FixtureVaultSegment"), "{shaped}");
        assert!(!shaped.contains("SyntheticRemainderXYZ"), "{shaped}");

        // A cached import literal can break the projected pattern while the
        // untouched cleaned raw row still contains it.
        let cached_redactor = history.reader().redactor();
        cached_redactor.use_known_values(&["FixtureVaultSegment".into()]);
        let projected_credential = crate::prose::text(&cached_redactor, &raw_credential);
        assert!(projected_credential.contains("[REDACTED]"));
        assert!(projected_credential.contains("SyntheticRemainderXYZ"));
        let cached_raw = format!("{} {}", "x".repeat(8_000), raw_credential);
        let cached_projected = format!("{} {}", "x".repeat(8_000), projected_credential);
        conversation(
            &history,
            "cached-overlap",
            "s2",
            Some("native-cached-overlap"),
            "2024-01-01",
            &[("user", &cached_raw)],
        )
        .await;
        publish(&history, "cached-overlap", &[("User", &cached_projected)]).await;
        let cached_mask = SummaryMask::new(&[]);
        let mut cached_snapshot = history.reader().summary_snapshot().await.unwrap();
        let cached_source = source("cached-overlap", 1, cached_projected.len() as i64);
        let mut cached_cursor = SummaryCursor {
            position: 0,
            byte_offset: 0,
            prefix_hash: String::new(),
            message_hash: String::new(),
        };
        let page = cached_snapshot
            .page(&cached_source, &cached_cursor, 1, 8192, &cached_mask)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !page.text.contains("SyntheticRemainderXYZ"),
            "{}",
            page.text
        );
        cached_cursor = page.cursor;
        assert!(
            cached_snapshot
                .valid(&cached_source, &cached_cursor)
                .await
                .unwrap()
        );
        assert!(
            cached_snapshot
                .first_user_text("cached-overlap", &cached_mask)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn multibyte_mask_cuts_only_at_source_boundaries() {
        let scratch = Scratch::new("masked-multibyte");
        let history = database(&scratch).await;
        let secret = "🙂🙂🙂🙂";
        let mut text = "x".repeat(8_000);
        text.push_str(&secret.repeat(100));
        text.push_str(&"y".repeat(8_000));
        conversation(
            &history,
            "multibyte",
            "s1",
            Some("native-multibyte"),
            "2024-01-01",
            &[("user", &text)],
        )
        .await;
        publish(&history, "multibyte", &[("User", &text)]).await;

        let mask = SummaryMask::new(&[secret.into()]);
        let source = source("multibyte", 1, text.len() as i64);
        let mut snapshot = history.reader().summary_snapshot().await.unwrap();
        let mut cursor = SummaryCursor {
            position: 0,
            byte_offset: 0,
            prefix_hash: String::new(),
            message_hash: String::new(),
        };
        let mut pages = 0;
        loop {
            let page = snapshot
                .page(&source, &cursor, 1, 8192, &mask)
                .await
                .unwrap()
                .unwrap();
            assert!(!page.text.contains(secret), "{}", page.text);
            assert!(text.is_char_boundary(page.cursor.byte_offset as usize));
            if pages == 0 {
                let cut = page.cursor.byte_offset as usize;
                assert!(
                    mask.spans(&text)
                        .into_iter()
                        .any(|(start, end)| start < cut && cut < end)
                );
            }
            pages += 1;
            cursor = page.cursor;
            if cursor.position == 1 {
                break;
            }
            assert!(pages < 10, "page cursor stalled");
        }
        assert!(pages > 1);
        assert!(snapshot.valid(&source, &cursor).await.unwrap());
    }

    #[tokio::test]
    async fn prose_reads_normalise_redact_and_verify_the_stored_projection() {
        let scratch = Scratch::new("normalise");
        let history = database(&scratch).await;
        let redactor = crate::redact::Redactor::default();

        let raw = " \u{1b}[31m  synthetic-secret goal \u{7}  ";
        let normalised = crate::prose::text(&redactor, raw);
        assert!(normalised.contains("synthetic-secret"));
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
        assert!(large.contains("synthetic-secret"));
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
        let mask = SummaryMask::new(&["synthetic-secret".into()]);
        let shaped = mask.shape(&normalised, 1_000);
        assert!(!shaped.contains("synthetic-secret"));
        assert!(shaped.contains("[REDACTED]"));

        let mut snapshot = history.reader().summary_snapshot().await.unwrap();
        assert_eq!(
            snapshot
                .first_user_text("normal", &SummaryMask::new(&[]))
                .await
                .unwrap()
                .as_deref(),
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
        let page = snapshot
            .page(
                &source("large", 1, large.len() as i64),
                &SummaryCursor {
                    position: seeded.position,
                    byte_offset: seeded.byte_offset,
                    prefix_hash: seeded.prefix_hash.clone(),
                    message_hash: seeded.message_hash.clone(),
                },
                1,
                8192,
                &mask,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(!page.text.contains("synthetic-secret"));
        assert!(page.text.contains("[REDACTED]"));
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
                .first_user_text("normal", &SummaryMask::new(&[]))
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
