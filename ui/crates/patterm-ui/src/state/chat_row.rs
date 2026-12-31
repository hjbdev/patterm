//! Shared conversion from protocol `conversation::Message` into UI `ChatRow` records.
//!
//! Covers tool family, title, target, status,
//! changes and errors (`buildTranscriptTool`), the sender headers Patterm types into a
//! user turn (`transcriptMessageOrigin`), `notify_user` requests and quiet memory reads.

use patterm_protocol::bots::without_finished_turns;
use patterm_protocol::conversation::{Message, MessageKind, Role, Tool};
use patterm_protocol::tool_family::{ToolFamily, opencode_bridge_tool};
use serde_json::{Map, Value};

use super::types::{AttachmentKind, ChatAttachment, ChatRow, RowSender};
use super::{patterm_tool_view, patterm_tools};

pub fn from_message(mut m: Message, streaming: bool) -> ChatRow {
    if m.role == Role::User
        && m.kind == MessageKind::Text
        && let Some(typed) = without_finished_turns(&m.text)
    {
        m.text = typed;
    }
    let sender = if m.role == Role::User && m.kind == MessageKind::Text {
        sender_of(&m.text)
    } else {
        RowSender::User
    };
    let mut attachments = m.attachments.iter().filter_map(attachment).collect();
    let mut text = m.text;
    if m.role == Role::User
        && m.kind == MessageKind::Text
        && sender == RowSender::User
        && let Some(typed) = super::video_notes::take(&text, &mut attachments)
    {
        text = typed;
    }

    let mut row = ChatRow {
        id: m.id,
        role: m.role,
        kind: m.kind,
        title: m.title,
        text,
        streaming,
        level: m.level,
        created_at: m.created_at,
        completed_at: m.completed_at,
        parent_id: m.parent_id.filter(|p| !p.is_empty()),
        sender,
        attachments,
        ..ChatRow::default()
    };

    if let Some(tool) = m.tool {
        apply_tool(&mut row, &tool);
    }
    row
}

// ── Sender headers (`transcriptMessageOrigin`) ─────────────────────────────

const REPLY_HINT: &str = "(Reply with send_message target_process_id \"assistant\".)";
const CLOSE_HINT: &str = "Close it with close_process once its work is settled, or send it follow-ups with send_message.";

/// Reads the header Patterm puts on text it types into an agent.
pub fn sender_of(text: &str) -> RowSender {
    let (line, rest, had_newline) = match text.split_once('\n') {
        Some((line, rest)) => (line.strip_suffix('\r').unwrap_or(line), rest, true),
        None => (text, "", false),
    };
    let Some(inner) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) else {
        return RowSender::User;
    };
    let agent =
        |id: &str, name: Option<&str>, status: Option<String>, close: bool, body: String| {
            RowSender::Agent {
                name: name.unwrap_or(id).to_owned(),
                process_id: id.to_owned(),
                harness: None,
                status,
                close_requested: close,
                timer: appended_timer(&body),
                body,
            }
        };

    if had_newline {
        if let Some(id) = inner.strip_prefix("message from ")
            && sender_id(id, false)
        {
            return agent(id, None, None, false, strip_hint(rest, REPLY_HINT));
        }
        if let Some(tail) = inner
            .strip_prefix("agent message from ")
            .and_then(|t| t.strip_suffix(", not the user"))
            && let Some((id, name)) = split_sender(tail, true)
        {
            return agent(id, name, None, false, rest.to_owned());
        }
        if let Some(tail) = inner.strip_prefix("Close requested by ")
            && let Some((id, name)) = split_sender(tail, false)
        {
            return agent(id, name, None, true, strip_hint(rest, CLOSE_HINT));
        }
        for prefix in [
            "Attention requested by ",
            "Attention needed by ",
            "Failure reported by ",
            "Notification from ",
        ] {
            let Some(tail) = inner.strip_prefix(prefix) else {
                continue;
            };
            let Some((id, name)) = split_sender(tail, false) else {
                continue;
            };
            if prefix == "Notification from " {
                let digits = id.strip_prefix("process_").unwrap_or("");
                if digits.is_empty()
                    || !digits.bytes().all(|b| b.is_ascii_digit())
                    || name.is_none()
                {
                    continue;
                }
            }
            let status = (prefix == "Failure reported by ").then(|| "failure".to_owned());
            return agent(id, name, status, false, rest.to_owned());
        }
    }

    if let Some(tail) = inner.strip_prefix("report from ")
        && let Some((id, status)) = tail.split_once(": ")
    {
        let id_ok = !id.is_empty() && !id.contains(|c: char| c.is_whitespace() || c == ':');
        if id_ok && !status.is_empty() && !inner.contains(']') {
            return agent(id, None, Some(status.trim().to_owned()), false, rest.to_owned());
        }
    }

    if let Some(tail) = inner.strip_prefix("Patterm ") {
        for (kind, label) in [
            ("timer", "Timer"),
            ("wait_for_pattern", "Timer"),
            ("notifications", "Notifications"),
            ("focus digest", "Focus digest"),
        ] {
            let Some(detail) = tail.strip_prefix(kind) else {
                continue;
            };
            if detail.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let detail = detail.trim();
            let summary = if detail.is_empty() {
                rest.trim().lines().next().unwrap_or("").to_owned()
            } else if label == "Timer" {
                timer_outcome(detail)
            } else {
                detail.to_owned()
            };
            return RowSender::Patterm {
                label: label.to_owned(),
                summary,
                body: rest.to_owned(),
            };
        }
    }
    RowSender::User
}

/// The callback of a timer that a report set off, which arrives after it in the same message.
fn appended_timer(body: &str) -> Option<(String, String)> {
    let (at, _) = timer_headers(body).find(|(at, _)| is_timer_paragraph(body, *at))?;
    match sender_of(&body[at..]) {
        RowSender::Patterm { summary, body, .. } => Some((summary, body)),
        _ => None,
    }
}

/// `timer_<id> (<label>): <outcome>` without the ID, which means nothing to the reader.
fn timer_outcome(detail: &str) -> String {
    let Some((name, outcome)) = detail.rsplit_once(": ") else {
        return detail.to_owned();
    };
    match name.split_once(" (").and_then(|(_, label)| label.strip_suffix(')')) {
        Some(label) => format!("{label}: {outcome}"),
        None => outcome.to_owned(),
    }
}

fn sender_id(id: &str, no_comma: bool) -> bool {
    !id.is_empty()
        && !id.contains(|c: char| c.is_whitespace() || c == ']' || (no_comma && c == ','))
}

/// `X` or `X (Name)`.
fn split_sender(tail: &str, no_comma: bool) -> Option<(&str, Option<&str>)> {
    match tail.split_once(' ') {
        None => sender_id(tail, no_comma).then_some((tail, None)),
        Some((id, name)) => {
            let name = name.strip_prefix('(')?.strip_suffix(')')?;
            (sender_id(id, no_comma) && !name.contains('\n')).then_some((id, Some(name)))
        }
    }
}

fn strip_hint(body: &str, hint: &str) -> String {
    let trimmed = body.trim_end();
    match trimmed.strip_suffix(hint) {
        Some(head) => head.trim_end().to_owned(),
        None => body.to_owned(),
    }
}

// ── Antigravity timer prompt tails (`withoutAgyTimerTail`) ─────────────────

/// Hides the timer prompt tail agy records inside an assistant step. Requires the native
/// clock footer and a matching timer in the adjacent accepted delivery; the report stays a
/// separate row. Only applies when `provider` is `agy`. `accepted` says whether a row's
/// delivery was accepted (optimistic rows still pending or failed are not).
pub fn hide_agy_timer_tails(
    rows: &mut [ChatRow],
    provider: Option<&str>,
    accepted: impl Fn(&ChatRow) -> bool,
) {
    if provider != Some("agy") {
        return;
    }
    for i in 0..rows.len().saturating_sub(1) {
        let (head, tail) = rows.split_at_mut(i + 1);
        let next = &tail[0];
        if !accepted(next) {
            continue;
        }
        if let Some(text) = without_agy_timer_tail(&head[i], next) {
            head[i].text = text;
        }
    }
}

fn without_agy_timer_tail(message: &ChatRow, next: &ChatRow) -> Option<String> {
    if message.role != Role::Assistant
        || message.kind != MessageKind::Text
        || message.parent_id.is_some()
        || next.parent_id.is_some()
        || next.role != Role::User
        || next.kind != MessageKind::Text
    {
        return None;
    }
    let text = &message.text;
    let footer = agy_clock_footer(text)?;
    if !is_agent_report(&next.text) && !is_patterm_timer(&next.text) {
        return None;
    }
    let mut headers = timer_headers(&text[..footer]);
    let (start, id) = headers.next()?;
    if headers.next().is_some() {
        return None;
    }
    let before = &text[..start];
    let ends_blank = before
        .strip_suffix('\n')
        .map(|b| b.strip_suffix('\r').unwrap_or(b))
        .is_some_and(|b| b.ends_with('\n'));
    if !ends_blank || before.trim().is_empty() {
        return None;
    }
    let confirmed = timer_headers(&next.text)
        .any(|(at, other)| other == id && is_timer_paragraph(&next.text, at));
    (confirmed && is_timer_paragraph(text, start)).then(|| before.trim_end().to_owned())
}

/// Byte offset where the agy clock footer starts, when the text ends with one.
fn agy_clock_footer(text: &str) -> Option<usize> {
    fn line_break(s: &str) -> Option<&str> {
        let s = s.strip_suffix('\n')?;
        Some(s.strip_suffix('\r').unwrap_or(s))
    }
    let s = text.trim_end().strip_suffix("</ADDITIONAL_METADATA>")?;
    let s = line_break(s)?;
    let s = s.strip_suffix('.')?;
    let (s, stamp) = s.rsplit_once("The current local time is: ")?;
    if !is_iso_time(stamp) {
        return None;
    }
    let s = line_break(s)?.strip_suffix("<ADDITIONAL_METADATA>")?;
    let s = line_break(s)?.strip_suffix("</USER_REQUEST>")?;
    let s = s.strip_suffix('\n')?;
    Some(s.strip_suffix('\r').unwrap_or(s).len())
}

/// `\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})`.
fn is_iso_time(s: &str) -> bool {
    fn digits(s: &str, n: usize) -> Option<&str> {
        (s.len() >= n && s.as_bytes()[..n].iter().all(u8::is_ascii_digit)).then(|| &s[n..])
    }
    let parse = || -> Option<()> {
        let s = digits(s, 4)?.strip_prefix('-')?;
        let s = digits(s, 2)?.strip_prefix('-')?;
        let s = digits(s, 2)?.strip_prefix('T')?;
        let s = digits(s, 2)?.strip_prefix(':')?;
        let s = digits(s, 2)?.strip_prefix(':')?;
        let mut s = digits(s, 2)?;
        if let Some(frac) = s.strip_prefix('.') {
            let n = frac.bytes().take_while(u8::is_ascii_digit).count();
            if n == 0 {
                return None;
            }
            s = &frac[n..];
        }
        if s == "Z" {
            return Some(());
        }
        let s = s.strip_prefix(['+', '-'])?;
        let s = digits(s, 2)?.strip_prefix(':')?;
        digits(s, 2)?.is_empty().then_some(())
    };
    parse().is_some()
}

/// Every `[Patterm timer timer_<12 hex> (…): condition met]` line, with its byte offset
/// and timer id.
fn timer_headers(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0;
    text.split('\n').filter_map(move |raw| {
        let start = offset;
        offset += raw.len() + 1;
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let rest = line.strip_prefix("[Patterm timer ")?;
        let id = rest.get(..18)?;
        let hex = id.strip_prefix("timer_")?;
        if !hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return None;
        }
        let rest = &rest[18..];
        let ok = rest == ": condition met]"
            || rest
                .strip_prefix(" (")
                .and_then(|r| r.strip_suffix("): condition met]"))
                .is_some_and(|r| !r.contains('\r'));
        ok.then_some((start, id))
    })
}

/// `^\[report from ([^\s\]:]+): ([^\]]+)\](?:\r?\n|$)`.
fn is_agent_report(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("[report from ") else {
        return false;
    };
    let Some((id, rest)) = rest.split_once(':') else {
        return false;
    };
    if id.is_empty() || id.contains(|c: char| c.is_whitespace() || c == ']') {
        return false;
    }
    let Some((status, after)) = rest.strip_prefix(' ').and_then(|r| r.split_once(']')) else {
        return false;
    };
    !status.is_empty() && (after.is_empty() || after.starts_with('\n') || after.starts_with("\r\n"))
}

/// `PATTERM_MESSAGE` with kind `timer`.
fn is_patterm_timer(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("[Patterm timer") else {
        return false;
    };
    if rest.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    let line = match rest.split_once('\n') {
        Some((line, _)) => line.strip_suffix('\r').unwrap_or(line),
        None => rest,
    };
    line.ends_with(']')
}

/// Whether the header at `at` opens a top-level Markdown paragraph, so a literal header in
/// a fenced block or a quote doesn't count. Approximates markdown-it's block rules: the
/// header must sit outside any open fence, at the start of the text or after a blank line,
/// a closing fence, an ATX heading or a thematic break.
fn is_timer_paragraph(text: &str, at: usize) -> bool {
    let mut fence: Option<(u8, usize)> = None;
    let mut prev: Option<&str> = None;
    let mut prev_closed_fence = false;
    let lines: Vec<&str> = text[..at].split('\n').collect();
    // `text[..at]` ends with '\n' (or is empty), so the last item is empty.
    for raw in &lines[..lines.len() - 1] {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let marker = fence_marker(line);
        prev_closed_fence = false;
        match (fence, marker) {
            (Some((ch, len)), Some((mch, mlen, info)))
                if ch == mch && mlen >= len && info.trim().is_empty() =>
            {
                fence = None;
                prev_closed_fence = true;
            }
            (Some(_), _) => {}
            (None, Some((mch, mlen, _))) => fence = Some((mch, mlen)),
            (None, None) => {}
        }
        prev = Some(line);
    }
    if fence.is_some() {
        return false;
    }
    match prev {
        None => true,
        Some(line) => {
            let t = line.trim();
            t.is_empty() || prev_closed_fence || is_atx_heading(line) || is_thematic_break(line)
        }
    }
}

/// A fence opener or closer: up to three spaces, then three or more backticks or tildes.
fn fence_marker(line: &str) -> Option<(u8, usize, &str)> {
    let indent = line.bytes().take_while(|b| *b == b' ').count();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let ch = *rest.as_bytes().first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = rest.bytes().take_while(|b| *b == ch).count();
    let info = &rest[len..];
    (len >= 3 && !(ch == b'`' && info.contains('`'))).then_some((ch, len, info))
}

fn is_atx_heading(line: &str) -> bool {
    let indent = line.bytes().take_while(|b| *b == b' ').count();
    if indent > 3 {
        return false;
    }
    let rest = &line[indent..];
    let hashes = rest.bytes().take_while(|b| *b == b'#').count();
    (1..=6).contains(&hashes) && rest[hashes..].chars().next().is_none_or(|c| c == ' ' || c == '\t')
}

fn is_thematic_break(line: &str) -> bool {
    let indent = line.bytes().take_while(|b| *b == b' ').count();
    if indent > 3 {
        return false;
    }
    let rest: Vec<char> = line[indent..].chars().filter(|c| !c.is_whitespace()).collect();
    rest.len() >= 3 && matches!(rest[0], '-' | '*' | '_') && rest.iter().all(|c| *c == rest[0])
}

// ── Attachments (`normaliseTranscriptAttachments`) ─────────────────────────

/// Under a video in the user's row (`VideoAttachments.ts` `VIDEO_DETAIL`): the agent got
/// the file's path rather than the video itself.
pub const VIDEO_DETAIL: &str = "Video · sent to the agent as a file path";

pub(super) fn attachment(raw: &Map<String, Value>) -> Option<ChatAttachment> {
    let s = |k: &str| raw.get(k).and_then(Value::as_str).filter(|v| !v.is_empty());
    let kind_name = s("type").unwrap_or("");
    let path = s("path").or_else(|| s("uri"));
    let hash = s("sha256").filter(|h| super::images::valid_image_hash(h));
    let has_image_hash = hash.is_some();
    let name = s("name")
        .map(str::to_owned)
        .or_else(|| path.and_then(|p| p.rsplit(['/', '\\']).next()).map(str::to_owned))
        .or_else(|| has_image_hash.then(|| "Image".to_owned()))
        .filter(|n| !n.is_empty());
    if name.is_none() && path.is_none() {
        return None;
    }
    let mime = s("mime").unwrap_or("");
    let kind = if mime.starts_with("image/") || kind_name == "image" || kind_name == "localImage" {
        AttachmentKind::Image
    } else if matches!(kind_name, "mention" | "agent" | "skill") {
        AttachmentKind::Mention
    } else {
        AttachmentKind::File
    };
    // Both backends label a video `VIDEO_DETAIL`; older rows fall back to it too.
    let video = super::conversation::is_video_mime(mime).then_some(VIDEO_DETAIL);
    Some(ChatAttachment {
        sha256: hash.map(str::to_owned),
        name: name.unwrap_or_else(|| "Attachment".to_owned()),
        detail: s("detail").or(video).or(path).map(str::to_owned),
        kind,
        video: video.is_some(),
    })
}

// ── Tools (`buildTranscriptTool`) ──────────────────────────────────────────

fn apply_tool(row: &mut ChatRow, tool: &Tool) {
    let state = tool.state.clone().unwrap_or(Value::Null);
    let result = tool.result.clone().unwrap_or(Value::Null);
    let raw_input = tool
        .input
        .clone()
        .or_else(|| state.get("input").cloned())
        .unwrap_or(Value::Null);
    let empty = Map::new();
    let input = raw_input.as_object().unwrap_or(&empty);

    // Projected rows carry the output as their text; native ones in the result or state.
    if row.text.trim().is_empty() {
        if let Some(out) = first_str(&[
            result.get("output"),
            result.get("stdout"),
            result.get("stderr"),
            result.get("text"),
            state.get("output"),
            state.get("stdout"),
            state.get("stderr"),
        ]) {
            row.text = out.to_owned();
        } else if let Some(text) = result.as_str().filter(|t| !t.trim().is_empty()) {
            row.text = text.to_owned();
        }
    }
    let output = row.text.clone();

    let has_server = tool.server.is_some() || input.get("server").is_some_and(Value::is_string);
    let family = ToolFamily::classify(&tool.name, has_server);
    let status = tool_status(&state, &output);
    let mcp = (family == ToolFamily::Mcp).then(|| unwrap_mcp(tool, input));

    let handoff = (family == ToolFamily::Handoff).then(|| handoff(&tool.name, input, &result));
    let target = match &handoff {
        Some(h) => h.target.clone(),
        None => tool_target(family, input, &result, mcp.as_ref()),
    };
    let title = match &handoff {
        Some(h) => h.title.to_owned(),
        None if family == ToolFamily::Generic && !tool.name.is_empty() => tool.name.clone(),
        None => family.title().to_owned(),
    };

    row.tool_name = Some(tool.name.clone());
    row.tool_images = super::images::tool_media(tool).collect();
    row.tool_family = Some(family);
    // The tool's own title wins, as `ConversationToolRow.vue` reads `tool.title`.
    row.title = Some(title);
    row.tool_plan = handoff.and_then(|h| h.plan);
    row.tool_server = mcp.as_ref().and_then(|c| c.server.clone()).or(tool.server.clone());

    if family == ToolFamily::Shell {
        row.tool_command = first_str(&[
            input.get("command"),
            input.get("cmd"),
            input.get("CommandLine"),
        ])
        .map(str::to_owned);
        row.tool_exit_code = input
            .get("exitCode")
            .and_then(Value::as_i64)
            .or_else(|| shell_exit_code(&output))
            .filter(|code| *code != 0);
    }
    row.tool_duration_ms = input.get("durationMs").and_then(Value::as_i64);

    // File tools show the file name; the full path stays in the tooltip.
    let path_family = matches!(
        family,
        ToolFamily::Read
            | ToolFamily::List
            | ToolFamily::Edit
            | ToolFamily::Write
            | ToolFamily::Patch
    );
    row.tool_target = match (&target, path_family) {
        (Some(full), true) => {
            let base = basename(full);
            if base != *full {
                row.tool_full_path = Some(full.clone());
            }
            Some(base)
        }
        (t, _) => t.clone(),
    };

    row.tool_args = tool_args(family, input);
    if let Some(changes) = change_set(family, input, &state, &result) {
        row.tool_diff_add = Some(changes.additions);
        row.tool_diff_del = Some(changes.deletions);
        row.tool_patch = changes.patch;
    }

    let error = tool_error(&state, status == Status::Failed, &output);
    row.tool_error = error.filter(|e| e.trim() != output.trim());
    row.tool_running = status == Status::Running;
    row.tool_failed = status == Status::Failed || row.tool_exit_code.is_some();
    if !raw_input.is_null() {
        row.tool_args_json = Some(match raw_input.as_str() {
            Some(s) => s.to_owned(),
            None => serde_json::to_string_pretty(&raw_input).unwrap_or_default(),
        });
    }
    row.is_subagent = family == ToolFamily::Task;

    if let Some(call) = &mcp {
        let target = row.tool_target.as_deref().unwrap_or("");
        if status != Status::Failed && patterm_tool(target, &["notify_user", "notify.user"]) {
            row.is_notify_user = true;
            let s = |k: &str| call.args.get(k).and_then(Value::as_str).filter(|v| !v.is_empty());
            row.title = Some(s("title").unwrap_or("Needs your input").to_owned());
            row.notify_message = s("message").unwrap_or("").to_owned();
            row.notify_urgent = s("urgency") == Some("high");
            row.notify_routed = parsed_output(&output, &state)
                .and_then(|v| v.get("status").and_then(Value::as_str).map(str::to_owned))
                .as_deref()
                == Some("routed_to_parent");
        }
        if status == Status::Completed
            && patterm_tool(
                target,
                &[
                    "assistant_memory_read",
                    "assistant.memory.read",
                    "assistant_memory.read",
                    "assistant.memory_read",
                ],
            )
        {
            row.is_quiet_memory = quiet_memory_output(&output);
        }
        if status != Status::Failed && patterm_tool(target, &["figure_render", "figure.render"]) {
            row.figure = figure_create_from_call(&call.args, &result, &state, &output);
        }
        if status == Status::Completed
            && !row.tool_failed
            && patterm_tool(target, &["html_render", "html.render"])
        {
            row.html_figure_id = find_reply_value(&result, &state, &output, "ref", &|value| {
                let id = value.as_str()?.strip_prefix("[patterm_figure:")?.strip_suffix(']')?;
                crate::figure::valid_figure_id(id).then(|| id.to_owned())
            });
        }
        if status != Status::Failed && patterm_tool(target, &["execute"]) {
            row.execute_figures = executed_figures(&result, &state, &output);
        }
        // Patterm's own tools read as actions, not as "MCP". A request to the user keeps the
        // title it was given.
        if let Some(name) = own_tool(call.server.as_deref(), call.tool.as_deref())
            && !row.is_notify_user
            && !row.is_quiet_memory
        {
            row.title = Some(patterm_tools::title(name));
            row.tool_target = if name == "execute" {
                parsed_output(&output, &state).and_then(|reply| patterm_tools::executed(&reply))
            } else {
                let reply = parsed_output(&output, &state);
                patterm_tools::target(&call.args, reply.as_ref())
            };
            row.tool_args.extend(patterm_tools::recipient(&call.args));
            let reply = (status == Status::Completed).then(|| reply_text(&output, &state));
            row.tool_view = Some(patterm_tool_view::sections(name, &call.args, reply.as_deref()));
        }
    }
}

/// Parses a native `figure_render` call and its reply, mirroring Vue's
/// `figurePage` / `figureTemplate` / `figureId` extraction for the wrapper
/// shapes each harness uses.
fn figure_create_from_call(
    args: &Map<String, Value>,
    result: &Value,
    state: &Value,
    output: &str,
) -> Option<super::types::FigureCreate> {
    use super::types::{FigureCreate, FigureSource};
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())?
        .to_owned();
    let id = args
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| crate::figure::valid_figure_id(id))
        .map(str::to_owned)
        .or_else(|| {
            find_reply_value(result, state, output, "ref", &|value| {
                let reference = value.as_str()?;
                let id = reference.strip_prefix("[patterm_figure:")?.strip_suffix(']')?;
                crate::figure::valid_figure_id(id).then(|| id.to_owned())
            })
        })?;
    let template = args
        .get("template")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    let script = args
        .get("script")
        .and_then(Value::as_str)
        .filter(|script| !script.is_empty())
        .map(str::to_owned);
    if template.is_none() && script.is_none() {
        return None;
    }
    let template_ref = find_reply_value(result, state, output, "template", &|value| {
        let object = value.as_object()?;
        let name = object.get("name")?.as_str()?;
        let version = object.get("version")?.as_u64().and_then(|v| u32::try_from(v).ok())?;
        (version > 0 && !name.is_empty()).then(|| (name.to_owned(), version))
    });
    let source = if let Some(name) = template {
        let version = template_ref
            .filter(|(resolved, _)| *resolved == name)
            .map(|(_, version)| version)
            .or_else(|| {
                args.get("version")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .filter(|v| *v > 0)
            });
        FigureSource::Template {
            name,
            version,
            data: args.get("data").cloned().unwrap_or(Value::Null),
        }
    } else {
        FigureSource::Script {
            script: script.unwrap_or_default(),
        }
    };
    let sha256 = find_reply_value(result, state, output, "sha256", &|value| {
        let hash = value.as_str()?;
        super::figures::stored_hash(hash).then(|| hash.to_owned())
    });
    Some(FigureCreate {
        id,
        title,
        source,
        height: args.get("height").and_then(Value::as_i64),
        sha256,
    })
}

/// Figures a code-mode `execute` result listed, including the `kind: "native"`
/// entries Rune renders natively.
fn executed_figures(
    result: &Value,
    state: &Value,
    output: &str,
) -> Vec<super::types::FigureStoredRef> {
    let mut candidates = vec![result.clone(), state.clone()];
    if let Some(parsed) = parsed_output(output, state) {
        candidates.push(parsed);
    }
    for value in candidates {
        if let Some(found) = extract_execute_figures(&value, 0)
            && !found.is_empty()
        {
            return found;
        }
    }
    Vec::new()
}

fn extract_execute_figures(
    value: &Value,
    depth: usize,
) -> Option<Vec<super::types::FigureStoredRef>> {
    if depth > 8 || value.is_null() {
        return None;
    }
    if let Value::String(text) = value {
        if !text.contains("figures") {
            return None;
        }
        let parsed: Value = serde_json::from_str(text).ok()?;
        return extract_execute_figures(&parsed, depth + 1);
    }
    if let Value::Array(items) = value {
        for item in items {
            if let Some(found) = extract_execute_figures(item, depth + 1)
                && !found.is_empty()
            {
                return Some(found);
            }
        }
        return None;
    }
    let object = value.as_object()?;
    if object.get("ok").is_some_and(Value::is_boolean) {
        let entries = object.get("figures")?.as_array().cloned().unwrap_or_default();
        return Some(parse_execute_figure_refs(&entries));
    }
    for key in ["structuredContent", "content", "text", "result", "output"] {
        if let Some(nested) = object.get(key)
            && let Some(found) = extract_execute_figures(nested, depth + 1)
            && !found.is_empty()
        {
            return Some(found);
        }
    }
    None
}

fn parse_execute_figure_refs(entries: &[Value]) -> Vec<super::types::FigureStoredRef> {
    let mut out = Vec::new();
    for entry in entries {
        let Some(object) = entry.as_object() else {
            continue;
        };
        let Some(id) = object
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| crate::figure::valid_figure_id(id))
        else {
            continue;
        };
        let Some(sha256) = object
            .get("sha256")
            .and_then(Value::as_str)
            .filter(|hash| super::figures::stored_hash(hash))
        else {
            continue;
        };
        let kind = match object.get("kind").and_then(Value::as_str) {
            Some("native") => super::types::FigureKind::Native,
            Some("mcp_app") => super::types::FigureKind::McpApp,
            _ => super::types::FigureKind::LegacyHtml,
        };
        out.push(super::types::FigureStoredRef {
            id: id.to_owned(),
            sha256: sha256.to_owned(),
            kind,
        });
    }
    out
}

fn find_reply_value<T>(
    result: &Value,
    state: &Value,
    output: &str,
    key: &str,
    accept: &impl Fn(&Value) -> Option<T>,
) -> Option<T> {
    if !result.is_null()
        && let Some(found) = find_in_reply(result, key, 0, accept)
    {
        return Some(found);
    }
    if !state.is_null()
        && let Some(found) = find_in_reply(state, key, 0, accept)
    {
        return Some(found);
    }
    parsed_output(output, state).and_then(|parsed| find_in_reply(&parsed, key, 0, accept))
}

/// Finds `key`'s accepted value in a tool reply, unwrapping JSON text, MCP
/// content arrays and Codex's nested `result`/`output` wrappers.
fn find_in_reply<T>(
    value: &Value,
    key: &str,
    depth: usize,
    accept: &impl Fn(&Value) -> Option<T>,
) -> Option<T> {
    if depth > 8 || value.is_null() {
        return None;
    }
    if let Value::String(text) = value {
        if !text.contains(key) {
            return None;
        }
        let parsed: Value = serde_json::from_str(text).ok()?;
        return find_in_reply(&parsed, key, depth + 1, accept);
    }
    if let Value::Array(items) = value {
        for item in items {
            if let Some(found) = find_in_reply(item, key, depth + 1, accept) {
                return Some(found);
            }
        }
        return None;
    }
    let object = value.as_object()?;
    if let Some(candidate) = object.get(key)
        && let Some(found) = accept(candidate)
    {
        return Some(found);
    }
    for nested_key in ["structuredContent", "content", "text", "result", "output"] {
        if let Some(nested) = object.get(nested_key)
            && let Some(found) = find_in_reply(nested, key, depth + 1, accept)
        {
            return Some(found);
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    Pending,
    Running,
    Failed,
    Completed,
}

fn tool_status(state: &Value, output: &str) -> Status {
    let raw = state
        .as_str()
        .or_else(|| state.get("status").and_then(Value::as_str))
        .unwrap_or("")
        .to_ascii_lowercase();
    let fallback = if output.is_empty() {
        Status::Pending
    } else {
        Status::Completed
    };
    if raw.is_empty() {
        return fallback;
    }
    if raw.contains("progress")
        || matches!(raw.as_str(), "running" | "streaming" | "pending" | "started")
    {
        Status::Running
    } else if raw.contains("fail") || raw.contains("error") {
        Status::Failed
    } else if raw.contains("complete") || raw.contains("success") || raw == "done" || raw == "ended"
    {
        Status::Completed
    } else {
        fallback
    }
}

fn first_str<'a>(values: &[Option<&'a Value>]) -> Option<&'a str> {
    values.iter().flatten().filter_map(|v| v.as_str()).find(|s| !s.is_empty())
}

fn basename(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
        .to_owned()
}

/// `^Exit code (\d+)` at the start of a command's output.
fn shell_exit_code(output: &str) -> Option<i64> {
    let rest = output.strip_prefix("Exit code ")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let after = &rest[digits.len()..];
    if digits.is_empty()
        || !(after.is_empty() || after.starts_with('\n') || after.starts_with('\r'))
    {
        return None;
    }
    digits.parse().ok()
}

struct Handoff {
    title: &'static str,
    target: Option<String>,
    plan: Option<String>,
}

fn handoff(name: &str, input: &Map<String, Value>, result: &Value) -> Handoff {
    let entering = patterm_protocol::tool_family::normalize_tool_key(name) == "enterplanmode";
    let plan = (!entering)
        .then(|| first_str(&[input.get("plan"), result.get("plan")]).map(str::to_owned))
        .flatten();
    let reason = first_str(&[
        input.get("reason"),
        input.get("summary"),
        input.get("message"),
    ]);
    let first_line = |v: &str| {
        v.lines()
            .map(|l| l.trim_start_matches('#').trim())
            .find(|l| !l.is_empty())
            .map(|l| {
                if l.chars().count() > 120 {
                    format!("{}…", l.chars().take(117).collect::<String>())
                } else {
                    l.to_owned()
                }
            })
    };
    let target = reason.or(plan.as_deref()).and_then(first_line).or_else(|| {
        first_str(&[input.get("planFilePath"), input.get("filePath")]).map(str::to_owned)
    });
    Handoff {
        title: if entering {
            "Enter plan mode"
        } else {
            "Exit plan mode"
        },
        target,
        plan,
    }
}

struct McpCall {
    server: Option<String>,
    tool: Option<String>,
    args: Map<String, Value>,
}

fn mcp_name_parts(name: &str) -> (Option<String>, Option<String>) {
    if let Some(rest) = name.strip_prefix("mcp__")
        && let Some((server, tool)) = rest.split_once("__")
        && !server.is_empty()
        && !tool.is_empty()
    {
        return (Some(server.to_owned()), Some(tool.to_owned()));
    }
    if let Some(tool) = name.strip_prefix("mcp_patterm_").filter(|t| !t.is_empty()) {
        return (Some("patterm".to_owned()), Some(tool.to_owned()));
    }
    if let Some(tool) = name.strip_prefix("mcp_").filter(|t| !t.is_empty()) {
        return (None, Some(tool.to_owned()));
    }
    if let Some(tool) = opencode_bridge_tool(name) {
        return (Some("patterm".to_owned()), Some(tool.to_owned()));
    }
    if name.to_ascii_lowercase().starts_with("patterm")
        && let Some(idx) = name.find([':', '.'])
    {
        let server = &name[..idx];
        let tool = name[idx + 1..].trim_start();
        if server.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') && !tool.is_empty() {
            return (Some(server.to_owned()), Some(tool.to_owned()));
        }
    }
    (None, None)
}

fn json_args(value: Option<&Value>) -> Map<String, Value> {
    let parsed = match value {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(v) => Some(v.clone()),
        None => None,
    };
    let mut map = match parsed {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    map.remove("toolSummary");
    map
}

/// The tool, when Patterm's own server has it. Codex can know another server as
/// `patterm_<name>`, so only the exact name counts.
fn own_tool<'a>(server: Option<&str>, tool: Option<&'a str>) -> Option<&'a str> {
    tool.filter(|_| server.is_some_and(|server| server.eq_ignore_ascii_case("patterm")))
}

/// The title of a saved call to one of Patterm's own tools, from its raw name.
pub(super) fn own_tool_title(name: &str) -> Option<String> {
    let (server, tool) = mcp_name_parts(name);
    own_tool(server.as_deref(), tool.as_deref()).map(patterm_tools::title)
}

fn is_patterm_server(server: &str) -> bool {
    server.to_ascii_lowercase().starts_with("patterm")
        && server.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

fn unwrap_mcp(tool: &Tool, input: &Map<String, Value>) -> McpCall {
    let (name_server, name_tool) = mcp_name_parts(&tool.name);
    let s = |k: &str| {
        input
            .get(k)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let server = tool
        .server
        .clone()
        .or(name_server)
        .or_else(|| s("server"))
        .or_else(|| s("ServerName"));
    let parts_tool = name_tool.is_some() || tool.tool.is_some();
    let mut call_tool = tool
        .tool
        .clone()
        .or(name_tool)
        .or_else(|| s("tool"))
        .or_else(|| s("ToolName"))
        .or_else(|| s("name"));
    let wrapped = !parts_tool
        && (input.get("server").is_some_and(Value::is_string)
            || input.get("ServerName").is_some_and(Value::is_string));
    let mut args = if wrapped {
        json_args(
            input
                .get("arguments")
                .or_else(|| input.get("Arguments"))
                .or_else(|| input.get("args"))
                .or_else(|| input.get("input")),
        )
    } else {
        let mut m = input.clone();
        m.remove("toolSummary");
        m
    };
    if server.as_deref().is_some_and(is_patterm_server)
        && call_tool.as_deref() == Some("call")
        && let Some(inner) = args.get("tool").and_then(Value::as_str).filter(|t| !t.is_empty())
    {
        call_tool = Some(inner.to_owned());
        args = json_args(args.get("arguments").or_else(|| args.get("args")));
    }
    McpCall {
        server,
        tool: call_tool,
        args,
    }
}

/// `patterm[\w-]*: <tool>` for one of `tools`.
fn patterm_tool(target: &str, tools: &[&str]) -> bool {
    let Some((server, tool)) = target.split_once(':') else {
        return false;
    };
    is_patterm_server(server) && tools.iter().any(|t| tool.trim().eq_ignore_ascii_case(t))
}

fn tool_target(
    family: ToolFamily,
    input: &Map<String, Value>,
    result: &Value,
    mcp: Option<&McpCall>,
) -> Option<String> {
    let g = |k: &str| input.get(k);
    let found = match family {
        ToolFamily::Shell => first_str(&[g("command"), g("cmd"), g("CommandLine")]),
        ToolFamily::Read
        | ToolFamily::List
        | ToolFamily::Edit
        | ToolFamily::Write
        | ToolFamily::Patch => first_str(&[
            g("file_path"),
            g("filePath"),
            g("path"),
            g("Path"),
            g("file"),
            g("target_file"),
            result.get("filePath"),
        ]),
        ToolFamily::Glob | ToolFamily::Grep => {
            first_str(&[g("pattern"), g("query"), g("glob"), g("regex")])
        }
        ToolFamily::Web => first_str(&[g("url"), g("query")]),
        ToolFamily::Task => first_str(&[
            g("description"),
            g("Role"),
            g("role"),
            g("Description"),
            g("prompt"),
            g("Prompt"),
            g("task"),
            g("title"),
            g("Title"),
            g("workflowName"),
            g("brief"),
            g("name"),
            g("action"),
        ]),
        ToolFamily::Skill => first_str(&[g("skill"), g("name"), g("id")]),
        ToolFamily::Mcp => {
            let call = mcp?;
            let joined: Vec<&str> =
                [call.server.as_deref(), call.tool.as_deref()].into_iter().flatten().collect();
            return (!joined.is_empty()).then(|| joined.join(": "));
        }
        ToolFamily::Todo => {
            return checklist_summary(input);
        }
        _ => first_str(&[
            g("path"),
            g("Path"),
            g("name"),
            g("query"),
            g("command"),
            g("CommandLine"),
            g("description"),
            g("Description"),
            g("Role"),
            g("target"),
            g("reason"),
            g("task_id"),
        ]),
    };
    found.map(str::to_owned)
}

/// `3/5 done · current step` (`checklistSummary`).
fn checklist_summary(input: &Map<String, Value>) -> Option<String> {
    let items = ["todos", "plan", "steps"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_array))?;
    let mut total = 0;
    let mut done = 0;
    let mut failed = 0;
    let mut current: Option<String> = None;
    for item in items {
        let text = first_str(&[
            item.get("content"),
            item.get("step"),
            item.get("subject"),
            item.get("title"),
            item.get("text"),
        ]);
        let Some(text) = text else { continue };
        total += 1;
        let status: String = item
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .filter(char::is_ascii_alphabetic)
            .collect::<String>()
            .to_ascii_lowercase();
        match status.as_str() {
            "completed" | "done" => done += 1,
            "failed" | "error" => failed += 1,
            "inprogress" if current.is_none() => {
                current = Some(first_str(&[item.get("activeForm")]).unwrap_or(text).to_owned());
            }
            _ => {}
        }
    }
    if total == 0 {
        return None;
    }
    let detail = if failed > 0 {
        format!(" · {failed} failed")
    } else if let Some(c) = current {
        format!(" · {c}")
    } else {
        String::new()
    };
    Some(format!("{done}/{total} done{detail}"))
}

fn tool_args(family: ToolFamily, input: &Map<String, Value>) -> Vec<String> {
    let num = |k: &str| input.get(k).and_then(Value::as_i64);
    let mut args = Vec::new();
    match family {
        ToolFamily::Read => {
            let offset = num("offset").or_else(|| num("line")).or_else(|| num("StartLine"));
            match (offset, num("EndLine"), num("limit")) {
                (Some(o), Some(end), _) => args.push(format!("lines {o}-{end}")),
                (Some(o), None, Some(limit)) => args.push(format!("lines {o}-{}", o + limit)),
                (Some(o), None, None) => args.push(format!("from line {o}")),
                _ => {}
            }
        }
        ToolFamily::Grep | ToolFamily::Glob => {
            if let Some(include) = first_str(&[input.get("include"), input.get("path")]) {
                args.push(include.to_owned());
            }
        }
        ToolFamily::Task => {
            if let Some(agent) = first_str(&[
                input.get("agent"),
                input.get("subagent_type"),
                input.get("TypeName"),
                input.get("typeName"),
            ]) {
                args.push(agent.to_owned());
            }
            if let Some(model) = first_str(&[input.get("Model"), input.get("model")])
                && model != "inherit"
            {
                args.push(model.to_owned());
            }
        }
        _ => {}
    }
    args
}

struct ChangeSet {
    patch: Option<String>,
    additions: usize,
    deletions: usize,
}

fn change_set(
    family: ToolFamily,
    input: &Map<String, Value>,
    state: &Value,
    result: &Value,
) -> Option<ChangeSet> {
    if !matches!(family, ToolFamily::Edit | ToolFamily::Write | ToolFamily::Patch) {
        return None;
    }
    let metadata = state.get("metadata").unwrap_or(&Value::Null);
    let mut patches: Vec<String> = Vec::new();
    let mut named = false;
    if let Some(changes) = input.get("changes").and_then(Value::as_array).filter(|c| !c.is_empty())
    {
        for change in changes {
            let path = first_str(&[change.get("path"), change.get("file")]);
            named |= path.is_some();
            if let Some(p) =
                first_str(&[change.get("diff"), change.get("patch")]).and_then(extract_unified_diff)
            {
                patches.push(with_file_header(p, path));
            }
        }
    } else {
        named |= first_str(&[
            input.get("file_path"),
            input.get("filePath"),
            input.get("path"),
            input.get("file"),
        ])
        .is_some();
        if let Some(p) = first_str(&[
            input.get("diff"),
            input.get("patch"),
            metadata.get("diff"),
            metadata.get("patch"),
        ])
        .and_then(extract_unified_diff)
        {
            patches.push(p);
        }
    }
    if patches.is_empty() {
        let direct = first_str(&[
            result.get("gitDiff"),
            result.get("structuredPatch").filter(|v| v.is_string()),
        ])
        .and_then(extract_unified_diff);
        let structured = result
            .get("structuredPatch")
            .and_then(Value::as_array)
            .and_then(|hunks| synthesize_patch(hunks));
        if let Some(p) = direct.or(structured) {
            patches.push(p);
        }
        named |= first_str(&[result.get("filePath")]).is_some();
    }
    if patches.is_empty() && !named {
        return None;
    }
    let (mut additions, mut deletions) = (0, 0);
    for p in &patches {
        let (a, d) = diff_change_counts(p);
        additions += a;
        deletions += d;
    }
    Some(ChangeSet {
        patch: (!patches.is_empty()).then(|| patches.join("\n")),
        additions,
        deletions,
    })
}

fn extract_unified_diff(value: &str) -> Option<String> {
    let lines: Vec<&str> = value.split('\n').collect();
    let start = lines.iter().position(|l| l.starts_with("@@") || l.starts_with("diff --git "))?;
    if !lines.iter().any(|l| l.starts_with("@@")) {
        return None;
    }
    Some(lines[start..].join("\n").trim_end_matches(['\r', '\n']).to_owned())
}

/// Bare hunks for one file of a multi-file change get git headers naming it, so the inline
/// diff can title each file and colour it by its language (`filesPatch` in `toolDetail.ts`).
fn with_file_header(patch: String, path: Option<&str>) -> String {
    let Some(path) = path.map(|p| p.trim_start_matches('/')).filter(|p| !p.is_empty()) else {
        return patch;
    };
    if patch.starts_with("diff --git ") {
        return patch;
    }
    format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n{patch}")
}

fn synthesize_patch(hunks: &[Value]) -> Option<String> {
    let mut lines = Vec::new();
    for hunk in hunks {
        let n = |k: &str| hunk.get(k).and_then(Value::as_i64);
        let (Some(os), Some(ol), Some(ns), Some(nl)) =
            (n("oldStart"), n("oldLines"), n("newStart"), n("newLines"))
        else {
            return None;
        };
        let body: Vec<&str> = hunk
            .get("lines")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if body.is_empty() {
            return None;
        }
        lines.push(format!("@@ -{os},{ol} +{ns},{nl} @@"));
        for line in body {
            if line.starts_with([' ', '+', '-', '\\']) {
                lines.push(line.to_owned());
            } else {
                lines.push(format!(" {line}"));
            }
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

pub fn diff_change_counts(patch: &str) -> (usize, usize) {
    let (mut add, mut del) = (0, 0);
    // `---`/`+++` name files outside a hunk, or as a `---`, `+++`, `@@` run starting the next
    // file; otherwise they are a removed `-- …` or an added `++ …` line (an SQL comment).
    let lines: Vec<&str> = patch.lines().collect();
    let mut in_hunk = false;
    let mut skip = 0;
    for (i, line) in lines.iter().enumerate() {
        if skip > 0 {
            skip -= 1;
            continue;
        }
        if line.starts_with("diff --git ") {
            in_hunk = false;
            continue;
        }
        if line.starts_with("@@") {
            in_hunk = true;
            continue;
        }
        if !in_hunk && (line.starts_with("+++") || line.starts_with("---")) {
            continue;
        }
        if line.starts_with("--- ")
            && lines.get(i + 1).is_some_and(|n| n.starts_with("+++ "))
            && lines.get(i + 2).is_some_and(|n| n.starts_with("@@"))
        {
            skip = 1;
            continue;
        }
        if line.starts_with('+') {
            add += 1;
        } else if line.starts_with('-') {
            del += 1;
        }
    }
    (add, del)
}

fn tool_error(state: &Value, failed: bool, output: &str) -> Option<String> {
    let error = state.get("error");
    let message = first_str(&[error.and_then(|e| e.get("message")), error]);
    match message {
        Some(m) => Some(m.to_owned()),
        None => (failed && !output.is_empty()).then(|| output.to_owned()),
    }
}

/// The tool's output as text, without Antigravity's times and unwrapping MCP
/// `content[].text`.
fn reply_text(output: &str, state: &Value) -> String {
    let mut text = if output.trim().is_empty() {
        state.get("output").and_then(Value::as_str).unwrap_or("")
    } else {
        output
    };
    for header in ["Created At:", "Completed At:"] {
        if text.starts_with(header) {
            text = text.split_once('\n').map(|(_, r)| r).unwrap_or("");
        }
    }
    let content = serde_json::from_str::<Value>(text.trim()).ok().and_then(|reply| {
        let content = reply.get("content")?.as_array()?;
        let parts: Vec<&str> = content.iter().filter_map(|c| c.get("text")?.as_str()).collect();
        (!parts.is_empty()).then(|| parts.join("\n"))
    });
    content.unwrap_or_else(|| text.to_owned())
}

/// The tool's output as JSON (`parseToolOutput`).
fn parsed_output(output: &str, state: &Value) -> Option<Value> {
    serde_json::from_str(reply_text(output, state).trim()).ok()
}

/// Memory off, or no changes since the agent's revision (`isQuietMemoryRead`).
fn quiet_memory_output(output: &str) -> bool {
    let compact: String = output.split_whitespace().collect();
    if compact.contains("\"enabled\":false") {
        return true;
    }
    let mut rest = output;
    while let Some(idx) = rest.find("[Memory changes ") {
        let tail = &rest[idx + "[Memory changes ".len()..];
        let from: String = tail.chars().take_while(char::is_ascii_digit).collect();
        if !from.is_empty() {
            let after = &tail[from.len()..];
            if let Some(to_tail) = after.strip_prefix(" → ")
                && to_tail.starts_with(&format!("{from}."))
            {
                return true;
            }
        }
        rest = tail;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use patterm_protocol::conversation::NoticeLevel;
    use serde_json::json;

    fn user(text: &str) -> Message {
        Message::new("u1", Role::User, MessageKind::Text, text)
    }

    fn tool_msg(name: &str, input: Value, state: Value, text: &str) -> Message {
        let mut tool = Tool::new(name);
        tool.input = Some(input);
        tool.state = Some(state);
        Message {
            tool: Some(tool),
            ..Message::new("t1", Role::Assistant, MessageKind::Tool, text)
        }
    }

    #[test]
    fn plain_user_text_has_user_sender() {
        assert_eq!(from_message(user("hello"), false).sender, RowSender::User);
        assert_eq!(
            from_message(user("[not a header]\nbody"), false).sender,
            RowSender::User
        );
    }

    #[test]
    fn agent_headers_parse_like_transcript_projection() {
        let row = from_message(
            user(
                "[message from process_7]\nHi there\n(Reply with send_message target_process_id \"assistant\".)",
            ),
            false,
        );
        match row.sender {
            RowSender::Agent {
                name,
                process_id,
                status,
                body,
                ..
            } => {
                assert_eq!(process_id, "process_7");
                assert_eq!(name, "process_7");
                assert_eq!(status, None);
                assert_eq!(body, "Hi there");
            }
            other => panic!("expected agent, got {other:?}"),
        }

        let report = sender_of("[report from process_3: completed]\nAll done");
        assert!(matches!(
            report,
            RowSender::Agent { ref status, ref body, .. } if status.as_deref() == Some("completed") && body == "All done"
        ));

        let named =
            sender_of("[agent message from process_9 (Reviewer), not the user]\nLooks good");
        assert!(matches!(named, RowSender::Agent { ref name, .. } if name == "Reviewer"));

        let close = sender_of(
            "[Close requested by process_2 (Builder)]\nFinished\nClose it with close_process once its work is settled, or send it follow-ups with send_message.",
        );
        assert!(matches!(
            close,
            RowSender::Agent { close_requested: true, ref body, .. } if body == "Finished"
        ));

        let failure = sender_of("[Failure reported by process_4]\nBoom");
        assert!(
            matches!(failure, RowSender::Agent { ref status, .. } if status.as_deref() == Some("failure"))
        );

        // `Notification from` needs `process_<n> (` after it.
        assert_eq!(sender_of("[Notification from someone]\nx"), RowSender::User);
    }

    #[test]
    fn patterm_headers_parse_with_label_and_summary() {
        match sender_of("[Patterm timer timer_abc: condition met]\nReviewer reported") {
            RowSender::Patterm {
                label,
                summary,
                body,
            } => {
                assert_eq!(label, "Timer");
                assert_eq!(summary, "condition met");
                assert_eq!(body, "Reviewer reported");
            }
            other => panic!("expected patterm, got {other:?}"),
        }
        match sender_of("[Patterm focus digest]\nThree things happened\nmore") {
            RowSender::Patterm { label, summary, .. } => {
                assert_eq!(label, "Focus digest");
                assert_eq!(summary, "Three things happened");
            }
            other => panic!("expected patterm, got {other:?}"),
        }
        for (header, expected) in [
            ("timer timer_abc (CI: main): time elapsed", "CI: main: time elapsed"),
            (
                "wait_for_pattern timer_abc (server up): matched",
                "server up: matched",
            ),
        ] {
            assert!(matches!(
                sender_of(&format!("[Patterm {header}]")),
                RowSender::Patterm { label, summary, .. } if label == "Timer" && summary == expected
            ));
        }
        assert_eq!(sender_of("[Patterm timers]\nx"), RowSender::User);
    }

    #[test]
    fn shell_tool_carries_command_exit_code_and_failure() {
        let row = from_message(
            tool_msg(
                "Bash",
                json!({"command": "cargo test"}),
                json!({"status": "completed"}),
                "Exit code 101\nfailed",
            ),
            false,
        );
        assert_eq!(row.title.as_deref(), Some("Bash"));
        assert_eq!(row.tool_family, Some(ToolFamily::Shell));
        assert_eq!(row.tool_command.as_deref(), Some("cargo test"));
        assert_eq!(row.tool_exit_code, Some(101));
        assert!(row.tool_failed);
        assert!(!row.tool_running);
    }

    #[test]
    fn running_read_shows_basename_with_full_path() {
        let row = from_message(
            tool_msg(
                "Read",
                json!({"file_path": "/repo/src/lib.rs", "offset": 10, "limit": 20}),
                json!("running"),
                "",
            ),
            false,
        );
        assert!(row.tool_running);
        assert_eq!(row.tool_target.as_deref(), Some("lib.rs"));
        assert_eq!(row.tool_full_path.as_deref(), Some("/repo/src/lib.rs"));
        assert_eq!(row.tool_args, vec!["lines 10-30".to_owned()]);
    }

    #[test]
    fn edit_counts_diff_lines() {
        let row = from_message(
            tool_msg(
                "Edit",
                json!({"file_path": "a.rs", "diff": "--- a\n+++ b\n@@ -1,2 +1,2 @@\n-old\n+new\n+more\n"}),
                json!({"status": "completed"}),
                "ok",
            ),
            false,
        );
        assert_eq!(row.tool_diff_add, Some(2));
        assert_eq!(row.tool_diff_del, Some(1));
        assert!(row.tool_patch.as_deref().unwrap().starts_with("@@"));
    }

    #[test]
    fn multi_file_changes_keep_each_files_name_and_counts() {
        let row = from_message(
            tool_msg(
                "apply_patch",
                json!({"changes": [
                    {"path": "/repo/a.rs", "diff": "@@ -1 +1 @@\n-x\n+y\n"},
                    {"path": "b.sql", "diff": "--- a/b.sql\n+++ b/b.sql\n@@ -1,2 +1,2 @@\n--- old note\n+++ counter\n keep\n"},
                ]}),
                json!({"status": "completed"}),
                "ok",
            ),
            false,
        );
        let patch = row.tool_patch.as_deref().expect("patch");
        assert!(patch.starts_with(
            "diff --git a/repo/a.rs b/repo/a.rs\n--- a/repo/a.rs\n+++ b/repo/a.rs\n@@"
        ));
        assert!(patch.contains("diff --git a/b.sql b/b.sql\n"));
        // `--- old note` and `+++ counter` inside the hunk are changes, not file headers.
        assert_eq!((row.tool_diff_add, row.tool_diff_del), (Some(2), Some(2)));
    }

    #[test]
    fn change_counts_skip_only_file_headers() {
        let patch = "@@ -1 +1 @@\n-a\n+b\n--- a/next\n+++ b/next\n@@ -1 +1 @@\n--- sql comment\n+c";
        assert_eq!(diff_change_counts(patch), (2, 2));
        assert_eq!(diff_change_counts("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b"), (1, 1));
    }

    #[test]
    fn notify_user_and_quiet_memory_are_flagged() {
        let notify = from_message(
            tool_msg(
                "mcp__patterm__notify_user",
                json!({"title": "Pick a plan", "message": "A or B?", "urgency": "high"}),
                json!({"status": "completed"}),
                "{\"status\":\"routed_to_parent\"}",
            ),
            false,
        );
        assert!(notify.is_notify_user);
        assert!(notify.notify_urgent);
        assert!(notify.notify_routed);
        assert_eq!(notify.title.as_deref(), Some("Pick a plan"));
        assert_eq!(notify.notify_message, "A or B?");

        let quiet = from_message(
            tool_msg(
                "patterm_0123456789ab_assistant_memory_read",
                json!({"since_revision": 5}),
                json!({"status": "completed"}),
                "[Memory changes 5 → 5. Nothing new.]",
            ),
            false,
        );
        assert!(quiet.is_quiet_memory);

        for (name, input, title, target) in [
            (
                "mcp__patterm__spawn_agent",
                json!({"name": "Reviewer", "prompt": "Review it"}),
                "Spawn Agent",
                "Reviewer",
            ),
            (
                "patterm_0123456789ab_send_message",
                json!({"target_process_id": "process_1", "message": "\nRebase first\nthen test"}),
                "Message Agent",
                "Rebase first",
            ),
        ] {
            let row =
                from_message(tool_msg(name, input, json!({"status": "completed"}), "{}"), false);
            assert_eq!(row.title.as_deref(), Some(title));
            assert_eq!(row.tool_target.as_deref(), Some(target));
        }
        let external = from_message(
            tool_msg(
                "mcp__railway__list_projects",
                json!({}),
                json!({"status": "completed"}),
                "{}",
            ),
            false,
        );
        assert_eq!(external.title.as_deref(), Some("MCP"));
        let aliased = from_message(
            tool_msg(
                "mcp__patterm_docs__list_issues",
                json!({}),
                json!({"status": "completed"}),
                "{}",
            ),
            false,
        );
        assert_eq!(aliased.title.as_deref(), Some("MCP"));
        assert_eq!(
            own_tool_title("mcp__patterm__todo_list").as_deref(),
            Some("List Todos")
        );
        assert_eq!(own_tool_title("Read"), None);
        assert_eq!(external.tool_target.as_deref(), Some("railway: list_projects"));
        assert_eq!(quiet.tool_target.as_deref(), Some("patterm: assistant_memory_read"));
    }

    #[test]
    fn notice_level_times_parent_and_attachments_carry_over() {
        let mut notice = Message::notice("n1", NoticeLevel::Warning, "Retrying");
        notice.created_at = Some("2026-12-11T10:00:00Z".into());
        notice.completed_at = Some("2026-12-11T10:00:05Z".into());
        notice.parent_id = Some("t0".into());
        let row = from_message(notice, false);
        assert_eq!(row.level, Some(NoticeLevel::Warning));
        assert_eq!(row.created_at.as_deref(), Some("2026-12-11T10:00:00Z"));
        assert_eq!(row.parent_id.as_deref(), Some("t0"));

        let mut m = user("see attached");
        let mut a = Map::new();
        a.insert("type".into(), json!("image"));
        a.insert("path".into(), json!("/tmp/shot.png"));
        m.attachments.push(a);
        let row = from_message(m, false);
        assert_eq!(row.attachments.len(), 1);
        assert_eq!(row.attachments[0].name, "shot.png");
        assert_eq!(row.attachments[0].kind, AttachmentKind::Image);
    }

    fn agy_rows(assistant: &str, next: Option<&str>) -> Vec<ChatRow> {
        let mut rows = vec![ChatRow {
            id: "a".into(),
            role: Role::Assistant,
            text: assistant.into(),
            ..ChatRow::default()
        }];
        if let Some(text) = next {
            rows.push(from_message(
                Message::new("u", Role::User, MessageKind::Text, text),
                false,
            ));
        }
        rows
    }

    fn hidden(assistant: &str, next: Option<&str>, provider: Option<&str>) -> String {
        let mut rows = agy_rows(assistant, next);
        hide_agy_timer_tails(&mut rows, provider, |_| true);
        rows.remove(0).text
    }

    #[test]
    fn agy_timer_tails_are_hidden_like_transcript_projection() {
        let header = "[Patterm timer timer_123456abcdef (watch reviewers): condition met]";
        let reply = "The checks passed. Ready for verification.";
        let callback =
            format!("{header}\n- process_7: reported completed\nRead the result and re-arm.");
        let footer = "\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-12-08T17:00:08+01:00.\n</ADDITIONAL_METADATA>";
        let contaminated = format!("{reply}\n\n{callback}{footer}");
        let report = format!(
            "[report from process_7: completed]\nReviewer report for process_7.\n\n{header}\n- process_7: still working"
        );

        let mut rows = agy_rows(&contaminated, Some(&report));
        hide_agy_timer_tails(&mut rows, Some("agy"), |_| true);
        assert_eq!(rows[0].text, reply);
        assert_eq!(rows[1].text, report);
        assert!(matches!(rows[1].sender, RowSender::Agent { .. }));

        // A bare timer delivery confirms it too, and stays a Patterm row.
        let mut rows = agy_rows(&contaminated, Some(&callback));
        hide_agy_timer_tails(&mut rows, Some("agy"), |_| true);
        assert_eq!(rows[0].text, reply);
        assert!(matches!(rows[1].sender, RowSender::Patterm { .. }));

        // Other providers keep the text.
        assert_eq!(hidden(&contaminated, Some(&report), Some("claude")), contaminated);
        assert_eq!(hidden(&contaminated, Some(&report), None), contaminated);

        // An unaccepted delivery does not confirm it.
        let mut rows = agy_rows(&contaminated, Some(&report));
        hide_agy_timer_tails(&mut rows, Some("agy"), |r| r.id != "u");
        assert_eq!(rows[0].text, contaminated);

        let other_timer = report.replace("123456abcdef", "ffffffffffff");
        let ordinary = format!("Ordinary user input\n\n{callback}");
        let fenced_report =
            format!("[report from process_7: completed]\n\n```text\n{callback}\n```");
        let no_footer = format!("{reply}\n\n{callback}");
        let continued = format!("{contaminated}\nContinued reply.");
        let fenced = format!("Example:\n\n```text\n\n{callback}{footer}");
        let quoted = format!("Example:\n\n> \n> {}{footer}", callback.replace('\n', "\n> "));
        let cases: [(&str, Option<&str>); 9] = [
            (&contaminated, None),
            (&contaminated, Some(&other_timer)),
            (&contaminated, Some(&ordinary)),
            (&contaminated, Some(&fenced_report)),
            (&no_footer, Some(&report)),
            (&continued, Some(&report)),
            (&fenced, Some(&report)),
            (&quoted, Some(&report)),
            // Nothing before the header.
            (&format!("{callback}{footer}"), Some(&report)),
        ];
        for (text, next) in cases {
            assert_eq!(hidden(text, next, Some("agy")), text, "{text:?}");
        }
    }

    #[test]
    fn finished_turns_patterm_added_are_not_the_senders_words() {
        let added = "[Patterm finished turns since your last turn.]\n- A / Worker (process process_1): Finished its turn\n[End of finished turns]";
        let row = from_message(user(&format!("What's new?\n\n{added}")), false);
        assert_eq!((row.text.as_str(), row.sender), ("What's new?", RowSender::User));
        let report = format!("[report from process_7: completed]\nDone\n\n{added}");
        assert!(matches!(
            from_message(user(&report), false).sender,
            RowSender::Agent { ref body, .. } if body == "Done"
        ));
        let path = "/data/uploads/a.zip";
        assert_eq!(
            from_message(user(&format!("Look\n\n{added} {path}")), false).text,
            format!("Look {path}")
        );
        let quoted = "Why does it say [Patterm finished turns]?";
        assert_eq!(from_message(user(quoted), false).text, quoted);
    }

    #[test]
    fn a_generated_video_note_becomes_an_attachment() {
        // `video_note` in `patterm-host`'s `harness/common.rs`.
        let path = "/data/uploads/0123abcd-0123-4abc-8abc-0123456789ab-clip.mp4";
        let note = format!(
            "[Attached video \"clip.mp4\" (video/mp4, 18 KiB) is saved at {path}. Patterm can't pass video to you directly, so open that file with your own tools, such as ffprobe for its details or ffmpeg to extract frames to look at.]"
        );
        let linked = note.replace(
            "Patterm can't pass video to you directly, so",
            "If you can't watch it directly,",
        );
        for (text, typed) in [
            (note.clone(), ""),
            (format!("watch this {note}"), "watch this"),
            (format!("watch this\n\n{linked}"), "watch this"),
        ] {
            let row = from_message(user(&text), false);
            assert_eq!(row.text, typed);
            assert_eq!(row.attachments.len(), 1);
            assert_eq!(row.attachments[0].name, "clip.mp4");
            assert_eq!(row.attachments[0].detail.as_deref(), Some("Video · 18 KiB"));
        }

        let archive = r#"[Attached file "source.zip" (application/zip, 27.1 MiB) is saved at /data/uploads/0123abcd-0123-4abc-8abc-0123456789ab-source.zip. Patterm can't pass this file to you directly, so open that file with your own tools.]"#;
        let row = from_message(user(&format!("inspect {archive} {note}")), false);
        assert_eq!(row.text, "inspect");
        assert_eq!(row.attachments.len(), 2);
        assert_eq!(row.attachments[0].name, "source.zip");
        assert!(!row.attachments[0].video);
        assert_eq!(row.attachments[0].detail.as_deref(), Some("File · 27.1 MiB"));
        let quoted = format!("what does {archive} mean?");
        assert_eq!(from_message(user(&quoted), false).text, quoted);

        // The harness named the video too: one attachment.
        let mut both = user(&format!("watch this {note}"));
        let video = json!({ "type": "file", "name": "clip.mp4", "mime": "video/mp4" });
        both.attachments.push(video.as_object().unwrap().clone());
        assert_eq!(from_message(both, false).attachments.len(), 1);

        for text in [
            format!("why does it say {note} here?"),
            note.replace(path, "/etc/passwd"),
            note.replace("video/mp4", "image/png"),
            note.replace("18 KiB", "big"),
            "[Attached video \"clip.mp4\"]".to_owned(),
        ] {
            let row = from_message(user(&text), false);
            assert_eq!(row.text, text);
            assert!(row.attachments.is_empty(), "{text}");
        }
    }

    #[test]
    fn sent_videos_say_the_agent_got_the_path() {
        let mut message = user("watch this");
        let mut video = Map::new();
        video.insert("type".into(), json!("file"));
        video.insert("name".into(), json!("clip.mp4"));
        video.insert("mime".into(), json!("video/mp4"));
        video.insert("path".into(), json!("/uploads/clip.mp4"));
        message.attachments.push(video);
        let row = from_message(message, false);
        assert_eq!(row.attachments[0].detail.as_deref(), Some(VIDEO_DETAIL));
        assert_eq!(row.attachments[0].kind, AttachmentKind::File);
    }
}
