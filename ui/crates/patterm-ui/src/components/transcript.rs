//! Shared grouped chat transcript renderer used by both Agent Conversations and Bots.
//!
//! Follows `ConversationTranscript.vue` and `TranscriptProjection.ts`: tool calls and the
//! thinking between them fold into one "Used …" group (even a single call), a lone thought
//! stays bare, subagents, plan handoffs and `notify_user` requests break out, and quiet
//! memory reads are hidden. User turns Patterm typed for someone else render as compact
//! Patterm rows or left-hand agent messages (`ConversationAgentMessage.vue`).

use std::collections::{HashMap, HashSet};

use patterm_protocol::conversation::{MessageKind, NoticeLevel, Role};
use patterm_protocol::tool_family::ToolFamily;
use rune::{
    Color, El, GrowthSpec, LoopSpec, ScrollSpec, Span, TextStyle, col, icon, row, spacer, text,
};
use rune_kit::{Markdown, MarkdownStyle};

use crate::ds::{self, r};
use crate::motion;
use crate::state::types::{AttachmentKind, ChatAttachment, PattermIcon, RowSender};
use crate::state::{AppState, ChatRow};
use crate::theme::{self, icons};

/// Delivery status of a single transcript row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendDelivery<'a> {
    Sent,
    Pending,
    Failed(&'a str),
}

/// Borrowed view of one row fed into [`render_grouped`].
pub struct TranscriptItem<'a> {
    pub row: &'a ChatRow,
    pub send: SendDelivery<'a>,
}

/// Caller callbacks & key prefix separating Agent and Bot transcripts.
#[derive(Clone, Copy)]
pub struct TranscriptHooks {
    pub key_prefix: &'static str,
    /// Kept for callers; Vue shows no extra "Working…" row under a streaming reply.
    pub show_working_dot: bool,
    pub bot_bubbles: bool,
    pub on_toggle_expand: fn(&mut AppState, &str),
    pub on_retry_send: fn(&mut AppState, &str),
}

/// Shell output shows its last lines until expanded (`OUTPUT_TAIL_LINES`).
const OUTPUT_TAIL_LINES: usize = 12;
/// Agent messages clamp at `max-h-60` until "Read more".
const AGENT_CLAMP_PX: f32 = 240.0;
/// `min(82%, 64ch)` at the 14px conversation size.
const BUBBLE_MAX_W: f32 = 512.0;
const BUBBLE_MAX_W_MOBILE: f32 = 300.0;

/// `.transcript-tool-text`: 0.93 of the 14px conversation size at line-height 1.5.
fn tool_text() -> TextStyle {
    TextStyle::new(13.0, 400.0).lh(19.5)
}
fn tool_text_440() -> TextStyle {
    TextStyle::new(13.0, 440.0).lh(19.5)
}
/// `.tool-row-meta` / `.tool-row-duration`: 0.86em.
fn tool_meta() -> TextStyle {
    TextStyle::new(11.2, 400.0).lh(16.0)
}
/// `text-xs` rows (Patterm messages, notices, footers).
fn xs() -> TextStyle {
    TextStyle::new(12.0, 400.0).lh(16.0)
}
fn xs_440() -> TextStyle {
    TextStyle::new(12.0, 440.0).lh(16.0)
}
/// User bubble text: 14px at `leading-relaxed`.
fn bubble_text() -> TextStyle {
    TextStyle::new(14.0, 400.0).lh(22.75)
}
/// `.tool-output`: mono 0.93em at line-height 1.65.
fn tool_mono() -> TextStyle {
    TextStyle::new(12.5, 400.0).mono().lh(20.6)
}

struct Ctx<'a> {
    expanded: &'a HashSet<String>,
    md_style: &'a MarkdownStyle,
    mobile: bool,
    hooks: TranscriptHooks,
    thought_ms: HashMap<String, i64>,
    turn_ms: HashMap<String, i64>,
    working: bool,
    last_id: Option<String>,
}

/// One row with its nested subagent rows.
struct Node<'a, 'b> {
    item: &'b TranscriptItem<'a>,
    children: Vec<&'b ChatRow>,
}

/// Render a list of transcript items, grouping consecutive Tool/Reasoning rows into
/// collapsible accordions while keeping text, notices, and optimistic sends top-level.
pub fn render_grouped(
    items: &[TranscriptItem<'_>],
    expanded: &HashSet<String>,
    md_style: &MarkdownStyle,
    mobile: bool,
    hooks: TranscriptHooks,
) -> Vec<El> {
    let nodes = nest(items);
    let rows: Vec<&ChatRow> = nodes.iter().map(|n| n.item.row).collect();
    let working = items.last().is_some_and(|i| i.row.streaming);
    let ctx = Ctx {
        expanded,
        md_style,
        mobile,
        hooks,
        thought_ms: thought_durations(&rows),
        turn_ms: turn_durations(&rows, working),
        working,
        last_id: items.last().map(|i| i.row.id.clone()),
    };

    // `ConversationTranscript.vue:28`: rows with a footer end `pb-[0.85em]`, the rest
    // `pb-[1.45em]`. Bot bubbles keep their own column gap.
    let rhythm = |el: El, footed: bool| -> El {
        if ctx.hooks.bot_bubbles {
            el
        } else {
            el.pb(if footed { ROW_PB_FOOTED } else { ROW_PB_BARE })
        }
    };
    let mut out = Vec::new();
    let mut group: Vec<&Node<'_, '_>> = Vec::new();
    let flush = |group: &mut Vec<&Node<'_, '_>>, out: &mut Vec<El>| {
        match group.as_slice() {
            [] => {}
            [only] if only.item.row.kind != MessageKind::Tool => {
                out.push(rhythm(render_thought(only.item.row, &ctx), false));
            }
            _ => out.push(rhythm(render_tool_group(group, &ctx), false)),
        }
        group.clear();
    };

    for node in &nodes {
        let m = node.item.row;
        // Empty or redacted assistant blocks and quiet memory checks are not shown.
        if m.role == Role::Assistant && m.kind != MessageKind::Tool && m.text.trim().is_empty() {
            continue;
        }
        if m.kind == MessageKind::Tool && m.is_quiet_memory {
            continue;
        }
        if node.item.send == SendDelivery::Sent && groupable(m, &node.children) {
            group.push(node);
            continue;
        }
        flush(&mut group, &mut out);
        out.push(rhythm(render_top_row(node, &ctx), has_footer(node.item)));
    }
    flush(&mut group, &mut out);
    out
}

/// Bottom padding after a row that ends in a time/copy footer (`0.85em` of 14px).
const ROW_PB_FOOTED: f32 = 12.0;
/// Bottom padding after any other row (`1.45em` of 14px).
const ROW_PB_BARE: f32 = 20.0;

/// `hasFooter`: prompts and replies with text get a hover footer; Patterm messages, tools,
/// thoughts, notices and unsent prompts do not.
fn has_footer(item: &TranscriptItem<'_>) -> bool {
    let m = item.row;
    if m.kind != MessageKind::Text || m.text.trim().is_empty() {
        return false;
    }
    match m.role {
        Role::User => {
            !matches!(m.sender, RowSender::Patterm { .. }) && item.send == SendDelivery::Sent
        }
        _ => true,
    }
}

/// Reasoning, and tool calls that are not a subagent, a handoff or a request to the user.
fn groupable(m: &ChatRow, children: &[&ChatRow]) -> bool {
    match m.kind {
        MessageKind::Reasoning => true,
        MessageKind::Tool => {
            children.is_empty() && m.tool_family != Some(ToolFamily::Handoff) && !m.is_notify_user
        }
        _ => false,
    }
}

/// Subagent rows move under the tool row that spawned them (`nestSubagentMessages`). A row
/// whose parent is outside the window stays top-level.
fn nest<'a, 'b>(items: &'b [TranscriptItem<'a>]) -> Vec<Node<'a, 'b>> {
    let ids: HashSet<&str> = items.iter().map(|i| i.row.id.as_str()).collect();
    let mut children: HashMap<&str, Vec<&'b ChatRow>> = HashMap::new();
    let mut top = Vec::new();
    for item in items {
        match item.row.parent_id.as_deref() {
            Some(parent) if parent != item.row.id && ids.contains(parent) => {
                children.entry(parent).or_default().push(item.row);
            }
            _ => top.push(item),
        }
    }
    top.into_iter()
        .map(|item| Node {
            item,
            children: children.remove(item.row.id.as_str()).unwrap_or_default(),
        })
        .collect()
}

fn render_top_row(node: &Node<'_, '_>, ctx: &Ctx<'_>) -> El {
    let m = node.item.row;
    match m.kind {
        MessageKind::Tool if m.is_notify_user => render_notify_card(m, ctx),
        MessageKind::Tool => render_tool_row(m, &node.children, true, ctx),
        MessageKind::Reasoning => render_thought(m, ctx),
        MessageKind::Notice => render_notice(m, ctx),
        _ if m.role == Role::User => match &m.sender {
            RowSender::User => render_user(node.item, ctx),
            RowSender::Patterm {
                icon_kind,
                label,
                summary,
                body,
            } => render_patterm_message(m, *icon_kind, label, summary, body, ctx),
            RowSender::Agent {
                name,
                harness,
                status,
                close_requested,
                body,
                ..
            } => render_agent_message(
                m,
                name,
                harness.as_deref(),
                status.as_deref(),
                *close_requested,
                body,
                ctx,
            ),
        },
        _ => render_reply(m, ctx),
    }
}

// ── Toggle helpers ─────────────────────────────────────────────────────────

fn toggle_press(el: El, ctx: &Ctx<'_>, toggle_key: String, keep_key: String) -> El {
    let on_toggle = ctx.hooks.on_toggle_expand;
    el.on_press_tx(move |st: &mut AppState, tx| {
        on_toggle(st, &toggle_key);
        // Leave the commit animated so `motion::apply_accordion` (`fold_glide`) and rotating
        // chevrons glide smoothly; the outer shell containers (`workspace-card`, `mode-rail`,
        // `sidebar-panel`) carry `.instant_changes()` so nothing outside the transcript moves.
        tx.keep_on_screen(&keep_key);
    })
}

/// A collapsed row recedes (`.transcript-quiet`) until its hover group lights it.
fn quiet(el: El, on: bool) -> El {
    if on { el.group_opacity(0.55, 1.0) } else { el }
}

fn spinner(size: f32) -> El {
    icon(&icons::LOADER_CIRCLE, size)
        .color(theme::c().text_muted)
        .looping(LoopSpec::rotation(1.1))
}

// ── Group (`ConversationTranscript.vue:101-126`) ───────────────────────────

fn render_tool_group(rows: &[&Node<'_, '_>], ctx: &Ctx<'_>) -> El {
    let c = theme::c();
    let p = ctx.hooks.key_prefix;
    let first = rows[0].item.row;
    let group_key = format!("{p}grp-{}", first.id);
    let open = ctx.expanded.contains(&group_key);

    let tools: Vec<&ChatRow> = rows
        .iter()
        .map(|n| n.item.row)
        .filter(|m| m.kind == MessageKind::Tool)
        .collect();
    let running = rows
        .iter()
        .any(|n| n.item.row.tool_running || is_thinking(n.item.row, ctx));

    let hdr_key = format!("{p}hdr-{group_key}");
    let mut header = row()
        .key(hdr_key.clone())
        .role("button")
        .focusable(true)
        .w_fit()
        .min_w(0.0)
        .py(4.0)
        .pr(8.0)
        .gap(4.0)
        .radius(r::MD)
        .center_y()
        .hover_group();

    let label;
    if tools.is_empty() {
        let total: i64 = rows
            .iter()
            .filter_map(|n| ctx.thought_ms.get(&n.item.row.id))
            .sum();
        let word = if running { "Thinking" } else { "Thought" };
        label = word.to_owned();
        header = header.child(quiet(
            text(word)
                .font(tool_text_440())
                .color(c.primary)
                .single_line(),
            !open,
        ));
        if !running && total >= 1_000 {
            header = header.child(quiet(
                text(elapsed_label(total))
                    .font(tool_text())
                    .color(c.text_muted)
                    .single_line(),
                !open,
            ));
        }
    } else {
        let (summary, failed) = group_summary(&tools);
        label = format!("{} {summary}", if running { "Using" } else { "Used" });
        header = header
            .child(quiet(
                text(if running { "Using" } else { "Used" })
                    .font(tool_text())
                    .color(c.text_muted)
                    .single_line(),
                !open,
            ))
            .child(quiet(
                text(summary.clone())
                    .font(tool_text_440())
                    .color(c.primary)
                    .help(summary)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
                !open,
            ));
        if failed > 0 {
            header = header.child(quiet(
                text(format!("· {failed} failed"))
                    .font(tool_text())
                    .color(c.danger)
                    .single_line(),
                !open,
            ));
        }
    }
    header = header.label(label).child(quiet(
        icon(&icons::CHEVRON_DOWN, 14.0)
            .key(format!("{p}chev-{group_key}"))
            .color(c.text_muted)
            .rotate(if open { std::f32::consts::PI } else { 0.0 })
            .rotate_motion(motion::ACCORDION),
        !open,
    ));
    let header = toggle_press(header, ctx, group_key.clone(), hdr_key);

    let steps_key = format!("{p}steps-{group_key}");
    let mut container =
        motion::apply_accordion(col().key(group_key).w_full().min_w(0.0).child(header));
    if open {
        container = container.child(
            col()
                .key(steps_key)
                .w_full()
                .min_w(0.0)
                .mt(2.0)
                .px(22.0)
                .pb(4.0)
                .animated_changes()
                .growth(GrowthSpec::default())
                .children(rows.iter().map(|n| {
                    let m = n.item.row;
                    if m.kind == MessageKind::Reasoning {
                        render_thought(m, ctx)
                    } else {
                        render_tool_row(m, &n.children, false, ctx)
                    }
                })),
        );
    }
    container
}

/// `transcriptToolGroupSummary`: each title once in first-seen order with its count.
fn group_summary(tools: &[&ChatRow]) -> (String, usize) {
    let mut order: Vec<(String, usize)> = Vec::new();
    let mut failed = 0;
    for m in tools {
        if m.tool_failed {
            failed += 1;
        }
        let title = tool_title(m);
        match order.iter_mut().find(|(t, _)| *t == title) {
            Some((_, n)) => *n += 1,
            None => order.push((title, 1)),
        }
    }
    let label = order
        .iter()
        .map(|(t, n)| {
            if *n > 1 {
                format!("{n} {t}")
            } else {
                t.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    (label, failed)
}

fn tool_title(m: &ChatRow) -> String {
    m.title
        .clone()
        .or_else(|| m.tool_name.clone())
        .unwrap_or_else(|| "Tool".into())
}

fn is_thinking(m: &ChatRow, ctx: &Ctx<'_>) -> bool {
    m.kind == MessageKind::Reasoning
        && (m.streaming
            || (ctx.working && m.completed_at.is_none() && ctx.last_id.as_deref() == Some(&m.id)))
}

// ── Thought (`ConversationThoughtRow.vue`) ─────────────────────────────────

fn render_thought(m: &ChatRow, ctx: &Ctx<'_>) -> El {
    let c = theme::c();
    let p = ctx.hooks.key_prefix;
    let open = ctx.expanded.contains(&m.id);
    let thinking = is_thinking(m, ctx);
    let duration = (!thinking)
        .then(|| ctx.thought_ms.get(&m.id).copied())
        .flatten()
        .filter(|ms| *ms >= 1_000)
        .map(elapsed_label);

    let hdr_key = format!("{p}reason-hdr-{}", m.id);
    let word = if thinking { "Thinking" } else { "Thought" };
    let header = row()
        .key(hdr_key.clone())
        .role("button")
        .label(word)
        .focusable(true)
        .min_w(0.0)
        .py(4.0)
        .pr(8.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .hover_group()
        .child(quiet(
            text(word)
                .font(tool_text_440())
                .color(c.primary)
                .single_line(),
            !open,
        ))
        .children(duration.map(|d| {
            quiet(
                text(d).font(tool_text()).color(c.text_muted).single_line(),
                !open,
            )
        }))
        .child({
            let chevron = icon(&icons::CHEVRON_RIGHT, 14.0)
                .key(format!("{p}chev-{}", m.id))
                .color(c.text_muted)
                .rotate(if open { std::f32::consts::FRAC_PI_2 } else { 0.0 })
                .rotate_motion(motion::ACCORDION);
            if open || ctx.mobile {
                chevron
            } else {
                chevron.group_opacity(0.0, 1.0)
            }
        });
    let header = toggle_press(header, ctx, m.id.clone(), hdr_key);

    let mut block = motion::apply_accordion(
        col()
            .key(format!("{p}row-{}", m.id))
            .w_full()
            .min_w(0.0)
            .child(header),
    );
    if open {
        let style = ctx
            .md_style
            .clone()
            .text(c.text_muted)
            .strong_color(c.text_muted)
            .body_font(tool_text().italic())
            .paragraph_margin(0.0, 0.0);
        block = block.child(
            col()
                .key(format!("{p}reason-body-{}", m.id))
                .w_full()
                .min_w(0.0)
                .pl(12.0)
                .mt(2.0)
                .mb(4.0)
                .child(
                    Markdown::new(&m.text)
                        .streaming(m.streaming)
                        .selectable(true)
                        .wrap_anywhere(true)
                        .render(&style),
                ),
        );
    }
    block
}

// ── Tool row (`ConversationToolRow.vue`, `styles.css:303-473`) ─────────────

/// `.tool-row`'s `margin-inline: -0.5rem` / `padding-inline: 0.5rem`.
const TOOL_ROW_BLEED: f32 = 8.0;

fn render_tool_row(m: &ChatRow, children: &[&ChatRow], breakout: bool, ctx: &Ctx<'_>) -> El {
    let c = theme::c();
    let p = ctx.hooks.key_prefix;
    let open = ctx.expanded.contains(&m.id);
    let title = tool_title(m);
    let steps = m.tool_steps.max(children.len());
    let expandable = !children.is_empty()
        || m.tool_command.is_some()
        || !m.text.trim().is_empty()
        || m.tool_patch.is_some()
        || m.tool_error.is_some()
        || m.tool_plan.is_some()
        || m.tool_args_json.is_some();
    let (target, tooltip) = display_target(m);
    let duration = (!m.tool_running)
        .then(|| {
            m.tool_duration_ms
                .or_else(|| duration_ms(m.created_at.as_deref(), m.completed_at.as_deref()))
        })
        .flatten()
        .map(format_tool_duration);
    let rest_quiet = breakout && !open;

    let hdr_key = format!("{p}tool-hdr-{}", m.id);
    let mut header = row()
        .key(hdr_key.clone())
        .role("button")
        .label(format!("{title} {target}"))
        .focusable(expandable)
        // `.tool-row`: `width: calc(100% + 1rem); margin-inline: -0.5rem; padding-inline: 0.5rem`.
        // Stretching with negative margins keeps the title on the column's own left edge
        // (shared with thought headers and `.tool-block`) while hover and open fills bleed
        // 8px past it on both sides.
        .mx(-TOOL_ROW_BLEED)
        .min_w(0.0)
        .min_h(28.0)
        .px(TOOL_ROW_BLEED)
        .py(2.0)
        .gap(8.0)
        .radius(8.0)
        .center_y()
        .hover_group()
        .fill(if open {
            c.tool_section
        } else {
            Color::TRANSPARENT
        });
    if expandable {
        header = header.hover_fill(c.row_hover).press_fill(c.tool_border);
    }

    if m.tool_family == Some(ToolFamily::Handoff) {
        header = header.child(quiet(
            icon(&icons::ARROW_RIGHT, 12.5).color(c.primary),
            rest_quiet,
        ));
    }
    header = header.child(quiet(
        text(title)
            .font(tool_text_440())
            .color(if m.tool_failed { c.danger } else { c.primary })
            .single_line(),
        rest_quiet,
    ));
    if m.tool_running {
        header = header.child(quiet(spinner(12.5), rest_quiet));
    }
    if !target.is_empty() {
        let mut t = text(target)
            .font(tool_text())
            .color(if open { c.tool_target } else { c.text_muted })
            .shrink()
            .min_w(0.0)
            .truncate();
        if !open {
            t = t.group_color(c.tool_target);
        }
        if let Some(full) = tooltip {
            t = t.help(full);
        }
        header = header.child(quiet(t, rest_quiet));
    }
    if !children.is_empty() && !open {
        if let Some(latest) = subagent_summary(children) {
            header = header.child(quiet(
                text(latest)
                    .font(tool_text())
                    .color(c.text_muted_80)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
                rest_quiet,
            ));
        }
    }
    if let Some(d) = duration {
        header = header.child(
            text(d)
                .font(tool_meta())
                .color(c.text_faint)
                .single_line()
                .group_opacity(0.0, 1.0),
        );
    }
    header = header.child(spacer());

    let mut meta = row().gap(8.0).pl(12.0).center_y();
    let mut has_meta = false;
    if steps > 0 {
        has_meta = true;
        meta = meta.child(
            text(format!(
                "{steps} {}",
                if steps == 1 { "step" } else { "steps" }
            ))
            .font(tool_meta())
            .color(c.text_muted)
            .single_line(),
        );
    }
    for (i, arg) in m.tool_args.iter().enumerate() {
        has_meta = true;
        meta = meta.child(
            text(arg.clone())
                .key(format!("{p}tool-arg-{}-{i}", m.id))
                .font(tool_meta())
                .color(c.text_muted)
                .single_line(),
        );
    }
    let adds = m.tool_diff_add.unwrap_or(0);
    let dels = m.tool_diff_del.unwrap_or(0);
    if adds > 0 || dels > 0 {
        has_meta = true;
        let mut diff = row().gap(4.0).center_y().label("Diff changes");
        if adds > 0 {
            diff = diff.child(
                text(format!("+{adds}"))
                    .font(tool_meta())
                    .color(c.success)
                    .single_line(),
            );
        }
        if dels > 0 {
            diff = diff.child(
                text(format!("−{dels}"))
                    .font(tool_meta())
                    .color(c.diff_remove)
                    .single_line(),
            );
        }
        meta = meta.child(diff);
    }
    if let Some(code) = m.tool_exit_code {
        has_meta = true;
        meta = meta.child(
            text(format!("exit {code}"))
                .font(tool_meta())
                .color(c.danger)
                .single_line(),
        );
    } else if m.tool_failed {
        has_meta = true;
        meta = meta.child(
            text("Failed")
                .font(tool_meta())
                .color(c.danger)
                .single_line(),
        );
    }
    if has_meta {
        header = header.child(quiet(meta, rest_quiet));
    }
    if expandable {
        header = toggle_press(header, ctx, m.id.clone(), hdr_key);
    }

    let mut container = motion::apply_accordion(
        col()
            .key(format!("{p}row-{}", m.id))
            .w_full()
            .min_w(0.0)
            .child(header),
    );
    if open && expandable {
        container = container.child(render_tool_detail(m, children, ctx));
    }
    container
}

/// File tools show the file name with the full path as its tooltip.
fn display_target(m: &ChatRow) -> (String, Option<String>) {
    let Some(target) = m.tool_target.clone() else {
        return (String::new(), None);
    };
    if let Some(full) = &m.tool_full_path {
        return (target, Some(full.clone()));
    }
    let path_tool = match m.tool_family {
        Some(f) => matches!(
            f,
            ToolFamily::Read
                | ToolFamily::List
                | ToolFamily::Edit
                | ToolFamily::Write
                | ToolFamily::Patch
        ),
        None => matches!(
            m.title.as_deref(),
            Some("Read" | "Edit" | "Write" | "List" | "File changes")
        ),
    };
    if path_tool {
        let trimmed = target.trim_end_matches(['/', '\\']);
        if let Some(base) = trimmed.rsplit(['/', '\\']).next().filter(|b| !b.is_empty()) {
            if base != target {
                return (base.to_owned(), Some(target.clone()));
            }
        }
    }
    let tip = (target.chars().count() > 48).then(|| target.clone());
    (target, tip)
}

/// One-line summary of a subagent's latest step (`subagentSummary`).
fn subagent_summary(children: &[&ChatRow]) -> Option<String> {
    children.iter().rev().find_map(|child| match child.kind {
        MessageKind::Tool => Some(match &child.tool_target {
            Some(t) => format!("{} {t}", tool_title(child)),
            None => tool_title(child),
        }),
        MessageKind::Text if child.role == Role::Assistant && !child.text.trim().is_empty() => {
            child.text.trim().lines().next().map(str::to_owned)
        }
        _ => None,
    })
}

fn render_tool_detail(m: &ChatRow, children: &[&ChatRow], ctx: &Ctx<'_>) -> El {
    let c = theme::c();
    let p = ctx.hooks.key_prefix;
    let has_output = !m.text.trim().is_empty();
    let has_plan = m.tool_plan.is_some();
    let has_patch = m.tool_patch.is_some();
    let show_args = m.tool_command.is_none()
        && !has_output
        && !has_patch
        && !has_plan
        && children.is_empty()
        && m.tool_args_json.is_some();
    let has_block = m.tool_command.is_some()
        || m.tool_error.is_some()
        || has_plan
        || has_patch
        || has_output
        || show_args;

    let mut detail = col()
        .key(format!("{p}tool-detail-{}", m.id))
        .w_full()
        .min_w(0.0)
        .pt(4.0)
        .pb(8.0)
        .gap(8.0);

    if !children.is_empty() {
        detail = detail.child(
            col()
                .key(format!("{p}subagent-{}", m.id))
                .w_full()
                .min_w(0.0)
                .pl(12.0)
                .gap(2.0)
                .label("Subagent steps")
                .children(children.iter().map(|child| {
                    match child.kind {
                        MessageKind::Tool => render_tool_row(child, &[], false, ctx),
                        MessageKind::Reasoning => text(clamp_lines(&child.text, 3))
                            .key(format!("{p}sub-{}", child.id))
                            .py(2.0)
                            .font(tool_text().italic())
                            .color(c.text_muted)
                            .wrap_anywhere()
                            .selectable(true),
                        _ => text(child.text.clone())
                            .key(format!("{p}sub-{}", child.id))
                            .py(2.0)
                            .font(tool_text())
                            .color(if child.role == Role::User {
                                c.text_muted
                            } else {
                                c.primary
                            })
                            .wrap_anywhere()
                            .selectable(true),
                    }
                })),
        );
    }
    if children.is_empty() && !has_block {
        detail = detail.child(
            text("No input or output captured.")
                .font(tool_text())
                .color(c.text_muted)
                .wrap(),
        );
    }
    if !has_block {
        return detail;
    }

    let mut sections: Vec<El> = Vec::new();
    if let Some(cmd) = &m.tool_command {
        sections.push(
            section(format!("{p}tool-cmd-{}", m.id))
                .fill(c.tool_cmd_bg)
                .items_start()
                .child(
                    text("$")
                        .pl(12.0)
                        .pt(8.0)
                        .font(tool_mono())
                        .color(c.success)
                        .single_line(),
                )
                .child(
                    text(cmd.clone())
                        .px(8.0)
                        .py(8.0)
                        .font(tool_mono())
                        .color(c.tool_code)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap_anywhere()
                        .selectable(true),
                )
                .child(copy_action(
                    format!("{p}copy-cmd-{}", m.id),
                    cmd.clone(),
                    "Copy command",
                    ctx,
                )),
        );
    }
    if let Some(error) = &m.tool_error {
        sections.push(
            section(format!("{p}tool-error-{}", m.id))
                .border_sides([0.0, 0.0, 0.0, 2.0], c.danger)
                .child(output_text(error.clone()).color(c.danger)),
        );
    }
    if let Some(plan) = &m.tool_plan {
        let style = ctx
            .md_style
            .clone()
            .body_font(xs())
            .paragraph_margin(6.0, 6.0);
        sections.push(
            section(format!("{p}tool-plan-{}", m.id))
                .items_start()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .max_h(384.0)
                        .scroll(ScrollSpec::default())
                        .px(12.0)
                        .py(8.0)
                        .child(
                            Markdown::new(plan)
                                .selectable(true)
                                .wrap_anywhere(true)
                                .render(&style),
                        ),
                )
                .child(copy_action(
                    format!("{p}copy-plan-{}", m.id),
                    plan.clone(),
                    "Copy plan",
                    ctx,
                )),
        );
    }
    if let Some(patch) = &m.tool_patch {
        sections.push(
            section(format!("{p}tool-patch-{}", m.id))
                .items_start()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .max_h(320.0)
                        .scroll(ScrollSpec::default())
                        .px(12.0)
                        .py(8.0)
                        .children(patch.lines().enumerate().map(|(i, line)| {
                            text(line.to_owned())
                                .key(format!("{p}patch-{}-{i}", m.id))
                                .font(tool_mono())
                                .color(diff_line_color(line))
                                .wrap_anywhere()
                                .selectable(true)
                        })),
                )
                .child(copy_action(
                    format!("{p}copy-patch-{}", m.id),
                    patch.clone(),
                    "Copy diff",
                    ctx,
                )),
        );
    }
    if has_output {
        let failed_bar = m.tool_failed && m.tool_error.is_none();
        let mut out = section(format!("{p}tool-output-{}", m.id)).items_start();
        if failed_bar {
            out = out.border_sides([0.0, 0.0, 0.0, 2.0], c.danger);
        }
        let numbered = (m.tool_family == Some(ToolFamily::Read))
            .then(|| parse_numbered(&m.text))
            .flatten();
        let body = if let Some(lines) = numbered {
            numbered_view(format!("{p}tool-lines-{}", m.id), &lines)
        } else {
            let shell = m.tool_family == Some(ToolFamily::Shell) || m.tool_command.is_some();
            let full_key = format!("{p}full-{}", m.id);
            let full = ctx.expanded.contains(&full_key);
            let cleaned = if shell {
                without_exit_code(&m.text)
            } else {
                m.text.as_str()
            };
            let (hidden, shown) = if shell && !full {
                output_tail(cleaned, OUTPUT_TAIL_LINES)
            } else {
                (0, cleaned.trim_end_matches('\n').to_owned())
            };
            let mut body = col()
                .grow(1.0)
                .min_w(0.0)
                .max_h(320.0)
                .scroll(ScrollSpec::default());
            if hidden > 0 {
                let earlier_key = format!("{p}tool-earlier-{}", m.id);
                body = body.child(toggle_press(
                    row()
                        .key(earlier_key.clone())
                        .role("button")
                        .focusable(true)
                        .w_full()
                        .px(12.0)
                        .pt(6.4)
                        .hover_group()
                        .child(
                            text(format!(
                                "Show {hidden} earlier {}",
                                if hidden == 1 { "line" } else { "lines" }
                            ))
                            .font(TextStyle::new(11.2, 400.0).mono().lh(16.0))
                            .color(c.text_muted)
                            .group_color(c.primary)
                            .single_line(),
                        ),
                    ctx,
                    full_key,
                    earlier_key,
                ));
            }
            body.child(output_text(shown))
        };
        out = out.child(body).child(copy_action(
            format!("{p}copy-out-{}", m.id),
            m.text.clone(),
            "Copy output",
            ctx,
        ));
        sections.push(out);
    }
    if show_args {
        let args = m.tool_args_json.clone().unwrap_or_default();
        sections.push(
            section(format!("{p}tool-args-{}", m.id))
                .items_start()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .max_h(320.0)
                        .scroll(ScrollSpec::default())
                        .child(
                            text(args.clone())
                                .px(12.0)
                                .py(8.0)
                                .font(tool_mono())
                                .color(c.tool_code)
                                .wrap_anywhere()
                                .selectable(true),
                        ),
                )
                .child(copy_action(
                    format!("{p}copy-args-{}", m.id),
                    args,
                    "Copy arguments",
                    ctx,
                )),
        );
    }

    let mut block = col()
        .key(format!("{p}tool-block-{}", m.id))
        .w_full()
        .min_w(0.0)
        .radius(10.0)
        .clip_rounded(10.0)
        .fill(c.tool_block_bg)
        .border(1.0, c.tool_border);
    for (i, s) in sections.into_iter().enumerate() {
        block = block.child(if i > 0 {
            s.border_sides([1.0, 0.0, 0.0, 0.0], c.tool_section)
        } else {
            s
        });
    }
    detail.child(block)
}

fn section(key: String) -> El {
    row().key(key).w_full().min_w(0.0).hover_group()
}

fn output_text(s: String) -> El {
    text(s)
        .px(12.0)
        .py(8.0)
        .w_full()
        .min_w(0.0)
        .font(tool_mono())
        .color(theme::c().tool_target)
        .wrap_anywhere()
        .selectable(true)
}

fn diff_line_color(line: &str) -> Color {
    let c = theme::c();
    if line.starts_with("@@") {
        c.text_muted
    } else if line.starts_with('+') && !line.starts_with("+++") {
        c.success
    } else if line.starts_with('-') && !line.starts_with("---") {
        c.diff_remove
    } else {
        c.text_muted
    }
}

/// Read output with a line-number gutter.
fn numbered_view(key: String, lines: &[(Option<u64>, String)]) -> El {
    let c = theme::c();
    let width = lines
        .iter()
        .filter_map(|(n, _)| *n)
        .max()
        .map_or(1, |n| n.to_string().len()) as f32;
    col()
        .key(key.clone())
        .grow(1.0)
        .min_w(0.0)
        .max_h(320.0)
        .scroll(ScrollSpec::default())
        .py(8.0)
        .children(lines.iter().take(800).enumerate().map(|(i, (n, line))| {
            row()
                .key(format!("{key}-{i}"))
                .w_full()
                .min_w(0.0)
                .items_start()
                .child(
                    text(n.map(|n| n.to_string()).unwrap_or_default())
                        .w(width * 7.6 + 12.0)
                        .pl(12.0)
                        .font(tool_mono())
                        .color(c.line_num)
                        .single_line(),
                )
                .child(
                    text(line.clone())
                        .px(12.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .font(tool_mono())
                        .color(if n.is_some() {
                            c.tool_target
                        } else {
                            c.text_muted
                        })
                        .wrap_anywhere()
                        .selectable(true),
                )
        }))
}

/// Copy action that shows on its section's hover (always on touch screens).
fn copy_action(key: String, content: String, label: &str, ctx: &Ctx<'_>) -> El {
    let b = copy_button(key, content, label)
        .mt(4.0)
        .mr(4.0)
        .hover_alone();
    if ctx.mobile {
        b
    } else {
        b.group_opacity(0.0, 1.0)
    }
}

// ── notify_user (`NotifyUserCard.vue`) ─────────────────────────────────────

fn render_notify_card(m: &ChatRow, ctx: &Ctx<'_>) -> El {
    let c = theme::c();
    let p = ctx.hooks.key_prefix;
    let title = m.title.clone().unwrap_or_else(|| "Needs your input".into());
    let when = m
        .created_at
        .as_deref()
        .map(message_time)
        .filter(|t| !t.is_empty());

    let heading = row()
        .w_full()
        .min_w(0.0)
        .mb(6.0)
        .gap(8.0)
        .items_end()
        .child(
            text(title.clone())
                .font(TextStyle::new(14.0, 500.0).lh(20.0))
                .color(c.primary)
                .grow(1.0)
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .children(
            m.notify_urgent
                .then(|| text("Urgent").font(xs()).color(c.warning).single_line()),
        )
        .children(when.map(|t| text(t).font(xs()).color(c.text_muted).single_line()));

    let mut card = col()
        .w_full()
        .min_w(0.0)
        .padding(16.0)
        .radius(r::LG)
        .fill(c.surface)
        .border(
            1.0,
            if m.notify_urgent {
                c.warning.alpha(0.40)
            } else {
                c.border
            },
        );
    if !m.notify_message.trim().is_empty() {
        card = card.child(
            Markdown::new(&m.notify_message)
                .selectable(true)
                .wrap_anywhere(true)
                .render(ctx.md_style),
        );
    }
    if m.notify_routed {
        card = card.child(
            row()
                .gap(6.0)
                .center_y()
                .mt(if m.notify_message.trim().is_empty() {
                    0.0
                } else {
                    12.0
                })
                .child(icon(&icons::GIT_FORK, 14.0).color(c.text_muted))
                .child(
                    text("Sent to the parent agent")
                        .font(xs())
                        .color(c.text_muted)
                        .single_line(),
                ),
        );
    }
    col()
        .key(format!("{p}row-{}", m.id))
        .label(title)
        .w_full()
        .min_w(0.0)
        .py(4.0)
        .arrives_whole()
        .child(heading)
        .child(card)
}

// ── Notices (`ConversationTranscript.vue:136-148`) ─────────────────────────

fn render_notice(m: &ChatRow, ctx: &Ctx<'_>) -> El {
    let c = theme::c();
    let p = ctx.hooks.key_prefix;
    let level = m.level.unwrap_or(if m.tool_failed {
        NoticeLevel::Error
    } else {
        NoticeLevel::Info
    });
    let tint = match level {
        NoticeLevel::Error => c.danger,
        NoticeLevel::Warning => c.warning,
        NoticeLevel::Info => c.text_muted,
    };
    let glyph = match level {
        NoticeLevel::Error | NoticeLevel::Warning => &icons::ALERT_TRIANGLE,
        NoticeLevel::Info if m.title.as_deref() == Some("goal") => &icons::TARGET,
        NoticeLevel::Info => &icons::INFO,
    };
    row()
        .key(format!("{p}row-{}", m.id))
        .role(if level == NoticeLevel::Error {
            "alert"
        } else {
            "status"
        })
        .w_full()
        .min_w(0.0)
        .py(2.0)
        .gap(6.0)
        .items_start()
        .arrives_whole()
        .child(col().pt(1.0).child(icon(glyph, 14.0).color(tint)))
        .child(
            text(m.text.clone())
                .font(xs())
                .color(tint)
                .grow(1.0)
                .min_w(0.0)
                .wrap_anywhere()
                .selectable(true),
        )
}

// ── User turns ─────────────────────────────────────────────────────────────

fn render_user(item: &TranscriptItem<'_>, ctx: &Ctx<'_>) -> El {
    let c = theme::c();
    let p = ctx.hooks.key_prefix;
    let m = item.row;
    let max_w = if ctx.mobile {
        BUBBLE_MAX_W_MOBILE
    } else {
        BUBBLE_MAX_W
    };
    let pending = item.send == SendDelivery::Pending;
    let failure = match item.send {
        SendDelivery::Failed(err) => Some(err.to_owned()),
        _ => None,
    };

    // The bubble and its chips dim while the send is in flight; a failed bot send dims a
    // little (`BotChat.vue`), an agent's stays at full strength with its status below.
    let mut content = col()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .items_end()
        .opacity(if pending {
            0.50
        } else if ctx.hooks.bot_bubbles && failure.is_some() {
            0.60
        } else {
            1.0
        });
    if !m.attachments.is_empty() {
        content = content.child(
            row()
                .key(format!("{p}attachments-{}", m.id))
                .max_w(max_w)
                .min_w(0.0)
                .wrap()
                .justify_end()
                .gap(8.0)
                .children(
                    m.attachments
                        .iter()
                        .enumerate()
                        .map(|(i, a)| attachment_chip(format!("{p}attachment-{}-{i}", m.id), a)),
                ),
        );
    }
    if !m.text.trim().is_empty() {
        let mut bubble = col()
            .min_w(0.0)
            .max_w(max_w)
            .px(13.3)
            .py(9.1)
            .fill(if ctx.hooks.bot_bubbles {
                c.bot_user_bubble
            } else {
                c.muted
            })
            .child(
                text(m.text.clone())
                    .font(bubble_text())
                    .color(c.primary)
                    .wrap_anywhere()
                    .selectable(true),
            );
        bubble = if ctx.hooks.bot_bubbles {
            bubble.corners([r::BOT_BUBBLE, r::BOT_BUBBLE, r::MD, r::BOT_BUBBLE])
        } else {
            bubble.radius(r::XL)
        };
        content = content.child(bubble);
    }

    let mut stack = col()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .items_end()
        .child(content);

    if let Some(error) = failure {
        let on_retry = ctx.hooks.on_retry_send;
        let id = m.id.clone();
        stack = stack.child(
            row()
                .key(format!("{p}send-failed-{}", m.id))
                .max_w(max_w)
                .min_w(0.0)
                .wrap()
                .justify_end()
                .gap(8.0)
                .center_y()
                .child(
                    row()
                        .role("status")
                        .gap(6.0)
                        .center_y()
                        .child(icon(&icons::ALERT_TRIANGLE, 12.0).color(c.danger))
                        .child(text("Not sent").font(xs()).color(c.danger).single_line()),
                )
                .children((!error.is_empty()).then(|| {
                    text(error)
                        .font(xs())
                        .color(c.danger)
                        .shrink()
                        .min_w(0.0)
                        .wrap_anywhere()
                }))
                .child(link_button(
                    format!("{p}send-retry-{}", m.id),
                    "Retry",
                    "Retry sending",
                    c.danger,
                    move |st: &mut AppState| on_retry(st, &id),
                )),
        );
    } else if pending {
        stack = stack.child(
            row()
                .key(format!("{p}send-pending-{}", m.id))
                .role("status")
                .gap(6.0)
                .center_y()
                .child(spinner(12.0))
                .child(
                    text("Sending…")
                        .font(xs())
                        .color(c.text_muted)
                        .single_line(),
                ),
        );
    } else if !m.text.trim().is_empty() {
        stack = stack.child(
            footer(
                format!("{p}footer-{}", m.id),
                &m.text,
                m.created_at.as_deref(),
                None,
                true,
            )
            .max_w(max_w)
            .mt(-4.0),
        );
    }

    row()
        .key(format!("{p}row-{}", m.id))
        .w_full()
        .min_w(0.0)
        .justify_end()
        .hover_group()
        .arrives_whole()
        .child(stack)
}

fn attachment_chip(key: String, a: &ChatAttachment) -> El {
    let c = theme::c();
    let glyph = match a.kind {
        AttachmentKind::Image => &icons::IMAGE,
        AttachmentKind::Mention => &icons::BOT,
        AttachmentKind::File => &icons::FILE,
    };
    row()
        .key(key)
        .max_w(224.0)
        .min_w(0.0)
        .gap(8.0)
        .px(8.0)
        .py(4.0)
        .radius(r::MD)
        .center_y()
        .fill(c.muted.alpha(0.30))
        .border(1.0, c.border_60)
        .help(a.detail.clone().unwrap_or_else(|| a.name.clone()))
        .child(icon(glyph, 16.0).color(c.text_muted))
        .child(
            col()
                .min_w(0.0)
                .shrink()
                .child(text(a.name.clone()).font(xs()).color(c.primary).truncate())
                .children(a.detail.clone().map(|d| {
                    text(d)
                        .font(TextStyle::new(10.0, 400.0).lh(13.0))
                        .color(c.text_muted)
                        .truncate()
                })),
        )
}

fn link_button(
    key: String,
    label: &'static str,
    aria: &'static str,
    color: Color,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let style = TextStyle::new(12.0, 500.0).lh(16.0);
    row()
        .key(key)
        .role("button")
        .label(aria)
        .focusable(true)
        .radius(r::BASE)
        .press_scale(0.96)
        .on_press(on_press)
        .child(
            text(label)
                .font(style)
                .color(color)
                .spans(vec![Span::new(0, label.len()).underline(color)])
                .single_line(),
        )
}

/// `ConversationMessageFooter.vue`: copy, time and duration on hover.
fn footer(
    key: String,
    copy_text: &str,
    created_at: Option<&str>,
    duration: Option<String>,
    end: bool,
) -> El {
    let c = theme::c();
    let time = created_at.map(message_time).filter(|t| !t.is_empty());
    let copy =
        copy_button(format!("{key}-copy"), copy_text.to_owned(), "Copy message").hover_alone();
    let mut bits: Vec<El> = Vec::new();
    if let Some(t) = time {
        bits.push(
            text(t)
                .key(format!("{key}-time"))
                .font(xs())
                .color(c.text_muted)
                .single_line(),
        );
    }
    if let Some(d) = duration {
        bits.push(
            text("·")
                .key(format!("{key}-dot"))
                .font(xs())
                .color(c.text_muted)
                .single_line(),
        );
        bits.push(
            text(d)
                .key(format!("{key}-dur"))
                .font(xs())
                .color(c.text_muted)
                .single_line(),
        );
    }
    let mut f = row()
        .key(key)
        .h(24.0)
        .gap(6.0)
        .center_y()
        .group_opacity(0.0, 1.0);
    if end {
        f = f.w_full().justify_end().children(bits).child(copy.mr(-4.0));
    } else {
        f = f.child(copy.ml(-4.0)).children(bits);
    }
    f
}

// ── Patterm & agent messages (`ConversationAgentMessage.vue`) ─────────────

fn render_patterm_message(
    m: &ChatRow,
    icon_kind: PattermIcon,
    label: &str,
    summary: &str,
    body: &str,
    ctx: &Ctx<'_>,
) -> El {
    let c = theme::c();
    let p = ctx.hooks.key_prefix;
    let has_body = !body.trim().is_empty();
    let open = has_body && ctx.expanded.contains(&m.id);
    let glyph = match icon_kind {
        PattermIcon::Bell => &icons::BELL,
        PattermIcon::Timer => &icons::TIMER,
        PattermIcon::Focus => &icons::TARGET,
    };
    let hdr_key = format!("{p}patterm-hdr-{}", m.id);
    let mut header = row()
        .key(hdr_key.clone())
        .role("button")
        .label(label.to_owned())
        .focusable(has_body)
        .w_fit()
        .min_w(0.0)
        .py(4.0)
        .gap(6.0)
        .radius(r::MD)
        .center_y()
        .child(icon(glyph, 14.0).color(c.text_muted))
        .child(
            text(label.to_owned())
                .font(xs_440())
                .color(c.primary)
                .single_line(),
        );
    if !summary.is_empty() {
        header = header.child(
            text(summary.to_owned())
                .font(xs())
                .color(c.text_muted)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );
    }
    if has_body {
        header = header.child(
            icon(&icons::CHEVRON_DOWN, 14.0)
                .key(format!("{p}chev-{}", m.id))
                .color(c.text_muted)
                .rotate(if open { std::f32::consts::PI } else { 0.0 })
                .rotate_motion(motion::ACCORDION),
        );
        header = toggle_press(header, ctx, m.id.clone(), hdr_key);
    }
    let mut block = motion::apply_accordion(
        col()
            .key(format!("{p}row-{}", m.id))
            .w_full()
            .min_w(0.0)
            .arrives_whole()
            .child(header),
    );
    if open {
        block = block.child(
            text(body.trim_end().to_owned())
                .key(format!("{p}patterm-body-{}", m.id))
                .mt(2.0)
                .pl(20.0)
                .font(xs())
                .color(c.text_muted)
                .wrap_anywhere()
                .selectable(true),
        );
    }
    block
}

#[allow(clippy::too_many_arguments)]
fn render_agent_message(
    m: &ChatRow,
    name: &str,
    harness: Option<&str>,
    status: Option<&str>,
    close_requested: bool,
    body: &str,
    ctx: &Ctx<'_>,
) -> El {
    let c = theme::c();
    let p = ctx.hooks.key_prefix;
    let open = ctx.expanded.contains(&m.id);
    let tall = body.lines().count() > 10 || body.chars().count() > 700;
    let clamped = tall && !open;
    let max_w = if ctx.mobile {
        BUBBLE_MAX_W_MOBILE
    } else {
        BUBBLE_MAX_W
    };

    let avatar = row()
        .w(28.0)
        .h(28.0)
        .mt(2.0)
        .radius(r::FULL)
        .fill(c.muted)
        .center()
        .child(icon(harness.map_or(&icons::BOT, icons::harness_icon), 14.0).color(c.primary));

    let meta = row()
        .w_fit()
        .min_w(0.0)
        .gap(6.0)
        .items_end()
        .child(
            text(name.to_owned())
                .font(TextStyle::new(12.0, 500.0).lh(16.0))
                .color(c.primary)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .children(if let Some(status) = status {
            Some(
                text(format!("reported {status}"))
                    .font(xs())
                    .color(c.text_muted)
                    .single_line(),
            )
        } else if close_requested {
            Some(
                text("asked to close")
                    .font(xs())
                    .color(c.text_muted)
                    .single_line(),
            )
        } else {
            None
        });

    let mut text_box = col()
        .key(format!("{p}agent-body-{}", m.id))
        .w_full()
        .min_w(0.0)
        .child(
            Markdown::new(body)
                .selectable(true)
                .wrap_anywhere(true)
                .render(ctx.md_style),
        );
    if clamped {
        text_box = text_box
            .max_h(AGENT_CLAMP_PX)
            .clip_fade(0.0, 0.0, 0.0, 48.0);
    }
    let mut bubble = col()
        .min_w(0.0)
        .max_w(max_w)
        .px(13.3)
        .py(9.1)
        .radius(r::XL)
        .fill(c.muted)
        .child(text_box);
    if tall {
        let more_key = format!("{p}agent-more-{}", m.id);
        bubble = bubble.child(toggle_press(
            row()
                .key(more_key.clone())
                .role("button")
                .focusable(true)
                .mt(4.0)
                .gap(4.0)
                .radius(r::BASE)
                .hover_group()
                .center_y()
                .child(
                    text(if open { "Show less" } else { "Read more" })
                        .font(xs())
                        .color(c.text_muted)
                        .group_color(c.primary)
                        .single_line(),
                )
                .child(
                    icon(
                        if open {
                            &icons::CHEVRON_UP
                        } else {
                            &icons::CHEVRON_DOWN
                        },
                        14.0,
                    )
                    .color(c.text_muted),
                ),
            ctx,
            m.id.clone(),
            more_key,
        ));
    }

    let column = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .items_start()
        .child(meta)
        .child(bubble)
        // `-mt-1` cancels the column's `gap-1`, so the footer sits flush under the bubble.
        .child(
            footer(
                format!("{p}footer-{}", m.id),
                body,
                m.created_at.as_deref(),
                None,
                false,
            )
            .mt(-4.0),
        );

    row()
        .key(format!("{p}row-{}", m.id))
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .items_start()
        .hover_group()
        .arrives_whole()
        .child(avatar)
        .child(column)
}

// ── Assistant replies ──────────────────────────────────────────────────────

fn render_reply(m: &ChatRow, ctx: &Ctx<'_>) -> El {
    let c = theme::c();
    let p = ctx.hooks.key_prefix;
    let md = Markdown::new(&m.text)
        .streaming(m.streaming)
        .selectable(true)
        .scroll_wide(true)
        .wrap_anywhere(true)
        .render(ctx.md_style);

    let content = if ctx.hooks.bot_bubbles {
        col()
            .min_w(0.0)
            .max_w(if ctx.mobile { 300.0 } else { 580.0 })
            .px(14.0)
            .py(9.0)
            .corners([r::BOT_BUBBLE, r::BOT_BUBBLE, r::BOT_BUBBLE, r::MD])
            .fill(c.composer_bg)
            .child(md)
    } else {
        md
    };

    let mut body = col()
        .key(format!("{p}row-{}", m.id))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .hover_group()
        .streaming(m.streaming)
        .child(content);
    if !m.streaming && m.kind == MessageKind::Text && !m.text.trim().is_empty() {
        let duration = ctx
            .turn_ms
            .get(&m.id)
            .copied()
            .filter(|ms| *ms >= 1_000)
            .map(elapsed_label);
        body = body.child(footer(
            format!("{p}footer-{}", m.id),
            &m.text,
            m.created_at.as_deref(),
            duration,
            false,
        ));
    }
    body
}

fn copy_button(key: String, content: String, label: &str) -> El {
    let c = ds::c();
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .focusable(true)
        .w(24.0)
        .h(24.0)
        .radius(r::MD)
        .center()
        .hover_fill(c.muted)
        .press_fill(c.chip_active)
        .press_scale(0.94)
        .on_press_tx(move |_st: &mut AppState, tx: &mut rune::Tx| {
            tx.copy(content.clone());
        })
        .child(icon(&icons::COPY, 14.0).color(c.text_muted))
}

// ── Pure helpers ───────────────────────────────────────────────────────────

/// Milliseconds since the epoch from an ISO time, keeping fractional seconds.
fn iso_ms(iso: &str) -> Option<i64> {
    let secs = crate::state::routines::parse_iso(iso)?;
    let frac = iso
        .get(19..)
        .and_then(|t| t.strip_prefix('.'))
        .map(|t| {
            let digits: String = t.chars().take_while(char::is_ascii_digit).take(3).collect();
            format!("{digits:0<3}").parse::<i64>().unwrap_or(0)
        })
        .unwrap_or(0);
    Some(secs * 1_000 + frac)
}

fn duration_ms(created: Option<&str>, completed: Option<&str>) -> Option<i64> {
    let ms = iso_ms(completed?)? - iso_ms(created?)?;
    (ms >= 0).then_some(ms)
}

/// `formatToolDuration`: tenths under ten seconds.
fn format_tool_duration(ms: i64) -> String {
    let ms = ms.max(0);
    if ms < 10_000 {
        return format!("{:.1}s", (ms as f64 / 100.0).round() / 10.0);
    }
    let seconds = (ms as f64 / 1_000.0).round() as i64;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m {}s", seconds % 60);
    }
    format!("{}h {}m", minutes / 60, minutes % 60)
}

/// `elapsedLabel`: "42s", "3m 05s", "1h 12m".
fn elapsed_label(ms: i64) -> String {
    let seconds = (ms / 1_000).max(0);
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m {:02}s", seconds % 60);
    }
    format!("{}h {:02}m", minutes / 60, minutes % 60)
}

fn message_time(iso: &str) -> String {
    crate::state::context::short_time(iso)
}

/// How long each thought took: its own times, else until the next row began.
fn thought_durations(rows: &[&ChatRow]) -> HashMap<String, i64> {
    let mut out = HashMap::new();
    for (i, m) in rows.iter().enumerate() {
        if m.kind != MessageKind::Reasoning {
            continue;
        }
        let Some(start) = m.created_at.as_deref().and_then(iso_ms) else {
            continue;
        };
        let end = m.completed_at.as_deref().and_then(iso_ms).or_else(|| {
            rows.get(i + 1)
                .and_then(|n| n.created_at.as_deref())
                .and_then(iso_ms)
        });
        if let Some(end) = end.filter(|e| *e >= start) {
            out.insert(m.id.clone(), end - start);
        }
    }
    out
}

/// The reply ending each turn gets the time from its prompt until the turn's last row
/// finished (`transcriptTurnDurations`).
fn turn_durations(rows: &[&ChatRow], working: bool) -> HashMap<String, i64> {
    let mut out = HashMap::new();
    let mut prompt: Option<&ChatRow> = None;
    let mut reply: Option<&ChatRow> = None;
    let mut end: Option<i64> = None;
    let close = |prompt: Option<&ChatRow>,
                 reply: Option<&ChatRow>,
                 end: Option<i64>,
                 out: &mut HashMap<String, i64>| {
        let (Some(reply), Some(end)) = (reply, end) else {
            return;
        };
        if let Some(start) = prompt
            .and_then(|p| p.created_at.as_deref())
            .and_then(iso_ms)
        {
            if end >= start {
                out.insert(reply.id.clone(), end - start);
            }
        }
    };
    for m in rows {
        if m.role == Role::User {
            close(prompt, reply, end, &mut out);
            prompt = Some(m);
            reply = None;
            end = None;
            continue;
        }
        let finished = m
            .completed_at
            .as_deref()
            .and_then(iso_ms)
            .or_else(|| m.created_at.as_deref().and_then(iso_ms));
        if let Some(f) = finished {
            if end.is_none_or(|e| f > e) {
                end = Some(f);
            }
        }
        if m.kind == MessageKind::Text && !m.text.trim().is_empty() {
            reply = Some(m);
        }
    }
    if !working {
        close(prompt, reply, end, &mut out);
    }
    out
}

/// The last `max` lines of output, with how many were left out (`outputTail`).
fn output_tail(output: &str, max: usize) -> (usize, String) {
    let trimmed = output.trim_end_matches('\n');
    let lines: Vec<&str> = trimmed.split('\n').collect();
    if lines.len() <= max {
        (0, trimmed.to_owned())
    } else {
        (lines.len() - max, lines[lines.len() - max..].join("\n"))
    }
}

fn without_exit_code(output: &str) -> &str {
    let Some(rest) = output.strip_prefix("Exit code ") else {
        return output;
    };
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return output;
    }
    let after = &rest[digits..];
    after
        .strip_prefix("\r\n")
        .or_else(|| after.strip_prefix('\n'))
        .unwrap_or(after)
}

/// Claude's `1\t`/`1→` and OpenCode's `1: ` numbered read output (`parseNumberedOutput`).
fn parse_numbered(output: &str) -> Option<Vec<(Option<u64>, String)>> {
    let mut lines: Vec<(Option<u64>, String)> = Vec::new();
    let mut unmatched = 0usize;
    for raw in output.trim_end_matches('\n').split('\n') {
        let trimmed = raw.trim_start();
        let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
        let parsed = (digits > 0)
            .then(|| {
                let n: u64 = trimmed[..digits].parse().ok()?;
                let rest = &trimmed[digits..];
                let text = rest
                    .strip_prefix('\t')
                    .or_else(|| rest.strip_prefix('→'))
                    .or_else(|| rest.strip_prefix(": "))
                    .or_else(|| (rest == ":").then_some(""))
                    .or_else(|| rest.strip_prefix("| "))
                    .or_else(|| rest.strip_prefix('|'))?;
                Some((n, text.to_owned()))
            })
            .flatten();
        match parsed {
            Some((n, text)) => lines.push((Some(n), text)),
            None => {
                let lower = raw.to_ascii_lowercase();
                let notice = lower.contains("truncated")
                    || lower.contains("showing lines")
                    || lower.contains("offset=");
                if !lines.iter().any(|(n, _)| n.is_some()) && notice {
                    lines.push((None, raw.trim().to_owned()));
                } else if !lines.is_empty() && !raw.trim().is_empty() {
                    lines.push((None, raw.to_owned()));
                    unmatched += 1;
                }
            }
        }
    }
    let numbered = lines.iter().filter(|(n, _)| n.is_some()).count();
    if numbered == 0 || unmatched as f64 > numbered as f64 * 0.2 {
        return None;
    }
    Some(lines)
}

fn clamp_lines(s: &str, max: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    if lines.len() <= max {
        s.to_owned()
    } else {
        format!("{}…", lines[..max].join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime};

    fn tool(id: &str, title: &str) -> ChatRow {
        ChatRow {
            id: id.into(),
            kind: MessageKind::Tool,
            title: Some(title.into()),
            text: "out".into(),
            ..ChatRow::default()
        }
    }

    fn noop(_: &mut AppState, _: &str) {}

    fn test_view(s: &AppState, _cx: &mut Cx<AppState>) -> El {
        let items: Vec<TranscriptItem<'_>> = s
            .messages
            .iter()
            .map(|row| TranscriptItem {
                row,
                send: SendDelivery::Sent,
            })
            .collect();
        let style = theme::patterm_markdown_style(&theme::patterm_kit());
        col().key("test-root").w_full().children(render_grouped(
            &items,
            &s.expanded_rows,
            &style,
            false,
            TranscriptHooks {
                key_prefix: "",
                show_working_dot: true,
                bot_bubbles: false,
                on_toggle_expand: AppState::toggle_row_expanded,
                on_retry_send: noop,
            },
        ))
    }

    fn runtime(rows: Vec<ChatRow>) -> Runtime<AppState> {
        let mut state = AppState::demo();
        state.messages = rows;
        let mut rt = Runtime::new(state, test_view, (1024.0, 4000.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    fn settle(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }

    fn top(rt: &Runtime<AppState>, key: &str) -> Option<f32> {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .map(|e| e.target[1])
    }

    #[test]
    fn single_tool_still_groups_and_lone_thought_stays_bare() {
        let thought = ChatRow {
            id: "r1".into(),
            kind: MessageKind::Reasoning,
            text: "hmm".into(),
            ..ChatRow::default()
        };
        let reply = ChatRow {
            id: "a1".into(),
            text: "reply".into(),
            ..ChatRow::default()
        };
        let rt = runtime(vec![tool("t1", "Read"), reply, thought]);
        assert!(top(&rt, "grp-t1").is_some());
        assert!(top(&rt, "row-r1").is_some());
        assert!(top(&rt, "grp-r1").is_none());
    }

    #[test]
    fn notify_subagent_and_handoff_break_out_and_quiet_memory_hides() {
        let notify = ChatRow {
            is_notify_user: true,
            title: Some("Pick one".into()),
            notify_message: "A or B?".into(),
            ..tool("n1", "MCP")
        };
        let quiet = ChatRow {
            is_quiet_memory: true,
            ..tool("q1", "MCP")
        };
        let handoff = ChatRow {
            tool_family: Some(ToolFamily::Handoff),
            ..tool("h1", "Exit plan mode")
        };
        let parent = tool("p1", "Task");
        let child = ChatRow {
            parent_id: Some("p1".into()),
            ..tool("c1", "Read")
        };
        let rt = runtime(vec![
            tool("t1", "Read"),
            notify,
            quiet,
            handoff,
            parent,
            child,
            tool("t2", "Bash"),
        ]);
        let order = ["grp-t1", "row-n1", "row-h1", "row-p1", "grp-t2"];
        let ys: Vec<f32> = order
            .iter()
            .map(|k| top(&rt, k).unwrap_or_else(|| panic!("{k} missing")))
            .collect();
        assert!(ys.windows(2).all(|w| w[0] < w[1]), "out of order: {ys:?}");
        assert!(top(&rt, "row-q1").is_none());
        assert!(top(&rt, "grp-q1").is_none());
        // The subagent's step nests under its parent rather than rendering top-level.
        assert!(top(&rt, "row-c1").is_none());
    }

    #[test]
    fn opening_a_tool_row_shows_its_block() {
        let mut shell = tool("s1", "Bash");
        shell.tool_family = Some(ToolFamily::Shell);
        shell.tool_command = Some("cargo test".into());
        shell.text = (1..=30)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let mut rt = runtime(vec![shell]);
        assert!(top(&rt, "steps-grp-s1").is_none());
        rt.update(|s, _| {
            s.toggle_row_expanded("grp-s1");
            s.toggle_row_expanded("s1");
        });
        settle(&mut rt);
        assert!(top(&rt, "steps-grp-s1").is_some());
        assert!(top(&rt, "tool-block-s1").is_some());
        assert!(top(&rt, "tool-cmd-s1").is_some());
        assert!(top(&rt, "tool-earlier-s1").is_some());
    }

    #[test]
    fn group_summary_counts_titles_in_order() {
        let a = tool("a", "Read");
        let b = tool("b", "Read");
        let mut e = tool("e", "Edit");
        e.tool_failed = true;
        let c = tool("c", "Read");
        let (label, failed) = group_summary(&[&a, &b, &e, &c]);
        assert_eq!(label, "3 Read, Edit");
        assert_eq!(failed, 1);
    }

    #[test]
    fn durations_and_output_helpers_match_vue() {
        assert_eq!(format_tool_duration(1_234), "1.2s");
        assert_eq!(format_tool_duration(65_000), "1m 5s");
        assert_eq!(elapsed_label(185_000), "3m 05s");
        assert_eq!(
            duration_ms(
                Some("2026-12-11T10:00:00.250Z"),
                Some("2026-12-11T10:00:01.750Z")
            ),
            Some(1_500)
        );
        let out = (1..=20)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let (hidden, shown) = output_tail(&out, 12);
        assert_eq!(hidden, 8);
        assert!(shown.starts_with("9\n"));
        assert_eq!(without_exit_code("Exit code 1\nboom"), "boom");
        let numbered = parse_numbered("1\tfn main() {\n2\t}\n").expect("numbered");
        assert_eq!(numbered[0], (Some(1), "fn main() {".to_owned()));
        assert!(parse_numbered("plain output\nmore").is_none());
    }

    #[test]
    fn turn_duration_lands_on_the_closing_reply() {
        let prompt = ChatRow {
            id: "u".into(),
            role: Role::User,
            text: "go".into(),
            created_at: Some("2026-12-11T10:00:00Z".into()),
            ..ChatRow::default()
        };
        let reply = ChatRow {
            id: "a".into(),
            text: "done".into(),
            created_at: Some("2026-12-11T10:00:03Z".into()),
            completed_at: Some("2026-12-11T10:00:07Z".into()),
            ..ChatRow::default()
        };
        let rows = [&prompt, &reply];
        assert_eq!(turn_durations(&rows, false).get("a"), Some(&7_000));
        assert!(!turn_durations(&rows, true).contains_key("a"));
    }

    #[test]
    fn patterm_and_agent_senders_render_on_the_left() {
        let patterm = ChatRow {
            id: "p".into(),
            role: Role::User,
            text: "[Patterm timer]\nbody".into(),
            sender: RowSender::Patterm {
                icon_kind: PattermIcon::Timer,
                label: "Timer".into(),
                summary: "body".into(),
                body: "body".into(),
            },
            ..ChatRow::default()
        };
        let agent = ChatRow {
            id: "g".into(),
            role: Role::User,
            text: "[report from process_1: completed]\nDone".into(),
            sender: RowSender::Agent {
                name: "Reviewer".into(),
                process_id: "process_1".into(),
                harness: None,
                status: Some("completed".into()),
                close_requested: false,
                body: "Done".into(),
            },
            ..ChatRow::default()
        };
        let rt = runtime(vec![patterm, agent]);
        assert!(top(&rt, "patterm-hdr-p").is_some());
        assert!(top(&rt, "agent-body-g").is_some());
    }

    #[test]
    fn empty_assistant_rows_are_skipped() {
        let blank = ChatRow {
            id: "b".into(),
            text: "  ".into(),
            ..ChatRow::default()
        };
        let rt = runtime(vec![blank]);
        assert!(top(&rt, "row-b").is_none());
    }

    fn rect(rt: &Runtime<AppState>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .map(|e| e.target)
            .unwrap_or_else(|| panic!("{key} missing"))
    }

    #[test]
    fn tool_titles_share_the_tool_block_and_thought_edge() {
        let mut shell = tool("s1", "Bash");
        shell.tool_family = Some(ToolFamily::Shell);
        shell.tool_command = Some("cargo test".into());
        shell.text = "ok".into();
        let thought = ChatRow {
            id: "r1".into(),
            kind: MessageKind::Reasoning,
            text: "hmm".into(),
            ..ChatRow::default()
        };
        let mut rt = runtime(vec![thought, shell]);
        rt.update(|s, _| {
            s.toggle_row_expanded("grp-r1");
            s.toggle_row_expanded("s1");
        });
        settle(&mut rt);
        let hdr = rect(&rt, "tool-hdr-s1");
        let block = rect(&rt, "tool-block-s1");
        let thought_hdr = rect(&rt, "reason-hdr-r1");
        // The title starts after the row's 8px inline padding, on the block's left edge.
        let drift = hdr[0] + TOOL_ROW_BLEED - block[0];
        assert!(drift.abs() < 0.5, "{hdr:?} vs {block:?}");
        assert!(
            (thought_hdr[0] - block[0]).abs() < 0.5,
            "{thought_hdr:?} vs {block:?}"
        );
        // Hover/open fills bleed 8px past the block on both sides.
        assert!((hdr[2] - (block[2] + 2.0 * TOOL_ROW_BLEED)).abs() < 0.5);
    }

    #[test]
    fn has_footer_matches_vue() {
        let prompt = ChatRow {
            id: "u".into(),
            role: Role::User,
            text: "go".into(),
            ..ChatRow::default()
        };
        let reply = ChatRow {
            id: "a".into(),
            text: "done".into(),
            ..ChatRow::default()
        };
        let notice = ChatRow {
            id: "n".into(),
            kind: MessageKind::Notice,
            text: "note".into(),
            ..ChatRow::default()
        };
        let items = [&prompt, &reply, &notice].map(|row| TranscriptItem {
            row,
            send: SendDelivery::Sent,
        });
        assert!(has_footer(&items[0]));
        assert!(has_footer(&items[1]));
        assert!(!has_footer(&items[2]));
    }
}
