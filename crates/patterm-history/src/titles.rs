//! Copies each Patterm session's title onto the native conversation it
//! resumes, so pickers and search show the session's name instead of the
//! first prompt. Only an exact resume ID counts: conversations linked by
//! directory, such as a harness's own review threads, keep their title.

use std::collections::HashMap;

use serde::Deserialize;

use crate::redact::Redactor;
use crate::write::Documents;
use crate::{Result, Writer, js};

/// A session row from app.db that resumes a native conversation.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionTitle {
    pub harness: String,
    pub resume_id: String,
    pub interface_mode: String,
    pub display_name: Option<String>,
    pub auto_title: Option<String>,
    pub last_title: Option<String>,
}

fn display_name(harness: &str) -> Option<&'static str> {
    match harness {
        "claude" => Some("Claude Code"),
        "codex" => Some("Codex"),
        "opencode" => Some("OpenCode"),
        "agy" => Some("Antigravity"),
        _ => None,
    }
}

/// A chosen name, then a generated title, then the harness's own title.
/// Codex and OpenCode terminals title themselves after the directory or the
/// app, and every harness starts with its product name, so those say
/// nothing about the conversation.
fn candidates(session: &SessionTitle) -> Vec<(String, bool, Option<usize>, usize)> {
    let raw_len = session.last_title.as_deref().map(js::len16);
    let raw_cap = raw_len
        .filter(|len| *len == LEARNED_TITLE_CAP)
        .map(|_| LEARNED_TITLE_CAP);
    // Above the cap is out of contract, so only a full known value is
    // masked, as the shared learned-title path did. An exact cap keeps its
    // one-unit clipped-suffix floor after the spinner and trim.
    let learned_floor = match raw_len {
        Some(len) if len == LEARNED_TITLE_CAP => 1,
        Some(len) if len > LEARNED_TITLE_CAP => 0,
        _ => LEARNED_TITLE_PREFIX_MIN,
    };
    let native = session.last_title.as_deref().map(|title| {
        let spinner = title
            .chars()
            .next()
            .filter(|ch| ('\u{2800}'..='\u{28ff}').contains(ch) || *ch == '\u{2733}');
        js::trim(spinner.map_or(title, |ch| &title[ch.len_utf8()..]))
    });
    let useful = native.filter(|native| {
        !native.is_empty()
            && Some(*native) != display_name(&session.harness)
            && !(session.interface_mode == "tui" && session.harness != "claude")
    });
    // (title, learned, raw cap evidence, clipped-suffix floor)
    [
        (
            session.display_name.as_deref().map(js::trim),
            false,
            None,
            0,
        ),
        (session.auto_title.as_deref().map(js::trim), false, None, 0),
        (useful, true, raw_cap, learned_floor),
    ]
    .into_iter()
    .filter_map(|(title, learned, cap, floor)| {
        title.map(|title| (title.to_owned(), learned, cap, floor))
    })
    .filter(|(title, _, _, _)| !title.is_empty())
    .collect()
}

/// TypeScript clips a provider-learned `last_title` at this many UTF-16 units
/// before ConversationTitleSync copies it into history.
pub(crate) const LEARNED_TITLE_CAP: usize = 500;

/// A stored legacy learned title has no clipping provenance. The shortest
/// terminal proper prefix of a known value we will treat as clipped; shorter
/// matches could be ordinary words. The boot repair shares this rule.
pub(crate) const LEARNED_TITLE_PREFIX_MIN: usize = 8;

/// The cap each parser cuts a first-line title at.
pub(crate) fn title_cap(provider: &str) -> Option<usize> {
    match provider {
        "claude" | "codex" => Some(120),
        "agy" => Some(160),
        _ => None,
    }
}

/// The exact learned-title length TypeScript's 500-unit clip produces.
pub(crate) fn learned_title_cap(title: Option<&str>) -> Option<usize> {
    title
        .filter(|title| js::len16(title) == LEARNED_TITLE_CAP)
        .map(|_| LEARNED_TITLE_CAP)
}

#[derive(sqlx::FromRow)]
struct StoredTitle {
    doc_id: i64,
    id: String,
    provider: String,
    title: Option<String>,
    session_title: Option<String>,
}

impl Writer {
    /// Masks stored native and session titles with the current known values,
    /// reindexing each conversation whose title changes. This reaches titles
    /// copied from the TypeScript database whose native files never import
    /// again, including values the old importer stored in full or left cut
    /// at a parser's title cap.
    pub(crate) async fn redact_titles(&self, redactor: &Redactor) -> Result<u64> {
        const PAGE: i64 = 500;
        let mut after = i64::MIN;
        let mut changed = 0;
        loop {
            let rows: Vec<StoredTitle> = sqlx::query_as(
                "select doc_id, id, provider, title, session_title
                 from conversations where doc_id > ? order by doc_id limit ?",
            )
            .bind(after)
            .bind(PAGE)
            .fetch_all(&self.pool)
            .await?;
            let Some(last) = rows.last().map(|row| row.doc_id) else {
                break;
            };
            after = last;
            for StoredTitle {
                id,
                provider,
                title,
                session_title,
                ..
            } in rows
            {
                let new_title = redactor.stored_native_title(&provider, title.as_deref());
                let new_session = redactor.stored_learned_title(session_title.as_deref());
                if new_title == title && new_session == session_title {
                    continue;
                }
                let mut tx = self.begin().await?;
                let documents = Documents::Conversation(&id);
                documents.unindex(&mut tx).await?;
                sqlx::query("update conversations set title = ?, session_title = ? where id = ?")
                    .bind(&new_title)
                    .bind(&new_session)
                    .bind(&id)
                    .execute(&mut *tx)
                    .await?;
                documents.index(&mut tx).await?;
                tx.commit().await?;
                changed += 1;
            }
        }
        Ok(changed)
    }

    /// Retitles conversations from their sessions, given oldest first so a
    /// conversation takes its newest session's title. Returns the
    /// conversations whose title changed.
    pub(crate) async fn sync_session_titles(
        &self,
        project_id: &str,
        sessions: &[SessionTitle],
        redactor: &Redactor,
    ) -> Result<Vec<String>> {
        let mut titles: HashMap<(&str, &str), Vec<String>> = HashMap::new();
        for session in sessions {
            let candidates: Vec<String> = candidates(session)
                .into_iter()
                .filter_map(|(title, learned, cap, floor)| {
                    if learned {
                        redactor.stored_title(Some(&title), cap, floor)
                    } else {
                        redactor.stored_title(Some(&title), None, 0)
                    }
                })
                .filter(|title| !title.is_empty())
                .collect();
            if !candidates.is_empty() {
                titles.insert(
                    (session.harness.as_str(), session.resume_id.as_str()),
                    candidates,
                );
            }
        }
        if titles.is_empty() {
            return Ok(Vec::new());
        }
        // Resuming from the picker named the new session after the
        // conversation's title, once its first prompt. A candidate that only
        // repeats the native title says nothing new, so the next is used; with
        // none left the native title shows again.
        macro_rules! title_expr {
            () => {
                "coalesce(nullif(?1, title), nullif(?2, title), nullif(?3, title))"
            };
        }
        let mut changed = Vec::new();
        let mut tx = self.begin().await?;
        for ((provider, resume_id), candidates) in titles {
            let candidate = |index: usize| candidates.get(index).map(String::as_str);
            let found: Option<String> = sqlx::query_scalar(concat!(
                "select id from conversations where provider = ?4 and provider_conversation_id = ?5
                   and project_id = ?6 and session_title is not ",
                title_expr!(),
            ))
            .bind(candidate(0))
            .bind(candidate(1))
            .bind(candidate(2))
            .bind(provider)
            .bind(resume_id)
            .bind(project_id)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(id) = found else { continue };
            let documents = Documents::Conversation(&id);
            documents.unindex(&mut tx).await?;
            sqlx::query(concat!(
                "update conversations set session_title = ",
                title_expr!(),
                " where id = ?4",
            ))
            .bind(candidate(0))
            .bind(candidate(1))
            .bind(candidate(2))
            .bind(&id)
            .execute(&mut *tx)
            .await?;
            documents.index(&mut tx).await?;
            changed.push(id);
        }
        tx.commit().await?;
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(harness: &str, mode: &str, last: &str) -> SessionTitle {
        SessionTitle {
            harness: harness.to_owned(),
            interface_mode: mode.to_owned(),
            last_title: Some(last.to_owned()),
            ..SessionTitle::default()
        }
    }

    #[test]
    fn skips_titles_that_say_nothing() {
        assert_eq!(
            candidates(&session("claude", "tui", "\u{2733} Fix the build")),
            [("Fix the build".to_owned(), true, None, 8)]
        );
        assert!(candidates(&session("claude", "tui", "\u{2810} Claude Code")).is_empty());
        assert!(candidates(&session("codex", "tui", "repo")).is_empty());
        assert_eq!(
            candidates(&session("codex", "integrated", "Plan")),
            [("Plan".to_owned(), true, None, 8)]
        );
    }
}
