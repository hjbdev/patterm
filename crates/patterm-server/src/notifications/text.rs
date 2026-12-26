//! How notification text is cleaned, shortened and linked, as the
//! TypeScript `NotificationService` did it.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use sha2::{Digest, Sha256};

use patterm_protocol::notifications::NotificationKind;

pub const TITLE_LIMIT: usize = 120;
pub const BODY_LIMIT: usize = 1_000;

/// The internal project that owns the assistant and workspace routine runs.
pub const ASSISTANT_PROJECT_ID: &str = "project_assistant";
const ROUTINE_REPORT_KEY: &str = "routine-report:";
const AUTOMATION_REPORT_KEY: &str = "automation-report:";
const AUTOMATION_FAIL_KEY: &str = "automation-fail:";
/// An update notice opens Settings › About, where the update is installed.
pub const UPDATE_NOTICE_KEY: &str = "update:";

/// Strips spinner and status glyphs that agent CLIs put in terminal titles.
pub fn display_name(name: &str) -> String {
    let stripped = name
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .trim();
    if !stripped.is_empty() {
        stripped.to_owned()
    } else if !name.trim().is_empty() {
        name.trim().to_owned()
    } else {
        "Process".to_owned()
    }
}

/// Notification text comes from agents and terminal output: keep it short,
/// single-spaced, and free of control characters. `limit` counts UTF-16
/// units, as JavaScript's string length does.
pub fn clean(value: Option<&str>, limit: usize) -> String {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return String::new();
    };
    let controls: String = value
        .chars()
        .map(|c| match c {
            '\u{0}'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{9f}' => ' ',
            c => c,
        })
        .collect();
    let mut text = String::with_capacity(controls.len());
    let mut newlines = 0;
    let mut in_space = false;
    for c in controls.chars() {
        match c {
            ' ' | '\t' => {
                newlines = 0;
                if !in_space {
                    text.push(' ');
                }
                in_space = true;
            }
            '\n' => {
                in_space = false;
                newlines += 1;
                if newlines <= 2 {
                    text.push('\n');
                }
            }
            c => {
                in_space = false;
                newlines = 0;
                text.push(c);
            }
        }
    }
    let text = text.trim();
    if text.encode_utf16().count() <= limit {
        return text.to_owned();
    }
    let mut units = 0;
    let cut: String = text
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units < limit
        })
        .collect();
    format!("{}…", cut.trim_end())
}

/// Reads Markdown the way it renders: link and code text without their
/// syntax, list items as bullets, and blocks on their own lines.
pub fn markdown_text(source: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    // Each open list's next number, or `None` for a bullet list.
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut prefix = String::new();
    let mut inline: Option<String> = None;
    let mut code: Option<String> = None;
    let flush = |inline: &mut Option<String>, prefix: &mut String, lines: &mut Vec<String>| {
        if let Some(text) = inline.take() {
            lines.push(format!("{prefix}{text}"));
            prefix.clear();
        }
    };
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    for event in Parser::new_ext(source, options) {
        match event {
            Event::Start(Tag::List(start)) => {
                flush(&mut inline, &mut prefix, &mut lines);
                lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                flush(&mut inline, &mut prefix, &mut lines);
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                flush(&mut inline, &mut prefix, &mut lines);
                let depth = lists.len().saturating_sub(1);
                let marker = match lists.last_mut() {
                    Some(Some(number)) => {
                        let marker = format!("{number}.");
                        *number += 1;
                        marker
                    }
                    _ => "•".to_owned(),
                };
                prefix = format!("{}{marker} ", "  ".repeat(depth));
            }
            Event::Start(Tag::CodeBlock(_)) => {
                flush(&mut inline, &mut prefix, &mut lines);
                code = Some(String::new());
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some(content) = code.take() {
                    lines.push(content.strip_suffix('\n').unwrap_or(&content).to_owned());
                }
            }
            Event::Text(text) | Event::Code(text) | Event::Html(text) | Event::InlineHtml(text) => {
                match code.as_mut() {
                    Some(content) => content.push_str(&text),
                    None => inline.get_or_insert_default().push_str(&text),
                }
            }
            Event::SoftBreak | Event::HardBreak => inline.get_or_insert_default().push('\n'),
            Event::Start(Tag::Paragraph | Tag::Heading { .. })
            | Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::TableCell,
            ) => flush(&mut inline, &mut prefix, &mut lines),
            _ => {}
        }
    }
    flush(&mut inline, &mut prefix, &mut lines);
    lines.join("\n")
}

/// The key that folds repeats of a notice into one record: bells and
/// failures fold by kind, the rest by their text.
pub fn default_dedupe_key(kind: NotificationKind, title: &str, body: &str) -> String {
    match kind {
        NotificationKind::Bell => "bell".to_owned(),
        NotificationKind::Failure => "failure".to_owned(),
        kind => {
            let hex = hex::encode(Sha256::digest(format!("{title}\n{body}").as_bytes()));
            format!("{}:{}", kind_name(kind), &hex[..16])
        }
    }
}

pub fn kind_name(kind: NotificationKind) -> &'static str {
    match kind {
        NotificationKind::Attention => "attention",
        NotificationKind::Permission => "permission",
        NotificationKind::TurnFinished => "turn_finished",
        NotificationKind::Bell => "bell",
        NotificationKind::Message => "message",
        NotificationKind::Failure => "failure",
    }
}

/// The client page a notification opens.
pub fn notification_url(
    project_id: Option<&str>,
    process_id: Option<&str>,
    session_id: Option<&str>,
    dedupe_key: Option<&str>,
    session_role: Option<&str>,
) -> String {
    let encode =
        |value: &str| percent_encoding::utf8_percent_encode(value, URI_COMPONENT).to_string();
    // A routine's report opens on the Routines page, which keeps it after
    // the run's agent stops.
    if let Some(run) = dedupe_key
        .and_then(|key| {
            key.strip_prefix(ROUTINE_REPORT_KEY)
                .or_else(|| key.strip_prefix(AUTOMATION_REPORT_KEY))
        })
        .filter(|run| !run.is_empty())
    {
        return format!("/routines?report={}", encode(run));
    }
    if let Some(automation_id) = dedupe_key
        .and_then(|key| key.strip_prefix(AUTOMATION_FAIL_KEY))
        .filter(|id| !id.is_empty())
    {
        return format!("/routines?automation={}", encode(automation_id));
    }
    if dedupe_key.is_some_and(|key| key.starts_with(crate::feed::NOTICE_KEY)) {
        return "/feed".to_owned();
    }
    if dedupe_key.is_some_and(|key| key.starts_with(UPDATE_NOTICE_KEY)) {
        return "/settings?tab=about".to_owned();
    }
    let Some(project_id) = project_id.filter(|id| !id.is_empty()) else {
        return "/projects".to_owned();
    };
    if project_id == ASSISTANT_PROJECT_ID {
        // The assistant's own replies open its page; its project otherwise
        // holds workspace routine runs.
        if session_role == Some("assistant") {
            return "/bots/assistant".to_owned();
        }
        return match process_id.filter(|id| !id.is_empty()) {
            Some(process_id) => format!("/routines?run={}", encode(process_id)),
            None => "/routines".to_owned(),
        };
    }
    let project = format!("/projects/{}", encode(project_id));
    if let Some(session_id) = session_id.filter(|id| !id.is_empty()) {
        return format!("{project}/agents/{}", encode(session_id));
    }
    if let Some(process_id) = process_id.filter(|id| !id.is_empty()) {
        return format!("{project}/processes/{}", encode(process_id));
    }
    project
}

/// What JavaScript's `encodeURIComponent` leaves as is.
const URI_COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');
