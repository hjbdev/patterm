//! The summary prose projection: hashes and references for the user and
//! assistant prose of each conversation, not another copy of it. Auto
//! summaries read it to find what is new.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::js;
use crate::redact::Redactor;
use crate::sources::{field, sha256_hex};
use crate::{Result, Writer};

/// Node's `stripVTControlCharacters` pattern; `\d` there is ASCII.
static ANSI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:\x1B\][\s\S]*?(?:\x07|\x1B\\|\x{9C}))|[\x1B\x{9B}][\[\]()#;?]*(?:[0-9]{1,4}(?:[;:][0-9]{0,4})*)?[0-9A-PR-TZcf-nq-uy=><~]")
        .expect("a valid pattern")
});
static CONTROL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\x00-\x08\x0B-\x1F\x7F-\x{9F}]").expect("a valid pattern"));

/// A case-insensitive prefix match the way JavaScript's `/^…/i` does it
/// without `u`: ASCII letters fold, nothing else does.
fn starts_with_ci(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.is_char_boundary(prefix.len())
        && text[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn word_boundary_after(text: &str, at: usize) -> bool {
    !text[at..]
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// `^prefix\b`, case-insensitively, for a prefix ending in a word character.
fn starts_with_word(text: &str, prefix: &str) -> bool {
    starts_with_ci(text, prefix) && word_boundary_after(text, prefix.len())
}

/// Who said a message, for prose: `None` for anything that is not the
/// conversation's own prose, such as reasoning, subagents, notices and
/// injected context.
pub fn label(role: &str, kind: &str, text: &str, metadata: &str) -> Option<&'static str> {
    if kind != "message" || !matches!(role, "user" | "assistant") {
        return None;
    }
    let metadata: Value = js::parse_json(metadata).ok()?;
    if field(&metadata, "type") == "reasoning"
        || field(&metadata, "contentType") == "thinking"
        || field(&metadata, "isSidechain") == &Value::Bool(true)
        || field(&metadata, "subagent") == &Value::Bool(true)
        || crate::sources::truthy(field(&metadata, "parentId"))
    {
        return None;
    }
    if role == "assistant" {
        return Some("Assistant");
    }
    let text = js::trim(text);
    if ["[report from", "[message from", "[agent message from"]
        .iter()
        .any(|p| starts_with_word(text, p))
    {
        return Some("Agent report");
    }
    let notice = ["[Patterm", "[System notification"]
        .iter()
        .any(|p| starts_with_word(text, p))
        || [
            "[system]",
            "[Attention requested by",
            "[Attention needed by",
            "[Failure reported by",
        ]
        .iter()
        .any(|p| starts_with_ci(text, p))
        || notification_from_process(text);
    if notice || (text.starts_with("# AGENTS.md instructions for") && word_boundary_after(text, 28))
    {
        return None;
    }
    let tags = [
        "<environment_context",
        "<INSTRUCTIONS",
        "<system-reminder",
        "<command-name",
        "<local-command",
        "<task-notification",
    ];
    if tags.iter().any(|p| starts_with_word(text, p)) {
        return None;
    }
    let commands = ["/compact", "/clear", "/new", "/help", "/model", "/status"];
    if commands
        .iter()
        .any(|p| starts_with_ci(text, p) && text[p.len()..].chars().next().is_none_or(js::is_space))
    {
        return None;
    }
    Some("User")
}

/// `[Notification from process_<digits> (`.
fn notification_from_process(text: &str) -> bool {
    const PREFIX: &str = "[Notification from process_";
    if !starts_with_ci(text, PREFIX) {
        return false;
    }
    let rest = &text[PREFIX.len()..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && rest[digits..].starts_with(" (")
}

/// Prose as summaries read it: no terminal escapes, secrets or control
/// characters.
pub(crate) fn text(redactor: &Redactor, text: &str) -> String {
    let stripped = if text.contains(['\u{1b}', '\u{9b}']) {
        ANSI.replace_all(text, "")
    } else {
        text.into()
    };
    let redacted = redactor.redact(Some(&stripped)).text;
    js::trim(&CONTROL.replace_all(&redacted, "")).to_owned()
}

/// Controls and terminal escapes removed, then trimmed, without redaction.
pub(crate) fn clean(text: &str) -> String {
    let stripped = if text.contains(['\u{1b}', '\u{9b}']) {
        ANSI.replace_all(text, "")
    } else {
        text.into()
    };
    js::trim(&CONTROL.replace_all(&stripped, "")).to_owned()
}

/// `clean` plus the ordered raw runs every kept byte came from. Each tuple is
/// `(clean_start, raw_start, len)`; a cleaned range inside one run has exact
/// raw coordinates, and a range crossing runs was joined by removed text.
pub(crate) fn clean_runs(text: &str) -> (String, Vec<(usize, usize, usize)>) {
    let mut removed: Vec<(usize, usize)> = Vec::new();
    if text.contains(['\u{1b}', '\u{9b}']) {
        removed.extend(
            ANSI.find_iter(text)
                .map(|found| (found.start(), found.end())),
        );
    }
    removed.extend(
        CONTROL
            .find_iter(text)
            .map(|found| (found.start(), found.end())),
    );
    removed.sort_unstable();
    let mut raw_runs: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    for (start, end) in removed {
        if start > at {
            raw_runs.push((at, start));
        }
        at = at.max(end);
    }
    if at < text.len() {
        raw_runs.push((at, text.len()));
    }
    let kept_len: usize = raw_runs.iter().map(|(start, end)| end - start).sum();
    let mut kept = String::with_capacity(kept_len);
    for &(start, end) in &raw_runs {
        kept.push_str(&text[start..end]);
    }
    let trimmed = js::trim(&kept);
    let (lead, end) = if kept.is_empty() {
        (0, 0)
    } else {
        let lead = trimmed.as_ptr() as usize - kept.as_ptr() as usize;
        (lead, lead + trimmed.len())
    };
    let mut runs = Vec::with_capacity(raw_runs.len());
    let mut clean_at = 0;
    for (raw_start, raw_end) in raw_runs {
        let run_end = clean_at + raw_end - raw_start;
        let from = clean_at.max(lead);
        let to = run_end.min(end);
        if from < to {
            runs.push((from - lead, raw_start + from - clean_at, to - from));
        }
        clean_at = run_end;
    }
    debug_assert_eq!(
        trimmed.len(),
        runs.iter().map(|(_, _, len)| len).sum::<usize>()
    );
    (trimmed.to_owned(), runs)
}

/// A final boundary shape: mask the raw field first (vault values can contain
/// controls), clean it, mask again so values joined by cleanup are caught,
/// clip, then mask and cap the shaped value again.
pub(crate) fn shape(redactor: &Redactor, text: &str, max: usize) -> String {
    let raw = redactor.redact(Some(text)).text;
    let clean = clean(&raw);
    let masked = redactor.redact(Some(&clean)).text;
    let clipped = &masked[..masked.floor_char_boundary(max)];
    let shaped = redactor.redact(Some(clipped)).text;
    if shaped.len() <= max {
        shaped
    } else {
        shaped[..shaped.floor_char_boundary(max)].to_owned()
    }
}

/// Rewrites a conversation's prose rows and bumps its revision when they
/// changed.
pub(crate) async fn publish(
    writer: &Writer,
    redactor: &Redactor,
    conversation_id: &str,
) -> Result<()> {
    let mut tx = writer.begin().await?;
    let messages: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "select id, role, kind, history_text(text, dict_id), history_text(metadata, dict_id) from conversation_messages
        where conversation_id = ? and kind = 'message' and role in ('user', 'assistant') order by seq",
    )
    .bind(conversation_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut prefix = String::new();
    let mut bytes = 0i64;
    let mut rows = Vec::new();
    for (id, role, kind, body, metadata) in messages {
        let Some(label) = label(&role, &kind, &body, &metadata) else {
            continue;
        };
        let parsed = js::parse_json(&metadata).unwrap_or(Value::Null);
        // Unfinished OpenCode prose still changes; nothing after it is covered.
        if role == "assistant"
            && field(&parsed, "source") == "opencode-sqlite"
            && field(&parsed, "prose_finalized") != &Value::Bool(true)
        {
            break;
        }
        let prose = text(redactor, &body);
        if prose.is_empty() {
            continue;
        }
        let hash = sha256_hex(format!("{label}\n{prose}").as_bytes());
        prefix = sha256_hex(format!("{prefix}\n{hash}").as_bytes());
        bytes += prose.len() as i64;
        rows.push((id, label, hash, prefix.clone(), prose.len() as i64));
    }
    sqlx::query("delete from summary_prose where conversation_id = ?")
        .bind(conversation_id)
        .execute(&mut *tx)
        .await?;
    for (position, (id, label, hash, prefix, size)) in rows.iter().enumerate() {
        sqlx::query("insert into summary_prose values (?, ?, ?, ?, ?, ?, ?)")
            .bind(conversation_id)
            .bind(position as i64)
            .bind(id)
            .bind(label)
            .bind(size)
            .bind(hash)
            .bind(prefix)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "insert into summary_prose_sources values (?, 1, ?, ?, ?)
        on conflict(conversation_id) do update set revision = case when content_hash != excluded.content_hash or message_count != excluded.message_count
          then revision + 1 else revision end, message_count = excluded.message_count,
          total_bytes = excluded.total_bytes, content_hash = excluded.content_hash",
    )
    .bind(conversation_id)
    .bind(rows.len() as i64)
    .bind(bytes)
    .bind(&prefix)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Linked conversations without a projection yet.
pub(crate) async fn missing(writer: &Writer) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "select c.id from conversations c left join summary_prose_sources s on s.conversation_id = c.id
        where c.session_id is not null and s.conversation_id is null",
    )
    .fetch_all(&writer.pool)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_like_typescript() {
        let meta = r#"{"source":"claude-jsonl"}"#;
        let cases = [
            ("[Report from process_1] done", Some("Agent report")),
            ("[report fromage", Some("User")),
            ("[Notification from process_12 (x)", None),
            ("[system] hi", None),
            ("# AGENTS.md instructions for /x", None),
            ("<local-command-stdout>", None),
            ("/model opus", None),
            ("/models", Some("User")),
            ("hello", Some("User")),
        ];
        for (input, expected) in cases {
            assert_eq!(label("user", "message", input, meta), expected, "{input}");
        }
        assert_eq!(label("user", "message", "x", r#"{"parentId":"p"}"#), None);
    }

    #[test]
    fn strips_escapes_and_controls() {
        let redactor = Redactor::default();
        assert_eq!(text(&redactor, " \u{1b}[31mred\u{1b}[0m\u{7} "), "red");
    }

    #[test]
    fn clean_runs_track_raw_positions() {
        let cases = [
            "plain text",
            " \u{1b}[31mred\u{1b}[0m\u{7} ",
            "\u{1b}]0;title\u{7}visible",
            "\u{1b}]8;;https://example.invalid/x\u{7} Bearer\u{1b}[31mTail\u{1b}[0m",
        ];
        for input in cases {
            let (cleaned, runs) = clean_runs(input);
            assert_eq!(cleaned, clean(input), "{input:?}");
            assert_eq!(
                runs.iter().map(|(_, _, len)| len).sum::<usize>(),
                cleaned.len(),
                "{input:?}"
            );
        }
    }
}
