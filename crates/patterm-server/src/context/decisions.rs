//! The decision trail: append-only, auditable entries, each with concrete
//! evidence. A later entry may supersede an earlier one; none is edited.

use std::sync::LazyLock;

use laravel::db;
use patterm_protocol::context::{Decision, Page, StoredDecision};
use regex::Regex;
use serde_json::json;

use super::{ContextActor, Paging, Table, require};
use crate::database::APP;
use crate::mcp::refused;
use crate::time::now_iso;

pub struct NewDecision {
    pub phase: String,
    pub decision: String,
    pub why: String,
    pub evidence: String,
    pub result: String,
    pub supersedes_id: Option<String>,
    pub session_id: Option<String>,
}

/// Appends a decision, for the caller's session unless another in the
/// project is named.
pub async fn store(actor: &ContextActor, entry: NewDecision) -> laravel::Result<StoredDecision> {
    if !has_concrete_evidence(&entry.evidence) {
        return Err(refused(
            "evidence must include a concrete pointer (commit SHA, URL, file:line, path, or command/exit summary)",
        ));
    }
    let session_id = entry.session_id.or_else(|| actor.session_id.clone());
    if let Some(session_id) = &session_id {
        require(Table::Sessions, session_id, actor).await?;
    }
    if let Some(supersedes_id) = &entry.supersedes_id {
        require(Table::Decisions, supersedes_id, actor).await?;
    }
    let id = format!("decision_{}", laravel::str::uuid());
    let created_at = now_iso();
    db::connection(APP)?
        .query(
            "insert into decisions (id, project_id, session_id, created_by_actor, phase, decision,
               why, evidence, result, supersedes_id, created_at)
             values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&actor.project_id)
        .bind(&session_id)
        .bind(&actor.actor_id)
        .bind(&entry.phase)
        .bind(&entry.decision)
        .bind(&entry.why)
        .bind(&entry.evidence)
        .bind(&entry.result)
        .bind(&entry.supersedes_id)
        .bind(&created_at)
        .statement()
        .await?;
    actor
        .event(
            "decision.stored",
            json!({
                "decision_id": id,
                "session_id": session_id,
                "phase": entry.phase,
                "result": entry.result,
                "supersedes_id": entry.supersedes_id,
            }),
        )
        .await?;
    Ok(StoredDecision { id, created_at })
}

/// The trail in the order it was written: one session's, or the whole
/// project's when `session_id` is `None`.
pub async fn list(
    actor: &ContextActor,
    session_id: Option<&str>,
    page: Paging,
) -> laravel::Result<Page<Decision>> {
    if let Some(session_id) = session_id {
        require(Table::Sessions, session_id, actor).await?;
    }
    macro_rules! matching {
        () => {
            "from decisions where project_id = ?1 and (?2 is null or session_id = ?2)"
        };
    }
    let total: i64 = db::connection(APP)?
        .query(concat!("select count(*) ", matching!()))
        .bind(&actor.project_id)
        .bind(session_id)
        .scalar()
        .await?
        .unwrap_or(0);
    let items = db::connection(APP)?
        .query(concat!(
            "select * ",
            matching!(),
            " order by created_at asc, rowid asc limit ?3 offset ?4"
        ))
        .bind(&actor.project_id)
        .bind(session_id)
        .bind(page.limit)
        .bind(page.offset)
        .select_as::<Row>()
        .await?
        .into_iter()
        .map(Into::into)
        .collect();
    Ok(Page { items, total })
}

#[derive(db::FromRow)]
struct Row {
    id: String,
    project_id: String,
    session_id: Option<String>,
    created_by_actor: String,
    phase: String,
    decision: String,
    why: String,
    evidence: String,
    result: String,
    supersedes_id: Option<String>,
    created_at: String,
}

impl From<Row> for Decision {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            project_id: row.project_id,
            session_id: row.session_id,
            created_by_actor: row.created_by_actor,
            phase: row.phase,
            decision: row.decision,
            why: row.why,
            evidence: row.evidence,
            result: row.result,
            supersedes_id: row.supersedes_id,
            created_at: row.created_at,
        }
    }
}

/// Evidence must point at something checkable: a URL, a commit or other
/// hex ID, file:line, a path or file name, an inline command or
/// identifier, an exit or test count, an issue or PR number, or a figure.
/// Word boundaries are ASCII, as in JavaScript.
fn has_concrete_evidence(value: &str) -> bool {
    static POINTERS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r"(?i)https?://\S+",
            r"(?i)(?-u:\b)(?:commit|sha|rev)\s+[0-9a-f]{7,40}(?-u:\b)",
            r"\S+:[0-9]+",
            r#"(?:^|[\s`"'(])(?:\.{0,2}/|~/|[a-zA-Z0-9_.-]+/[a-zA-Z0-9_./-]+)"#,
            r"(?i)(?-u:\b)[a-zA-Z0-9_-]+\.(?:md|ts|tsx|js|jsx|mjs|cjs|json|toml|yaml|yml|rs|py|go|sql|vue|sh|txt|log|csv|tsv)(?-u:\b)",
            r"`[^`]*(?:[a-zA-Z0-9_-]+[/:_][a-zA-Z0-9_./:-]+|[a-zA-Z0-9_-]+\.[a-zA-Z0-9_-]+|[a-zA-Z0-9_-]+=[^\s`]+|\s--?[a-zA-Z0-9_-]+)[^`]*`",
            r"(?i)(?-u:\b)(?:exit(?:ed)?(?:\s+code)?\s*[:=]?\s*[0-9]+|rc\s*=\s*[0-9]+|[0-9]+/[0-9]+\s+(?:passed|failed|tests?|checks?))(?-u:\b)",
            r"#[0-9]+(?-u:\b)",
            r"\[patterm_figure:[^\]]+\]",
        ]
        .into_iter()
        .map(|pattern| Regex::new(pattern).expect("evidence pattern"))
        .collect()
    });
    static HEX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{7,40}$").expect("hex pattern"));
    // A whole ASCII word of hex: 7 to 40 characters with a digit, such as
    // a short SHA, or 12 to 40 of any.
    let hex_word = value
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|word| {
            word.bytes().all(|byte| byte.is_ascii_hexdigit())
                && ((7..=40).contains(&word.len())
                    && word.bytes().any(|byte| byte.is_ascii_digit())
                    || (12..=40).contains(&word.len()))
        });
    HEX.is_match(value.trim()) || hex_word || POINTERS.iter().any(|pattern| pattern.is_match(value))
}
