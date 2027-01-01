//! Flexible, `rg`-like conversation history querying:
//! - `grep`: literal or linear-time regex search across one conversation (or handoff chain)
//!   or a whole project, with `-B`/`-A` message context, line-level snippets, and role/kind/tool filters.
//! - `outline`: compact turn-by-turn table of contents for fast orientation before reading ranges.
//! - `get_filtered`: `head`/`tail`/`sed -n` range reads with role/kind/tool filters and byte caps.

use std::collections::{BTreeMap, HashMap};

use regex::RegexBuilder;
use serde::Serialize;
use sqlx::{QueryBuilder, Sqlite, SqliteConnection};

use crate::read::{
    Conversation, MESSAGE_COLUMNS, Message, Provider, Reader, conversation_columns, visible,
};
use crate::{Error, Result};

const MAX_REGEX_SIZE: usize = 256 * 1024;
const MAX_SCAN_CONVERSATIONS: i64 = 120;
const MAX_SCAN_MESSAGES: i64 = 4_000;

#[derive(Debug, Clone)]
pub struct GrepQuery {
    pub pattern: Option<String>,
    pub regex: bool,
    pub case_sensitive: bool,
    pub invert_match: bool,
    pub project_id: Option<String>,
    pub conversation_ids: Vec<String>,
    pub provider: Option<Provider>,
    pub roles: Vec<String>,
    pub kinds: Vec<String>,
    pub tool_names: Vec<String>,
    pub tool_status: Vec<String>,
    pub seq_from: Option<i64>,
    pub seq_to: Option<i64>,
    pub before: usize,
    pub after: usize,
    pub line_context: usize,
    pub count_only: bool,
    pub conversations_only: bool,
    pub limit: usize,
    pub max_bytes: usize,
}

impl Default for GrepQuery {
    fn default() -> Self {
        Self {
            pattern: None,
            regex: false,
            case_sensitive: false,
            invert_match: false,
            project_id: None,
            conversation_ids: Vec::new(),
            provider: None,
            roles: Vec::new(),
            kinds: Vec::new(),
            tool_names: Vec::new(),
            tool_status: Vec::new(),
            seq_from: None,
            seq_to: None,
            before: 0,
            after: 0,
            line_context: 2,
            count_only: false,
            conversations_only: false,
            limit: 30,
            max_bytes: 24_000,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrepContextRow {
    pub id: String,
    pub seq: i64,
    pub role: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    pub text: String,
    #[serde(skip_serializing_if = "is_false")]
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrepHit {
    pub conversation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_title: Option<String>,
    pub provider: String,
    pub message_id: String,
    pub seq: i64,
    pub role: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    pub snippet: String,
    #[serde(skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<GrepContextRow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<GrepContextRow>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrepConversationSummary {
    pub conversation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    pub matches: usize,
    pub first_seq: i64,
    pub last_seq: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrepResults {
    pub mode: String,
    pub total_matches: usize,
    pub scanned_messages: usize,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conversations: Vec<GrepConversationSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<GrepHit>,
}

#[derive(Debug, Clone)]
pub struct OutlineQuery {
    pub project_id: Option<String>,
    pub conversation_ids: Vec<String>,
    pub include_tools: bool,
    pub max_turns: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlineToolSummary {
    pub name: String,
    pub count: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub failed: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlineTurn {
    pub turn: usize,
    pub seq_start: i64,
    pub seq_end: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    pub reply_bytes: usize,
    pub message_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<OutlineToolSummary>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlineConversation {
    pub conversation_id: String,
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub message_count: i64,
    pub turn_count: usize,
    pub truncated: bool,
    pub turns: Vec<OutlineTurn>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlineResult {
    pub conversations: Vec<OutlineConversation>,
}

#[derive(Debug, Clone)]
pub struct FilteredGetQuery {
    pub conversation_id: String,
    pub anchor_message_id: Option<String>,
    pub seq_from: Option<i64>,
    pub seq_to: Option<i64>,
    pub from_end: bool,
    pub roles: Vec<String>,
    pub kinds: Vec<String>,
    pub tool_names: Vec<String>,
    pub tool_status: Vec<String>,
    pub limit: i64,
    pub offset: i64,
    pub max_message_bytes: usize,
    pub max_bytes: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilteredMessage {
    pub id: String,
    pub seq: i64,
    pub role: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_input_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    pub text: String,
    #[serde(skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_bytes: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilteredGetPage {
    pub conversation: Option<Conversation>,
    pub messages: Vec<FilteredMessage>,
    pub total_matching: i64,
    pub has_more: bool,
    pub truncated_by_budget: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

fn clip_utf8(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (format!("{}…", &text[..end]), true)
}

fn one_line_preview(text: &str, max_bytes: usize) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    clip_utf8(&line, max_bytes).0
}

fn searchable_body(msg: &Message) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if let Some(name) = msg.tool_name.as_deref().filter(|s| !s.is_empty()) {
        parts.push(name);
    }
    if let Some(input) = msg.tool_input_summary.as_deref().filter(|s| !s.is_empty()) {
        parts.push(input);
    }
    if !msg.text.trim().is_empty() {
        parts.push(msg.text.as_str());
    }
    if let Some(output) = msg.tool_output_summary.as_deref().filter(|s| !s.is_empty())
        && !msg.text.contains(output)
    {
        parts.push(output);
    }
    parts.join("\n")
}

fn matches_filters(
    msg: &Message,
    roles: &[String],
    kinds: &[String],
    tool_names: &[String],
    tool_status: &[String],
) -> bool {
    if !roles.is_empty() && !roles.iter().any(|r| r.eq_ignore_ascii_case(&msg.role)) {
        return false;
    }
    if !kinds.is_empty() && !kinds.iter().any(|k| k.eq_ignore_ascii_case(&msg.kind)) {
        return false;
    }
    if !tool_names.is_empty() {
        let Some(name) = msg.tool_name.as_deref() else {
            return false;
        };
        let lower = name.to_ascii_lowercase();
        if !tool_names
            .iter()
            .any(|needle| lower.contains(&needle.to_ascii_lowercase()))
        {
            return false;
        }
    }
    if !tool_status.is_empty() {
        let Some(status) = msg.tool_status.as_deref() else {
            return false;
        };
        if !tool_status.iter().any(|s| s.eq_ignore_ascii_case(status)) {
            return false;
        }
    }
    true
}

fn extract_line_snippet(
    body: &str,
    matcher: Option<&regex::Regex>,
    line_context: usize,
    max_bytes: usize,
) -> (String, bool) {
    let Some(re) = matcher else {
        return clip_utf8(body.trim(), max_bytes);
    };
    let lines: Vec<&str> = body.lines().collect();
    if lines.len() <= 1 || body.len() <= max_bytes {
        return clip_utf8(body.trim(), max_bytes);
    }
    let mut hit_lines: Vec<usize> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if re.is_match(line) {
            hit_lines.push(idx);
            if hit_lines.len() >= 8 {
                break;
            }
        }
    }
    if hit_lines.is_empty() {
        return clip_utf8(body.trim(), max_bytes);
    }
    // Merge overlapping context windows.
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for idx in hit_lines {
        let start = idx.saturating_sub(line_context);
        let end = (idx + line_context + 1).min(lines.len());
        if let Some(last) = ranges.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            ranges.push((start, end));
        }
    }
    let mut out = String::new();
    for (r_idx, (start, end)) in ranges.iter().enumerate() {
        if r_idx > 0 {
            out.push_str("\n---\n");
        } else if *start > 0 {
            out.push_str("…\n");
        }
        for (offset, line) in lines[*start..*end].iter().enumerate() {
            if offset > 0 {
                out.push('\n');
            }
            out.push_str(&format!("{}: {}", start + offset + 1, line));
        }
    }
    if ranges.last().is_some_and(|(_, end)| *end < lines.len()) {
        out.push_str("\n…");
    }
    clip_utf8(&out, max_bytes)
}

impl Reader {
    /// Flexible `rg`-style grep over one conversation (or handoff chain) or a project.
    pub async fn grep(&self, query: &GrepQuery) -> Result<GrepResults> {
        let matcher = match query
            .pattern
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            Some(pat) => {
                let raw = if query.regex {
                    pat.to_owned()
                } else {
                    regex::escape(pat)
                };
                let re = RegexBuilder::new(&raw)
                    .case_insensitive(!query.case_sensitive)
                    .size_limit(MAX_REGEX_SIZE)
                    .build()
                    .map_err(|err| Error::Verification(format!("invalid pattern: {err}")))?;
                Some(re)
            }
            None => None,
        };

        let mode = if matcher.is_none() {
            "filter"
        } else if query.regex {
            "regex"
        } else {
            "literal"
        }
        .to_owned();

        let mut snapshot = self.pool.begin().await?;
        let conversations = self
            .resolve_grep_conversations_in(&mut snapshot, query)
            .await?;
        let mut matches = Vec::new();
        let mut conv_summaries = Vec::new();
        let mut total_matches = 0usize;
        let mut scanned_messages = 0usize;
        let mut used_bytes = 0usize;
        let mut truncated = false;
        let max_bytes = query.max_bytes.clamp(512, 64_000);
        let limit = query.limit.clamp(1, 100);
        let before_n = query.before.min(10);
        let after_n = query.after.min(10);
        let single_scope = !query.conversation_ids.is_empty();

        for conv in &conversations {
            if !single_scope && scanned_messages >= MAX_SCAN_MESSAGES as usize {
                truncated = true;
                break;
            }
            let msgs = self
                .conversation_messages_slice_in(
                    &mut snapshot,
                    &conv.id,
                    query.seq_from,
                    query.seq_to,
                )
                .await?;
            scanned_messages += msgs.len();

            let mut conv_hits = 0usize;
            let mut first_seq = i64::MAX;
            let mut last_seq = i64::MIN;

            for (idx, msg) in msgs.iter().enumerate() {
                if !matches_filters(
                    msg,
                    &query.roles,
                    &query.kinds,
                    &query.tool_names,
                    &query.tool_status,
                ) {
                    continue;
                }
                let body = searchable_body(msg);
                let matched = match &matcher {
                    Some(re) => {
                        let hit = re.is_match(&body);
                        if query.invert_match { !hit } else { hit }
                    }
                    None => true,
                };
                if !matched {
                    continue;
                }
                total_matches += 1;
                conv_hits += 1;
                first_seq = first_seq.min(msg.seq);
                last_seq = last_seq.max(msg.seq);

                if query.count_only || query.conversations_only {
                    continue;
                }
                if matches.len() >= limit {
                    truncated = true;
                    continue;
                }
                let remaining = max_bytes.saturating_sub(used_bytes);
                if remaining < 200 && !matches.is_empty() {
                    truncated = true;
                    continue;
                }
                let snippet_cap = remaining.min(2_400);
                let (snippet, snip_cut) = extract_line_snippet(
                    &body,
                    if query.invert_match {
                        None
                    } else {
                        matcher.as_ref()
                    },
                    query.line_context,
                    snippet_cap,
                );
                used_bytes += snippet.len() + 64;

                let before_rows = if before_n > 0 {
                    let start = idx.saturating_sub(before_n);
                    msgs[start..idx]
                        .iter()
                        .map(|m| {
                            let (t, cut) = clip_utf8(&searchable_body(m), 400);
                            used_bytes += t.len();
                            GrepContextRow {
                                id: m.id.clone(),
                                seq: m.seq,
                                role: m.role.clone(),
                                kind: m.kind.clone(),
                                tool_name: m.tool_name.clone(),
                                text: t,
                                truncated: cut,
                            }
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let after_rows = if after_n > 0 {
                    let end = (idx + 1 + after_n).min(msgs.len());
                    msgs[idx + 1..end]
                        .iter()
                        .map(|m| {
                            let (t, cut) = clip_utf8(&searchable_body(m), 400);
                            used_bytes += t.len();
                            GrepContextRow {
                                id: m.id.clone(),
                                seq: m.seq,
                                role: m.role.clone(),
                                kind: m.kind.clone(),
                                tool_name: m.tool_name.clone(),
                                text: t,
                                truncated: cut,
                            }
                        })
                        .collect()
                } else {
                    Vec::new()
                };

                matches.push(GrepHit {
                    conversation_id: conv.id.clone(),
                    conversation_title: conv.title.clone(),
                    provider: conv.provider.clone(),
                    message_id: msg.id.clone(),
                    seq: msg.seq,
                    role: msg.role.clone(),
                    kind: msg.kind.clone(),
                    tool_name: msg.tool_name.clone(),
                    tool_status: msg.tool_status.clone(),
                    created_at: msg
                        .provider_created_at
                        .clone()
                        .or_else(|| Some(msg.created_at.clone())),
                    snippet,
                    truncated: snip_cut,
                    before: before_rows,
                    after: after_rows,
                });
            }

            if conv_hits > 0 {
                conv_summaries.push(GrepConversationSummary {
                    conversation_id: conv.id.clone(),
                    title: conv.title.clone(),
                    provider: conv.provider.clone(),
                    updated_at: conv
                        .updated_at
                        .clone()
                        .or_else(|| Some(conv.imported_at.clone())),
                    matches: conv_hits,
                    first_seq,
                    last_seq,
                });
            }
        }

        if query.count_only {
            matches.clear();
        }
        if query.conversations_only {
            matches.clear();
            if conv_summaries.len() > limit {
                conv_summaries.truncate(limit);
                truncated = true;
            }
        }

        Ok(GrepResults {
            mode,
            total_matches,
            scanned_messages,
            truncated,
            conversations: conv_summaries,
            matches,
        })
    }

    /// Compact turn-by-turn outline of one or more conversations (oldest-first).
    pub async fn outline(&self, query: &OutlineQuery) -> Result<OutlineResult> {
        let mut snapshot = self.pool.begin().await?;
        let mut conversations = Vec::new();
        let max_turns = query.max_turns.clamp(1, 300);

        for conv_id in &query.conversation_ids {
            let Some(conv) = self.conversation_in(&mut snapshot, conv_id).await? else {
                continue;
            };
            if let Some(expected_project) = query.project_id.as_deref()
                && conv.project_id.as_deref() != Some(expected_project)
            {
                continue;
            }
            let msgs = self
                .conversation_messages_slice_in(&mut snapshot, conv_id, None, None)
                .await?;
            let mut turns: Vec<OutlineTurn> = Vec::new();
            let mut cur_seq_start = 0i64;
            let mut cur_seq_end = 0i64;
            let mut cur_started_at: Option<String> = None;
            let mut cur_prompt = String::new();
            let mut cur_reply: Option<String> = None;
            let mut cur_reply_bytes = 0usize;
            let mut cur_count = 0usize;
            let mut cur_tools: BTreeMap<String, (usize, usize, Vec<String>)> = BTreeMap::new();
            let mut in_turn = false;

            let flush =
                |turns: &mut Vec<OutlineTurn>,
                 in_turn: &mut bool,
                 seq_start: i64,
                 seq_end: i64,
                 started_at: &mut Option<String>,
                 prompt: &mut String,
                 reply: &mut Option<String>,
                 reply_bytes: &mut usize,
                 count: &mut usize,
                 tools: &mut BTreeMap<String, (usize, usize, Vec<String>)>| {
                    if !*in_turn {
                        return;
                    }
                    let turn_num = turns.len() + 1;
                    let tool_list = if query.include_tools {
                        tools
                            .iter()
                            .map(|(name, (c, failed, samples))| OutlineToolSummary {
                                name: name.clone(),
                                count: *c,
                                failed: *failed,
                                samples: samples.clone(),
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    turns.push(OutlineTurn {
                        turn: turn_num,
                        seq_start,
                        seq_end,
                        started_at: started_at.take(),
                        prompt: std::mem::take(prompt),
                        reply: reply.take(),
                        reply_bytes: *reply_bytes,
                        message_count: *count,
                        tools: tool_list,
                    });
                    *reply_bytes = 0;
                    *count = 0;
                    tools.clear();
                    *in_turn = false;
                };

            for msg in &msgs {
                let is_user_prompt =
                    msg.role == "user" && msg.kind == "message" && !msg.text.trim().is_empty();
                if is_user_prompt {
                    flush(
                        &mut turns,
                        &mut in_turn,
                        cur_seq_start,
                        cur_seq_end,
                        &mut cur_started_at,
                        &mut cur_prompt,
                        &mut cur_reply,
                        &mut cur_reply_bytes,
                        &mut cur_count,
                        &mut cur_tools,
                    );
                    in_turn = true;
                    cur_seq_start = msg.seq;
                    cur_seq_end = msg.seq;
                    cur_started_at = msg
                        .provider_created_at
                        .clone()
                        .or_else(|| Some(msg.created_at.clone()));
                    cur_prompt = one_line_preview(&msg.text, 180);
                    cur_count = 1;
                    continue;
                }
                if !in_turn {
                    in_turn = true;
                    cur_seq_start = msg.seq;
                    cur_started_at = msg
                        .provider_created_at
                        .clone()
                        .or_else(|| Some(msg.created_at.clone()));
                    cur_prompt = "(continued)".to_owned();
                }
                cur_seq_end = msg.seq;
                cur_count += 1;
                if msg.role == "assistant" && msg.kind == "message" && !msg.text.trim().is_empty() {
                    cur_reply_bytes += msg.text.len();
                    cur_reply = Some(one_line_preview(&msg.text, 180));
                } else if msg.kind == "tool_call" || msg.kind == "tool_result" || msg.role == "tool"
                {
                    let name = msg
                        .tool_name
                        .clone()
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| "tool".to_owned());
                    let entry = cur_tools.entry(name).or_insert_with(|| (0, 0, Vec::new()));
                    if msg.kind == "tool_call" || entry.0 == 0 {
                        entry.0 += 1;
                    }
                    if msg.tool_status.as_deref().is_some_and(|s| {
                        s.eq_ignore_ascii_case("failed") || s.eq_ignore_ascii_case("error")
                    }) {
                        entry.1 += 1;
                    }
                    if entry.2.len() < 3
                        && let Some(input) = msg.tool_input_summary.as_deref()
                    {
                        let sample = one_line_preview(input, 72);
                        if !sample.is_empty() && !entry.2.contains(&sample) {
                            entry.2.push(sample);
                        }
                    }
                }
            }
            flush(
                &mut turns,
                &mut in_turn,
                cur_seq_start,
                cur_seq_end,
                &mut cur_started_at,
                &mut cur_prompt,
                &mut cur_reply,
                &mut cur_reply_bytes,
                &mut cur_count,
                &mut cur_tools,
            );

            let turn_count = turns.len();
            let truncated = turn_count > max_turns;
            if truncated {
                // Keep first turn (original goal) + most recent turns.
                let tail_start = turn_count - (max_turns - 1);
                let mut kept = Vec::with_capacity(max_turns);
                kept.push(turns[0].clone());
                kept.extend_from_slice(&turns[tail_start..]);
                turns = kept;
            }

            conversations.push(OutlineConversation {
                conversation_id: conv.id,
                provider: conv.provider,
                title: conv.title,
                message_count: conv.message_count,
                turn_count,
                truncated,
                turns,
            });
        }

        Ok(OutlineResult { conversations })
    }

    /// Range/tail/filtered message read with per-message and total byte caps.
    /// Reads the conversation header and messages from one SQLite snapshot so
    /// project-scope authorization and message content can never skew across a
    /// concurrent reimport.
    pub async fn get_filtered(&self, query: &FilteredGetQuery) -> Result<FilteredGetPage> {
        let mut snapshot = self.pool.begin().await?;
        let Some(conversation) = self
            .conversation_in(&mut snapshot, &query.conversation_id)
            .await?
        else {
            return Ok(FilteredGetPage {
                conversation: None,
                messages: Vec::new(),
                total_matching: 0,
                has_more: false,
                truncated_by_budget: false,
            });
        };
        let all = self
            .conversation_messages_slice_in(
                &mut snapshot,
                &query.conversation_id,
                query.seq_from,
                query.seq_to,
            )
            .await?;
        let filtered: Vec<Message> = all
            .into_iter()
            .filter(|m| {
                matches_filters(
                    m,
                    &query.roles,
                    &query.kinds,
                    &query.tool_names,
                    &query.tool_status,
                )
            })
            .collect();
        let total_matching = filtered.len() as i64;
        let limit = query.limit.clamp(1, 200) as usize;
        let tail_mode = query.from_end && query.anchor_message_id.is_none();

        let start = if let Some(anchor) = query.anchor_message_id.as_deref() {
            filtered
                .iter()
                .position(|m| m.id == anchor)
                .map(|idx| idx.saturating_sub(limit / 2))
                .unwrap_or(0)
        } else if tail_mode {
            let offset = query.offset.max(0) as usize;
            filtered.len().saturating_sub(offset.saturating_add(limit))
        } else {
            (query.offset.max(0) as usize).min(filtered.len())
        };
        let end = if tail_mode {
            let offset = query.offset.max(0) as usize;
            filtered.len().saturating_sub(offset)
        } else {
            (start + limit).min(filtered.len())
        };

        let slice = if start <= end {
            &filtered[start..end]
        } else {
            &[]
        };

        let max_msg_bytes = query.max_message_bytes.clamp(256, 64_000);
        let max_bytes = query.max_bytes.clamp(512, 64_000);
        let mut used = 0usize;
        let mut truncated_by_budget = false;
        let mut out = Vec::with_capacity(slice.len());

        // When reading from the end (`from_end = true`), budget newest-first so
        // bulky earlier tool outputs never crowd out the final turns, then
        // restore chronological order.
        let ordered: Box<dyn Iterator<Item = &Message>> = if tail_mode {
            Box::new(slice.iter().rev())
        } else {
            Box::new(slice.iter())
        };

        for msg in ordered {
            let body = if msg.kind == "tool_call" || msg.kind == "tool_result" || msg.role == "tool"
            {
                searchable_body(msg)
            } else {
                msg.text.clone()
            };
            let full_len = body.len();
            let remaining = max_bytes.saturating_sub(used);
            if remaining < 128 && !out.is_empty() {
                truncated_by_budget = true;
                break;
            }
            let cap = max_msg_bytes.min(remaining.max(256));
            let (clipped, was_cut) = clip_utf8(&body, cap);
            used += clipped.len() + 48;
            out.push(FilteredMessage {
                id: msg.id.clone(),
                seq: msg.seq,
                role: msg.role.clone(),
                kind: msg.kind.clone(),
                tool_name: msg.tool_name.clone(),
                tool_status: msg.tool_status.clone(),
                tool_input_summary: msg
                    .tool_input_summary
                    .as_deref()
                    .map(|s| one_line_preview(s, 200)),
                created_at: msg
                    .provider_created_at
                    .clone()
                    .or_else(|| Some(msg.created_at.clone())),
                text: clipped,
                truncated: was_cut,
                full_bytes: was_cut.then_some(full_len),
            });
        }
        if tail_mode {
            out.reverse();
        }

        let has_more = truncated_by_budget
            || if tail_mode {
                start > 0
            } else {
                end < filtered.len()
            };

        Ok(FilteredGetPage {
            conversation: Some(conversation),
            messages: out,
            total_matching,
            has_more,
            truncated_by_budget,
        })
    }

    async fn resolve_grep_conversations_in(
        &self,
        connection: &mut SqliteConnection,
        query: &GrepQuery,
    ) -> Result<Vec<Conversation>> {
        if !query.conversation_ids.is_empty() {
            let mut sql: QueryBuilder<Sqlite> = QueryBuilder::new("select ");
            sql.push(conversation_columns(self.quiet))
                .push(" from conversations c where c.id in (select value from json_each(")
                .push_bind(serde_json::to_string(&query.conversation_ids).unwrap_or_default())
                .push("))");
            if let Some(project) = &query.project_id {
                sql.push(" and c.project_id = ").push_bind(project.clone());
            }
            let mut found: Vec<Conversation> = sql.build_query_as().fetch_all(connection).await?;
            // Preserve caller's order (e.g. handoff chain order).
            let pos: HashMap<&str, usize> = query
                .conversation_ids
                .iter()
                .enumerate()
                .map(|(i, id)| (id.as_str(), i))
                .collect();
            found.sort_by_key(|c| pos.get(c.id.as_str()).copied().unwrap_or(usize::MAX));
            return Ok(found);
        }
        let mut sql: QueryBuilder<Sqlite> = QueryBuilder::new("select ");
        sql.push(conversation_columns(self.quiet))
            .push(" from conversations c where exists (select 1 from conversation_messages where conversation_id = c.id)");
        if let Some(project) = &query.project_id {
            sql.push(" and c.project_id = ").push_bind(project.clone());
        }
        if let Some(provider) = query.provider {
            sql.push(" and c.provider = ").push_bind(provider.as_str());
        }
        sql.push(" order by coalesce(c.updated_at, c.imported_at) desc limit ")
            .push_bind(MAX_SCAN_CONVERSATIONS);
        Ok(sql.build_query_as().fetch_all(connection).await?)
    }

    async fn conversation_messages_slice_in(
        &self,
        connection: &mut SqliteConnection,
        conversation_id: &str,
        seq_from: Option<i64>,
        seq_to: Option<i64>,
    ) -> Result<Vec<Message>> {
        let mut sql: QueryBuilder<Sqlite> = QueryBuilder::new("select ");
        sql.push(MESSAGE_COLUMNS)
            .push(" from conversation_messages m where m.conversation_id = ")
            .push_bind(conversation_id.to_owned())
            .push(" and ")
            .push(visible(self.quiet, "m"));
        if let Some(from) = seq_from {
            sql.push(" and m.seq >= ").push_bind(from);
        }
        if let Some(to) = seq_to {
            sql.push(" and m.seq <= ").push_bind(to);
        }
        sql.push(" order by m.seq asc");
        Ok(sql.build_query_as().fetch_all(connection).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{History, Options};

    #[tokio::test]
    async fn filtered_get_from_end_budgets_newest_first() {
        let dir = tempfile::tempdir().expect("tempdir");
        let history = History::open(&dir.path().join("history.db"), Options::default())
            .await
            .expect("open history");
        let reader = history.reader();
        let pool = &history.writer().pool;
        sqlx::query(
            "insert into conversations (id, provider, provider_conversation_id, project_id, title, status, metadata, created_at, imported_at)
             values ('conv_tail', 'codex', 'native_tail', 'proj_a', 'Tool heavy', 'completed', '{}', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .execute(pool)
        .await
        .expect("insert conversation");

        let big_tool = "x".repeat(4_000);
        for seq in 1..=4 {
            sqlx::query(
                "insert into conversation_messages (id, conversation_id, seq, role, kind, tool_name, text, metadata, created_at)
                 values (?, 'conv_tail', ?, 'tool', 'tool_result', 'bash', ?, '{}', '2026-01-01T00:00:00Z')",
            )
            .bind(format!("m{seq}"))
            .bind(seq)
            .bind(&big_tool)
            .execute(pool)
            .await
            .expect("insert tool message");
        }
        sqlx::query(
            "insert into conversation_messages (id, conversation_id, seq, role, kind, text, metadata, created_at)
             values ('m5', 'conv_tail', 5, 'user', 'message', 'What did you find?', '{}', '2026-01-01T00:00:01Z'),
                    ('m6', 'conv_tail', 6, 'assistant', 'message', 'FINAL_ANSWER_HERE', '{}', '2026-01-01T00:00:02Z')",
        )
        .execute(pool)
        .await
        .expect("insert tail turns");

        let page = reader
            .get_filtered(&FilteredGetQuery {
                conversation_id: "conv_tail".into(),
                anchor_message_id: None,
                seq_from: None,
                seq_to: None,
                from_end: true,
                roles: Vec::new(),
                kinds: Vec::new(),
                tool_names: Vec::new(),
                tool_status: Vec::new(),
                limit: 80,
                offset: 0,
                max_message_bytes: 2_000,
                max_bytes: 4_500,
            })
            .await
            .expect("get_filtered");

        assert!(page.truncated_by_budget);
        assert!(page.has_more);
        assert_eq!(page.messages.last().map(|m| m.seq), Some(6));
        assert_eq!(
            page.messages.last().map(|m| m.text.as_str()),
            Some("FINAL_ANSWER_HERE")
        );
        // Returned slice stays in chronological order.
        let seqs: Vec<i64> = page.messages.iter().map(|m| m.seq).collect();
        let mut sorted = seqs.clone();
        sorted.sort();
        assert_eq!(seqs, sorted);
        assert!(seqs.contains(&5));
        assert!(seqs.contains(&6));
    }
}
